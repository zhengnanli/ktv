//! macOS backend.
//!
//! Core Audio mixes the sound of all apps, so music from other apps keeps playing on the
//! same device. The mic and the speakers each call back on their own real-time thread. The
//! mic's runs the engine, and a queue that never locks takes the voice to the speakers.

use crate::cushion::{Cushion, stretch};
use crate::{Config, Device, Devices, Shared, Stream};
use ktv_dsp::Engine;
use objc2_av_foundation::{AVAuthorizationStatus, AVCaptureDevice, AVMediaTypeAudio};
use objc2_core_audio::*;
use objc2_core_audio_types::{AudioBuffer, AudioBufferList, AudioTimeStamp, AudioValueRange};
use objc2_core_foundation::{CFRetained, CFString};
use std::ffi::c_void;
use std::mem::MaybeUninit;
use std::ptr::{NonNull, addr_of, null};
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering::Acquire, Ordering::Relaxed, Ordering::Release};
use std::time::{Duration, Instant};

/// Frames per callback to ask for. Each app has its own, so this leaves other apps alone.
const PERIOD: u32 = 256;
/// Most frames worked on at once. Longer blocks are split.
const LONGEST: usize = 4096;
const WAIT: Duration = Duration::from_millis(50);
/// Give up when there was no answer, or no sound, for this long.
const PATIENCE: Duration = Duration::from_secs(3);

const SYSTEM: AudioObjectID = kAudioObjectSystemObject as AudioObjectID;
const GLOBAL: u32 = kAudioObjectPropertyScopeGlobal;
const INPUT: u32 = kAudioObjectPropertyScopeInput;
const OUTPUT: u32 = kAudioObjectPropertyScopeOutput;

/// A Core Audio error, shown as its four letters if it has them.
struct Fault(i32);

impl std::fmt::Display for Fault {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        let letters = self.0.to_be_bytes();
        match std::str::from_utf8(&letters) {
            Ok(text) if letters.iter().all(u8::is_ascii_graphic) => write!(f, "Core Audio error '{text}'"),
            _ => write!(f, "Core Audio error {}", self.0),
        }
    }
}

type Res<T> = Result<T, Fault>;

fn check(status: i32) -> Res<()> {
    if status == 0 { Ok(()) } else { Err(Fault(status)) }
}

fn address(selector: u32, scope: u32) -> AudioObjectPropertyAddress {
    AudioObjectPropertyAddress { mSelector: selector, mScope: scope, mElement: kAudioObjectPropertyElementMain }
}

/// Types that any bytes from Core Audio are a valid value of.
trait Plain: Copy {}
impl Plain for u32 {}
impl Plain for f64 {}
impl Plain for AudioValueRange {}
impl Plain for Option<NonNull<CFString>> {}

fn get<T: Plain>(object: AudioObjectID, selector: u32, scope: u32) -> Res<T> {
    let mut size = size_of::<T>() as u32;
    let mut value = MaybeUninit::<T>::zeroed();
    let (address, out) = (address(selector, scope), NonNull::from(&mut value).cast());
    // SAFETY: Core Audio writes at most `size` bytes, which is how much room there is, and
    // `T` is valid whatever it writes.
    unsafe {
        check(AudioObjectGetPropertyData(object, NonNull::from(&address), 0, null(), NonNull::from(&mut size), out))?;
        Ok(value.assume_init())
    }
}

fn set<T: Plain>(object: AudioObjectID, selector: u32, value: T) -> Res<()> {
    let (address, size) = (address(selector, GLOBAL), size_of::<T>() as u32);
    // SAFETY: `value` is as long as `size` says and outlives the call.
    check(unsafe {
        AudioObjectSetPropertyData(object, NonNull::from(&address), 0, null(), size, NonNull::from(&value).cast())
    })
}

/// A property of any length, in words so that whatever it holds is aligned.
fn get_words(object: AudioObjectID, selector: u32, scope: u32) -> Res<(Vec<u64>, usize)> {
    let (address, mut size) = (address(selector, scope), 0u32);
    // SAFETY: The buffer has room for the `size` bytes that Core Audio asked for.
    unsafe {
        let at = NonNull::from(&address);
        check(AudioObjectGetPropertyDataSize(object, at, 0, null(), NonNull::from(&mut size)))?;
        let mut words = vec![0u64; (size as usize).div_ceil(8).max(1)];
        let out = NonNull::from(&mut words[..]).cast();
        check(AudioObjectGetPropertyData(object, at, 0, null(), NonNull::from(&mut size), out))?;
        Ok((words, size as usize))
    }
}

fn text(object: AudioObjectID, selector: u32) -> Res<String> {
    let text = get::<Option<NonNull<CFString>>>(object, selector, GLOBAL)?;
    // SAFETY: Core Audio hands over a string that the caller has to release.
    Ok(text.map(|text| unsafe { CFRetained::from_raw(text) }.to_string()).unwrap_or_default())
}

fn channels(device: AudioObjectID, scope: u32) -> usize {
    let Ok((words, size)) = get_words(device, kAudioDevicePropertyStreamConfiguration, scope) else { return 0 };
    if size < size_of::<u32>() {
        return 0;
    }
    // SAFETY: This property is a whole buffer list, and `words` is aligned for it.
    unsafe { buffers(words.as_ptr().cast()) }.iter().map(|b| b.mNumberChannels as usize).sum()
}

/// # Safety
/// `list` must lead to as many buffers as it says, for as long as the result is used.
unsafe fn buffers<'a>(list: *const AudioBufferList) -> &'a [AudioBuffer] {
    // SAFETY: Promised by the caller. The declared type has room for only one buffer.
    unsafe { std::slice::from_raw_parts(addr_of!((*list).mBuffers).cast(), (*list).mNumberBuffers as usize) }
}

fn default_device(scope: u32) -> Option<AudioObjectID> {
    let input = scope == INPUT;
    let selector =
        if input { kAudioHardwarePropertyDefaultInputDevice } else { kAudioHardwarePropertyDefaultOutputDevice };
    get(SYSTEM, selector, GLOBAL).ok().filter(|id| *id != kAudioObjectUnknown)
}

fn all_devices() -> Res<Vec<AudioObjectID>> {
    let (words, size) = get_words(SYSTEM, kAudioHardwarePropertyDevices, GLOBAL)?;
    let ids = words.iter().flat_map(|w| w.to_ne_bytes().as_chunks::<4>().0.to_vec());
    Ok(ids.map(u32::from_ne_bytes).take(size / 4).collect())
}

pub fn devices() -> Result<Devices, String> {
    let all = all_devices().map_err(|e| format!("Could not list audio devices: {e}"))?;
    let find = |scope| {
        let default = default_device(scope);
        let usable = all.iter().copied().filter(|id| {
            // Leaves out the private helpers that some apps create.
            get::<u32>(*id, kAudioDevicePropertyDeviceCanBeDefaultDevice, scope).unwrap_or(1) != 0
                && channels(*id, scope) > 0
        });
        // A device can be unplugged while this runs, so one that no longer answers is left out.
        let describe = |id| Some(Device { id: uid(id)?, name: name(id), is_default: default == Some(id) });
        usable.filter_map(describe).collect()
    };
    Ok(Devices { inputs: find(INPUT), outputs: find(OUTPUT) })
}

/// Stays the same when the device is plugged in again, unlike its number.
fn uid(device: AudioObjectID) -> Option<String> {
    text(device, kAudioDevicePropertyDeviceUID).ok().filter(|uid| !uid.is_empty())
}

fn name(device: AudioObjectID) -> String {
    text(device, kAudioObjectPropertyName).ok().filter(|name| !name.is_empty()).unwrap_or("Unnamed device".into())
}

fn find(id: Option<&str>, scope: u32) -> Result<AudioObjectID, String> {
    match id {
        Some(id) => {
            let all = all_devices().map_err(|e| e.to_string())?;
            all.into_iter().find(|d| uid(*d).as_deref() == Some(id)).ok_or("It is not connected.".into())
        }
        None => default_device(scope).ok_or("There is none.".into()),
    }
}

/// Without permission macOS sends silence instead of an error, so ask first.
fn may_listen() -> Result<(), String> {
    // SAFETY: This constant is there on every macOS that this program starts on.
    let audio = unsafe { AVMediaTypeAudio }.ok_or("Could not ask for the microphone.")?;
    // SAFETY: Both calls are fine on any thread, and the answer is ignored.
    match unsafe { AVCaptureDevice::authorizationStatusForMediaType(audio) } {
        AVAuthorizationStatus::Authorized => Ok(()),
        AVAuthorizationStatus::NotDetermined => {
            let ignore = block2::RcBlock::new(|_| {});
            unsafe { AVCaptureDevice::requestAccessForMediaType_completionHandler(audio, &ignore) };
            Err("macOS is asking whether KTV may use the microphone. Allow it, then press Start again.".into())
        }
        _ => Err("KTV may not use the microphone. Allow it in System Settings, under Privacy & Security > \
                  Microphone, then open KTV again."
            .into()),
    }
}

fn sample_rate(device: AudioObjectID) -> Res<f64> {
    get(device, kAudioDevicePropertyNominalSampleRate, GLOBAL)
}

/// Brings the mic to the speakers' sample rate. The music plays through the speakers, so
/// those stay as they are.
fn match_rate(mic: AudioObjectID, rate: f64) -> Result<(), String> {
    let same = || sample_rate(mic).is_ok_and(|r| r == rate);
    if !same() && set(mic, kAudioDevicePropertyNominalSampleRate, rate).is_ok() {
        // The device takes a moment to follow.
        let start = Instant::now();
        while !same() && start.elapsed() < PATIENCE {
            std::thread::sleep(Duration::from_millis(10));
        }
    }
    if same() {
        return Ok(());
    }
    let transport = get::<u32>(mic, kAudioDevicePropertyTransportType, GLOBAL);
    let wireless = [kAudioDeviceTransportTypeBluetooth, kAudioDeviceTransportTypeBluetoothLE];
    let advice = if transport.is_ok_and(|t| wireless.contains(&t)) {
        "Bluetooth mics are too slow to sing through. Choose a built-in or wired one."
    } else {
        "Give both the same rate in the Audio MIDI Setup app, or choose another microphone."
    };
    Err(format!("It cannot run at the speakers' {rate} Hz. {advice}"))
}

/// Asks for short blocks. Returns what the device settled on.
fn set_period(device: AudioObjectID) -> Res<u32> {
    let range: AudioValueRange = get(device, kAudioDevicePropertyBufferFrameSizeRange, GLOBAL)?;
    let period = (PERIOD as f64).max(range.mMinimum).min(range.mMaximum) as u32;
    // Not every device lets go of its own size. Any size works, it only adds delay.
    _ = set(device, kAudioDevicePropertyBufferFrameSize, period);
    get(device, kAudioDevicePropertyBufferFrameSize, GLOBAL)
}

/// Finished voice on its way from the mic's thread to the speakers' thread. Counts in stereo
/// frames. One thread writes and one reads, so neither ever waits.
struct Queue {
    frames: Box<[[AtomicU32; 2]]>,
    written: AtomicUsize,
    read: AtomicUsize,
}

impl Queue {
    fn new(capacity: usize) -> Self {
        let frames = (0..capacity).map(|_| Default::default()).collect();
        Self { frames, written: AtomicUsize::new(0), read: AtomicUsize::new(0) }
    }

    fn len(&self) -> usize {
        self.written.load(Acquire) - self.read.load(Acquire)
    }

    /// Adds `gap` frames of silence and then `stereo`. Whatever does not fit is left out.
    fn write(&self, gap: usize, stereo: &[f32]) {
        let at = self.written.load(Relaxed);
        let room = self.frames.len() - self.len();
        let silence = std::iter::repeat_n([0.0; 2], gap);
        let mut count = 0;
        for frame in silence.chain(stereo.as_chunks::<2>().0.iter().copied()).take(room) {
            let slot = &self.frames[(at + count) % self.frames.len()];
            slot[0].store(frame[0].to_bits(), Relaxed);
            slot[1].store(frame[1].to_bits(), Relaxed);
            count += 1;
        }
        self.written.store(at + count, Release);
    }

    /// Hands up to `wanted` frames to `play`, along with their place in the block.
    fn read(&self, wanted: usize, mut play: impl FnMut(usize, [f32; 2])) {
        let at = self.read.load(Relaxed);
        let count = self.len().min(wanted);
        for i in 0..count {
            let slot = &self.frames[(at + i) % self.frames.len()];
            play(i, [0, 1].map(|c| f32::from_bits(slot[c].load(Relaxed))));
        }
        self.read.store(at + count, Release);
    }
}

/// What the two real-time threads and the one that watches over them share.
struct Link {
    queue: Queue,
    /// Callbacks so far.
    heard: AtomicU32,
    played: AtomicU32,
}

/// Work that a device does on its real-time thread.
trait Worker {
    /// `time` counts frames on the mic's clock.
    fn work(&mut self, input: &[AudioBuffer], output: &[AudioBuffer], time: f64);
}

/// The samples of one buffer. Devices offer their channels as floats, in one or more buffers.
///
/// # Safety
/// Only for buffers that Core Audio passed to the callback that is running.
unsafe fn samples(buffer: &AudioBuffer) -> &[f32] {
    if buffer.mData.is_null() {
        return &[];
    }
    // SAFETY: Promised by the caller.
    unsafe { std::slice::from_raw_parts(buffer.mData.cast(), buffer.mDataByteSize as usize / size_of::<f32>()) }
}

fn frames_in(buffers: &[AudioBuffer]) -> usize {
    let frames = |b: &AudioBuffer| b.mDataByteSize as usize / size_of::<f32>() / b.mNumberChannels.max(1) as usize;
    buffers.iter().filter(|b| !b.mData.is_null()).map(frames).min().unwrap_or(0)
}

struct Mic {
    shared: Arc<Shared>,
    link: Arc<Link>,
    engine: Engine,
    cushion: Cushion,
    rate: f32,
    channels: usize,
    /// Frames that are always on their way, whatever the queue does.
    fixed: usize,
    samples: Vec<f32>,
    stereo: Vec<f32>,
    stretched: Vec<f32>,
    blocks: u32,
    next_time: f64,
}

impl Mic {
    fn count_glitch(&self) {
        // Start-up is always a little uneven, so only count gaps after that.
        if self.blocks > 50 {
            self.shared.glitches.fetch_add(1, Relaxed);
        }
    }

    /// Runs the effects on the first `frames` of `samples` and sends them to the speakers.
    fn sing(&mut self, frames: usize) {
        let stereo = &mut self.stereo[..frames * 2];
        let samples = &self.samples[..frames * self.channels];
        self.shared.process(&mut self.engine, samples, self.channels, stereo, self.rate);

        let queued = self.link.queue.len();
        let mut gap = 0;
        if queued == 0 {
            gap = self.cushion.ran_dry();
            self.count_glitch();
        }
        let wanted = frames.saturating_add_signed(self.cushion.next(queued + gap, frames)).max(1);
        stretch(&self.stereo[..frames * 2], &mut self.stretched[..wanted * 2]);
        self.link.queue.write(gap, &self.stretched[..wanted * 2]);

        let ms = (self.fixed + queued + gap + wanted) as f32 * 1000.0 / self.rate;
        let shown = f32::from_bits(self.shared.buffered_ms.load(Relaxed));
        let shown = if shown == 0.0 { ms } else { shown + (ms - shown) * 0.02 };
        self.shared.buffered_ms.store(shown.to_bits(), Relaxed);
    }
}

impl Worker for Mic {
    fn work(&mut self, input: &[AudioBuffer], _: &[AudioBuffer], time: f64) {
        let total = frames_in(input);
        if total == 0 {
            return;
        }
        self.blocks = self.blocks.saturating_add(1);
        // The clock jumps ahead when a block was lost.
        if time > self.next_time + 1.0 {
            self.count_glitch();
        }
        self.next_time = time + total as f64;
        for start in (0..total).step_by(LONGEST) {
            let frames = LONGEST.min(total - start);
            let mut first = 0;
            for buffer in input {
                let count = buffer.mNumberChannels as usize;
                if first + count > self.channels {
                    break;
                }
                // SAFETY: These buffers belong to the callback that is running.
                let from = unsafe { samples(buffer) };
                let from = from.chunks_exact(count.max(1)).skip(start);
                for (to, from) in self.samples.chunks_exact_mut(self.channels).zip(from).take(frames) {
                    to[first..first + count].copy_from_slice(from);
                }
                first += count;
            }
            self.sing(frames);
        }
        self.link.heard.fetch_add(1, Relaxed);
    }
}

struct Speaker {
    link: Arc<Link>,
}

impl Worker for Speaker {
    fn work(&mut self, _: &[AudioBuffer], output: &[AudioBuffer], _: f64) {
        // Where the left and right channels start, and how far apart their samples are.
        let mut sides = [(std::ptr::null_mut::<f32>(), 0); 2];
        let mut found = 0;
        for buffer in output.iter().filter(|b| !b.mData.is_null()) {
            // SAFETY: Core Audio gives this callback its buffers to fill, as long as they say.
            unsafe { std::ptr::write_bytes(buffer.mData.cast::<u8>(), 0, buffer.mDataByteSize as usize) };
            let count = buffer.mNumberChannels as usize;
            for c in 0..count.min(2 - found) {
                // SAFETY: Channel `c` is inside the first frame.
                sides[found] = (unsafe { buffer.mData.cast::<f32>().add(c) }, count);
                found += 1;
            }
        }
        self.link.queue.read(frames_in(output), |i, frame| {
            // SAFETY: `frames_in` counts frames that every buffer has, and `i` stays below it.
            unsafe {
                match found {
                    0 => {}
                    1 => *sides[0].0.add(i * sides[0].1) = (frame[0] + frame[1]) * 0.5,
                    _ => (0..2).for_each(|c| *sides[c].0.add(i * sides[c].1) = frame[c]),
                }
            }
        });
        self.link.played.fetch_add(1, Relaxed);
    }
}

unsafe extern "C-unwind" fn call<W: Worker>(
    _: AudioObjectID,
    _: NonNull<AudioTimeStamp>,
    input: NonNull<AudioBufferList>,
    input_time: NonNull<AudioTimeStamp>,
    output: NonNull<AudioBufferList>,
    _: NonNull<AudioTimeStamp>,
    worker: *mut c_void,
) -> i32 {
    // SAFETY: `worker` is the box that `Running` keeps until the last callback is over, and
    // only this callback uses it. The rest is valid for as long as the callback runs.
    unsafe {
        let worker = &mut *worker.cast::<W>();
        worker.work(buffers(input.as_ptr()), buffers(output.as_ptr()), input_time.as_ref().mSampleTime);
    }
    0
}

/// A device that calls a worker. Dropping it stops the device and then frees the worker.
struct Running<W: Worker> {
    device: AudioObjectID,
    id: AudioDeviceIOProcID,
    worker: *mut W,
}

impl<W: Worker> Running<W> {
    fn start(device: AudioObjectID, worker: W) -> Res<Self> {
        let mut running = Self { device, id: None, worker: Box::into_raw(Box::new(worker)) };
        // SAFETY: `call` matches the worker's type, and the worker outlives the callbacks.
        unsafe {
            let id = NonNull::from(&mut running.id);
            check(AudioDeviceCreateIOProcID(device, Some(call::<W>), running.worker.cast(), id))?;
            check(AudioDeviceStart(device, running.id))?;
        }
        Ok(running)
    }
}

impl<W: Worker> Drop for Running<W> {
    fn drop(&mut self) {
        // SAFETY: Stopping waits for a callback that is still going, so nothing uses the
        // worker after that. An error means that the device is gone.
        unsafe {
            if self.id.is_some() {
                AudioDeviceStop(self.device, self.id);
                AudioDeviceDestroyIOProcID(self.device, self.id);
            }
            drop(Box::from_raw(self.worker));
        }
    }
}

pub fn run(config: &Config, shared: &Arc<Shared>, announce: impl FnOnce(Stream)) -> Result<(), String> {
    let no_mic = |e: &dyn std::fmt::Display| format!("Could not open the microphone: {e}");
    let no_speaker = |e: &dyn std::fmt::Display| format!("Could not open the speaker output: {e}");
    let output = find(config.output.as_deref(), OUTPUT).map_err(|e| no_speaker(&e))?;
    let input = find(config.input.as_deref(), INPUT).map_err(|e| no_mic(&e))?;
    may_listen()?;

    let rate = sample_rate(output).map_err(|e| no_speaker(&e))?;
    match_rate(input, rate).map_err(|e| no_mic(&e))?;
    let output_period = set_period(output).map_err(|e| no_speaker(&e))?;
    let input_period = set_period(input).map_err(|e| no_mic(&e))?;
    let input_channels = channels(input, INPUT);
    if input_channels == 0 {
        return Err(no_mic(&"It has no inputs."));
    }

    let period = input_period.max(output_period) as usize;
    let capacity = period * 8 + LONGEST;
    let link = Arc::new(Link { queue: Queue::new(capacity), heard: AtomicU32::new(0), played: AtomicU32::new(0) });
    // Core Audio stays this far away from what the hardware is reading or writing.
    let margin = |device, scope| get::<u32>(device, kAudioDevicePropertySafetyOffset, scope).unwrap_or(0);
    let fixed = input_period + margin(input, INPUT) + output_period + margin(output, OUTPUT);
    let mic = Mic {
        engine: shared.engine(rate as f32),
        shared: shared.clone(),
        link: link.clone(),
        cushion: Cushion::new(period, capacity, rate as usize),
        rate: rate as f32,
        channels: input_channels,
        fixed: fixed as usize,
        // Everything the audio threads touch is allocated here, since allocating can stall.
        samples: vec![0.0; LONGEST * input_channels],
        stereo: vec![0.0; LONGEST * 2],
        stretched: vec![0.0; (LONGEST + period) * 2],
        blocks: 0,
        next_time: f64::MAX,
    };
    let _speaker = Running::start(output, Speaker { link: link.clone() }).map_err(|e| no_speaker(&e))?;
    let _mic = Running::start(input, mic).map_err(|e| no_mic(&e))?;

    let mut announce = Some(announce);
    let mut seen = [(0, Instant::now()); 2];
    while !shared.stop.load(Relaxed) {
        std::thread::sleep(WAIT);
        let sides = [
            ("microphone", input, INPUT, &config.input, &link.heard),
            ("speaker output", output, OUTPUT, &config.output, &link.played),
        ];
        for ((what, device, scope, chosen, count), (seen, since)) in sides.into_iter().zip(&mut seen) {
            if get::<u32>(device, kAudioDevicePropertyDeviceIsAlive, GLOBAL).unwrap_or(0) == 0 {
                return Err(format!("The {what} stopped: It was disconnected."));
            }
            // Plugging in headphones moves the music, and the voice has to come along.
            if chosen.is_none() && default_device(scope) != Some(device) {
                return Err(format!("The {what} changed. Press Start to sing with the new one."));
            }
            if sample_rate(device).is_ok_and(|now| now != rate) {
                return Err("Audio stopped: the sample rate changed.".into());
            }
            let now = count.load(Relaxed);
            if now != *seen {
                (*seen, *since) = (now, Instant::now());
            } else if since.elapsed() > PATIENCE {
                return Err(format!("Audio stopped: the {what} did not respond."));
            }
        }
        if seen.iter().all(|(count, _)| *count > 0)
            && let Some(announce) = announce.take()
        {
            announce(Stream {
                input: name(input),
                output: name(output),
                sample_rate: rate as u32,
                input_channels,
                input_period,
                output_period,
            });
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn buffer(samples: &mut [f32], channels: u32) -> AudioBuffer {
        let bytes = size_of_val(samples) as u32;
        AudioBuffer { mNumberChannels: channels, mDataByteSize: bytes, mData: samples.as_mut_ptr().cast() }
    }

    fn speaker(stereo: &[f32]) -> Speaker {
        let link = Link { queue: Queue::new(64), heard: AtomicU32::new(0), played: AtomicU32::new(0) };
        link.queue.write(0, stereo);
        Speaker { link: Arc::new(link) }
    }

    #[test]
    fn the_queue_keeps_order_around_its_end_and_drops_what_does_not_fit() {
        let queue = Queue::new(8);
        let mut next = 0.0;
        for round in 0..20 {
            let block: Vec<f32> = (0..5).flat_map(|i| [(round * 5 + i) as f32, -((round * 5 + i) as f32)]).collect();
            queue.write(0, &block);
            queue.read(5, |_, frame| {
                assert_eq!(frame, [next, -next]);
                next += 1.0;
            });
        }
        assert_eq!((next, queue.len()), (100.0, 0));
        queue.write(3, &[7.0; 20]);
        assert_eq!(queue.len(), 8);
        let mut got = vec![];
        queue.read(100, |_, frame| got.push(frame[0]));
        assert_eq!(got, [0.0, 0.0, 0.0, 7.0, 7.0, 7.0, 7.0, 7.0]);
    }

    #[test]
    fn the_voice_reaches_every_kind_of_speaker_and_gaps_are_silent() {
        let voice = [1.0, 3.0, 2.0, 4.0];
        // Four channels in one buffer, with old sound in it.
        let mut wide = [9.0; 12];
        speaker(&voice).work(&[], &[buffer(&mut wide, 4)], 0.0);
        assert_eq!(wide, [1.0, 3.0, 0.0, 0.0, 2.0, 4.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0]);
        // A buffer for each side.
        let (mut left, mut right) = ([9.0; 3], [9.0; 3]);
        speaker(&voice).work(&[], &[buffer(&mut left, 1), buffer(&mut right, 1)], 0.0);
        assert_eq!((left, right), ([1.0, 2.0, 0.0], [3.0, 4.0, 0.0]));
        let mut mono = [9.0; 3];
        speaker(&voice).work(&[], &[buffer(&mut mono, 1)], 0.0);
        assert_eq!(mono, [2.0, 3.0, 0.0]);
        speaker(&voice).work(&[], &[], 0.0);
    }

    #[test]
    fn errors_show_their_letters() {
        assert_eq!(Fault(i32::from_be_bytes(*b"!dev")).to_string(), "Core Audio error '!dev'");
        assert_eq!(Fault(-50).to_string(), "Core Audio error -50");
    }
}
