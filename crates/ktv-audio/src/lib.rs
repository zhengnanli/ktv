//! Live audio: mics in, engine, speakers out.
//!
//! Each operating system gets one backend module with two functions, `devices`
//! and `run`. Everything else in the project is portable.

// PipeWire does this job itself, so on Linux only the tests use it.
#[cfg(any(windows, target_os = "macos", test))]
mod cushion;

#[cfg_attr(windows, path = "wasapi.rs")]
#[cfg_attr(target_os = "macos", path = "coreaudio.rs")]
#[cfg_attr(not(any(windows, target_os = "macos")), path = "pipewire.rs")]
mod backend;

use ktv_dsp::{Engine, Meters, Params, Scope};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::Relaxed};
use std::sync::{Arc, Mutex, mpsc};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

#[derive(Clone, Debug, PartialEq)]
pub struct Device {
    pub id: String,
    pub name: String,
    pub is_default: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Devices {
    pub inputs: Vec<Device>,
    pub outputs: Vec<Device>,
}

/// Lists the devices that are plugged in and enabled.
pub fn devices() -> Result<Devices, String> {
    // On its own thread, because Windows ties audio calls to per-thread state
    // that a window toolkit sets up differently.
    std::thread::spawn(backend::devices).join().unwrap_or_else(|_| Err("Listing audio devices failed.".into()))
}

/// Device ids to open. `None` picks the system default.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Config {
    pub input: Option<String>,
    pub output: Option<String>,
}

/// What the system agreed to when the stream opened.
#[derive(Clone, Debug, PartialEq)]
pub struct Stream {
    pub input: String,
    pub output: String,
    pub sample_rate: u32,
    pub input_channels: usize,
    pub input_period: u32,
    pub output_period: u32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Status {
    pub meters: Meters,
    /// Audio held in buffers between mic and speaker. The converters and USB add a little more.
    pub buffered_ms: f32,
    /// Audible gaps since the stream opened.
    pub glitches: u32,
    /// Share of the available time the effects use, 0 to 1.
    pub load: f32,
}

/// Passes settings and meters between the audio thread and everyone else.
/// The audio thread only ever tries a lock, so it can never be kept waiting.
struct Shared {
    params: Mutex<Params>,
    params_changed: AtomicBool,
    meters: Mutex<Meters>,
    scope: Scope,
    silent: AtomicBool,
    stop: AtomicBool,
    buffered_ms: AtomicU32,
    load: AtomicU32,
    glitches: AtomicU32,
    failure: Mutex<Option<String>>,
}

impl Shared {
    fn engine(&self, sample_rate: f32) -> Engine {
        let params = self.params.lock().map(|p| *p).unwrap_or_default();
        let mut engine = Engine::new(sample_rate, params);
        engine.show_on(self.scope.clone());
        engine
    }

    /// Runs the engine on one block and publishes meters. Called on the audio thread.
    fn process(&self, engine: &mut Engine, input: &[f32], channels: usize, output: &mut [f32], sample_rate: f32) {
        let start = Instant::now();
        if self.params_changed.load(Relaxed)
            && let Ok(params) = self.params.try_lock()
        {
            self.params_changed.store(false, Relaxed);
            engine.set_params(*params);
        }
        engine.set_silent(self.silent.load(Relaxed));
        engine.process(input, channels, output);

        if let Ok(mut shown) = self.meters.try_lock() {
            let new = engine.meters();
            // Peaks add up until the reader collects them, so short ones still show.
            for (mic, old) in new.mics.iter().zip(&mut shown.mics) {
                *old = ktv_dsp::engine::MicMeters { peak: mic.peak.max(old.peak), ..*mic };
            }
            shown.out_peak = [0, 1].map(|i| new.out_peak[i].max(shown.out_peak[i]));
            shown.limiter_db = new.limiter_db.min(shown.limiter_db);
        }
        let share = start.elapsed().as_secs_f32() * sample_rate / (output.len() / 2) as f32;
        let load = f32::from_bits(self.load.load(Relaxed));
        self.load.store((load + (share - load) * 0.05).to_bits(), Relaxed);
    }
}

/// A running mic-to-speaker stream. Dropping it fades out and closes the devices.
pub struct Session {
    shared: Arc<Shared>,
    thread: Option<JoinHandle<()>>,
    pub stream: Stream,
}

impl Session {
    /// Opens the devices and starts processing. With `silent`, everything runs but nothing is heard.
    pub fn start(config: Config, params: Params, silent: bool) -> Result<Self, String> {
        let shared = Arc::new(Shared {
            params: Mutex::new(params),
            params_changed: AtomicBool::new(true),
            meters: Mutex::default(),
            scope: Scope::default(),
            silent: AtomicBool::new(silent),
            stop: AtomicBool::new(false),
            buffered_ms: AtomicU32::new(0),
            load: AtomicU32::new(0),
            glitches: AtomicU32::new(0),
            failure: Mutex::new(None),
        });
        let (ready, opened) = mpsc::channel();
        let for_thread = shared.clone();
        let thread = std::thread::Builder::new()
            .name("ktv-audio".into())
            .spawn(move || {
                let announce = |stream| _ = ready.send(stream);
                if let Err(e) = backend::run(&config, &for_thread, announce)
                    && let Ok(mut failure) = for_thread.failure.lock()
                {
                    *failure = Some(e);
                }
            })
            .map_err(|e| e.to_string())?;
        match opened.recv_timeout(Duration::from_secs(10)) {
            Ok(stream) => Ok(Self { shared, thread: Some(thread), stream }),
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                _ = thread.join();
                let failure = shared.failure.lock().ok().and_then(|mut f| f.take());
                Err(failure.unwrap_or_else(|| "The audio thread stopped unexpectedly.".into()))
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {
                shared.stop.store(true, Relaxed);
                Err("The audio device did not respond.".into())
            }
        }
    }

    pub fn set_params(&self, params: Params) {
        if let Ok(mut slot) = self.shared.params.lock() {
            *slot = params;
        }
        self.shared.params_changed.store(true, Relaxed);
    }

    /// Current levels. Peaks cover the time since the previous call.
    pub fn status(&self) -> Status {
        Status {
            meters: self.shared.meters.lock().map(|mut m| std::mem::take(&mut *m)).unwrap_or_default(),
            buffered_ms: f32::from_bits(self.shared.buffered_ms.load(Relaxed)),
            glitches: self.shared.glitches.load(Relaxed),
            load: f32::from_bits(self.shared.load.load(Relaxed)),
        }
    }

    /// The voice after the EQ, for drawing.
    pub fn scope(&self) -> &Scope {
        &self.shared.scope
    }

    /// Why the stream ended, if it ended by itself. For example, the device was unplugged.
    pub fn failure(&self) -> Option<String> {
        if !self.thread.as_ref().is_some_and(JoinHandle::is_finished) {
            return None;
        }
        let failure = self.shared.failure.lock().ok().and_then(|f| f.clone());
        Some(failure.unwrap_or_else(|| "The audio thread stopped unexpectedly.".into()))
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.shared.silent.store(true, Relaxed);
        if let Some(thread) = self.thread.take() {
            if !thread.is_finished() {
                // Long enough for the fade to finish, so stopping never clicks.
                std::thread::sleep(Duration::from_millis(120));
            }
            self.shared.stop.store(true, Relaxed);
            _ = thread.join();
        }
    }
}
