//! Keeps a sound in a file of its own, to bring back later or on another PC.

use ktv_dsp::Params;
use serde::{Deserialize, Serialize};
use std::io::Read;
use std::path::Path;
use std::sync::mpsc::{Receiver, channel};

/// Far more than a sound takes, so that picking a film by mistake does no harm.
const MOST_BYTES: u64 = 1 << 20;

/// Everything that shapes the sound. Devices and looks belong to each PC, so they stay out.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SoundFile {
    /// Name of the preset the sound started from.
    pub preset: String,
    pub params: Params,
}

impl SoundFile {
    fn write(&self, path: &Path) -> Result<(), String> {
        let text = serde_json::to_string_pretty(self).map_err(|e| e.to_string())?;
        std::fs::write(path, text).map_err(|e| format!("Could not save \"{}\": {e}", name_of(path)))
    }

    fn read(path: &Path) -> Result<Self, String> {
        let mut text = Vec::new();
        let read = std::fs::File::open(path).and_then(|file| file.take(MOST_BYTES).read_to_end(&mut text));
        read.map_err(|e| format!("Could not open \"{}\": {e}", name_of(path)))?;
        let sound: Self = serde_json::from_slice(&text)
            .map_err(|_| format!("\"{}\" is not a KTV sound, or it is damaged.", name_of(path)))?;
        // The file could say anything, and a wild gain would hurt.
        Ok(Self { params: sound.params.limited(), ..sound })
    }
}

/// What people call the file: its name without the folder and the ending.
fn name_of(path: &Path) -> String {
    path.file_stem().unwrap_or_default().to_string_lossy().into_owned()
}

pub enum Job {
    /// The sound, and the file name to suggest.
    Save(Box<SoundFile>, String),
    Load,
}

/// How it went. The names are those of the files.
#[derive(Debug, PartialEq)]
pub enum Done {
    Cancelled,
    Saved(String),
    Loaded(String, Box<SoundFile>),
    Failed(String),
}

/// Asks for a file, then saves or loads. Runs on a thread of its own, so the window and the
/// voice carry on. `wake` runs once the answer is there.
pub fn ask(job: Job, owner: isize, wake: impl FnOnce() + Send + 'static) -> Receiver<Done> {
    let (answer, done) = channel();
    std::thread::spawn(move || {
        // Nobody is left to tell if the app has closed.
        _ = answer.send(run(&job, owner).unwrap_or_else(Done::Failed));
        wake();
    });
    done
}

fn run(job: &Job, owner: isize) -> Result<Done, String> {
    let name = if let Job::Save(_, name) = job { Some(name.as_str()) } else { None };
    let Some(path) = dialog::pick(name, owner)? else { return Ok(Done::Cancelled) };
    match job {
        Job::Save(sound, _) => sound.write(&path).map(|()| Done::Saved(name_of(&path))),
        Job::Load => SoundFile::read(&path).map(|sound| Done::Loaded(name_of(&path), Box::new(sound))),
    }
}

pub use dialog::owner;

#[cfg(windows)]
mod dialog {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use std::os::windows::ffi::OsStringExt;
    use std::path::PathBuf;
    use windows_sys::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize};
    use windows_sys::Win32::UI::Controls::Dialogs::{
        CommDlgExtendedError, GetOpenFileNameW, GetSaveFileNameW, OFN_EXPLORER, OFN_FILEMUSTEXIST, OFN_HIDEREADONLY,
        OFN_NOCHANGEDIR, OFN_OVERWRITEPROMPT, OFN_PATHMUSTEXIST, OPENFILENAMEW,
    };

    /// The longest path Windows knows.
    const LONGEST: usize = 32_768;

    /// The window that waits for the dialog, or 0 if it has no handle.
    pub fn owner(frame: &eframe::Frame) -> isize {
        match frame.window_handle().map(|handle| handle.as_raw()) {
            Ok(RawWindowHandle::Win32(handle)) => handle.hwnd.get(),
            _ => 0,
        }
    }

    /// Asks where to save if there is a name to suggest, and what to open if not.
    /// `None` means the user changed their mind.
    pub fn pick(name: Option<&str>, owner: isize) -> Result<Option<PathBuf>, String> {
        let wide = |text: &str| text.encode_utf16().chain([0]).collect::<Vec<u16>>();
        // Pairs of a label and a pattern, with an empty one at the end.
        let filter = wide("KTV sounds (*.ktv)\0*.ktv\0All files\0*.*\0");
        let title = wide(if name.is_some() { "Save this sound" } else { "Load a sound" });
        let extension = wide("ktv");
        let mut path = wide(name.unwrap_or_default());
        path.resize(LONGEST, 0);
        let checks = if name.is_some() { OFN_OVERWRITEPROMPT } else { OFN_FILEMUSTEXIST };
        let mut request = OPENFILENAMEW {
            lStructSize: size_of::<OPENFILENAMEW>() as u32,
            hwndOwner: owner as _,
            lpstrFilter: filter.as_ptr(),
            lpstrFile: path.as_mut_ptr(),
            nMaxFile: LONGEST as u32,
            lpstrTitle: title.as_ptr(),
            lpstrDefExt: extension.as_ptr(),
            Flags: OFN_EXPLORER | OFN_HIDEREADONLY | OFN_NOCHANGEDIR | OFN_PATHMUSTEXIST | checks,
            ..Default::default()
        };
        // SAFETY: Every pointer in the request leads to a zero-terminated buffer that outlives the
        // call, and `path` is as long as it says. This thread is new, so it has no other COM setup.
        let (picked, error) = unsafe {
            // The dialog shows a piece of Explorer, which needs COM.
            let com = CoInitializeEx(std::ptr::null(), COINIT_APARTMENTTHREADED as u32);
            let picked = if name.is_some() { GetSaveFileNameW(&mut request) } else { GetOpenFileNameW(&mut request) };
            let error = CommDlgExtendedError();
            if com >= 0 {
                CoUninitialize();
            }
            (picked != 0, error)
        };
        if !picked {
            return if error == 0 {
                Ok(None)
            } else {
                Err(format!("Windows could not ask for a file (error {error})."))
            };
        }
        let end = path.iter().position(|c| *c == 0).unwrap_or(LONGEST);
        Ok(Some(std::ffi::OsString::from_wide(&path[..end]).into()))
    }
}

#[cfg(target_os = "macos")]
mod dialog {
    use std::path::PathBuf;

    /// The dialog stands on its own.
    pub fn owner(_: &eframe::Frame) -> isize {
        0
    }

    /// Asks where to save if there is a name to suggest, and what to open if not.
    /// `None` means the user changed their mind.
    pub fn pick(name: Option<&str>, _: isize) -> Result<Option<PathBuf>, String> {
        // macOS adds the ending itself, and asks before it replaces a file.
        let dialog = rfd::FileDialog::new().add_filter("KTV sounds", &["ktv"]);
        Ok(match name {
            Some(name) => dialog.set_title("Save this sound").set_file_name(format!("{name}.ktv")).save_file(),
            None => dialog.set_title("Load a sound").pick_file(),
        })
    }
}

#[cfg(not(any(windows, target_os = "macos")))]
mod dialog {
    use ashpd::desktop::ResponseError;
    use ashpd::desktop::file_chooser::{FileFilter, SelectedFiles};
    use std::path::PathBuf;

    /// The desktop places the dialog itself.
    pub fn owner(_: &eframe::Frame) -> isize {
        0
    }

    /// Asks where to save if there is a name to suggest, and what to open if not.
    /// `None` means the user changed their mind.
    pub fn pick(name: Option<&str>, _: isize) -> Result<Option<PathBuf>, String> {
        let filters = [FileFilter::new("KTV sounds (*.ktv)").glob("*.ktv"), FileFilter::new("All files").glob("*")];
        let answer = ashpd::zbus::block_on(async {
            let request = if let Some(name) = name {
                let name = format!("{name}.ktv");
                let request = SelectedFiles::save_file().title("Save this sound").current_name(name.as_str());
                request.filters(filters).send().await?
            } else {
                SelectedFiles::open_file().title("Load a sound").filters(filters).send().await?
            };
            request.response()
        });
        let files = match answer {
            Ok(files) => files,
            Err(ashpd::Error::Response(ResponseError::Cancelled)) => return Ok(None),
            Err(e) => {
                return Err(format!("The desktop could not ask for a file. Is xdg-desktop-portal installed? ({e})"));
            }
        };
        let path = files.uris().first().and_then(|uri| url::Url::parse(uri.as_str()).ok()?.to_file_path().ok());
        let path = path.ok_or("The desktop did not say which file.")?;
        Ok(Some(if name.is_some() { with_ending(path) } else { path }))
    }

    /// Adds the ending if the user left it out. Not if that would replace another file,
    /// because the dialog has not asked about that one.
    pub fn with_ending(path: PathBuf) -> PathBuf {
        let full = path.with_extension("ktv");
        if path.extension().is_none() && !full.exists() { full } else { path }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(name: &str) -> std::path::PathBuf {
        let folder = std::env::temp_dir().join(format!("ktv-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        folder
    }

    #[test]
    fn a_sound_comes_back_exactly() {
        let mut params = Params::default();
        params.sound.eq[4] = ktv_dsp::EqBand { hz: 2140.0, db: -7.5, octaves: 0.3 };
        params.sound.echo = 0.123;
        params.setup.key = Some(9);
        params.setup.shift_hz = 5.5;
        params.setup.mics[1].gain_db = -3.5;
        let sound = SoundFile { preset: "Ballad".into(), params };
        let folder = folder("round-trip");
        let path = folder.join("Friday 晚上.ktv");
        sound.write(&path).unwrap();
        assert_eq!(SoundFile::read(&path).unwrap(), sound);
        assert_eq!(name_of(&path), "Friday 晚上");
        std::fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn other_files_are_refused_and_wild_values_reined_in() {
        let folder = folder("bad-files");
        let path = folder.join("x.ktv");
        let whole = serde_json::to_string(&SoundFile { preset: "Pop".into(), params: Params::default() }).unwrap();
        let cut = &whole[..whole.len() / 2];
        for bad in [&b""[..], b"{}", b"[1, 2]", b"hello", b"\xff\xfe\0\0", cut.as_bytes(), br#"{"preset":"Pop"}"#] {
            std::fs::write(&path, bad).unwrap();
            assert_eq!(SoundFile::read(&path).unwrap_err(), "\"x\" is not a KTV sound, or it is damaged.");
        }
        assert!(SoundFile::read(&folder.join("gone.ktv")).unwrap_err().starts_with("Could not open \"gone\""));
        assert!(SoundFile { preset: "Pop".into(), params: Params::default() }.write(&folder).is_err());

        let wild = r#"{"preset":"Pop","params":{"setup":{"master_db":900,"key":200},"sound":{"echo_repeat":1e39,"reverb_time_s":-4}}}"#;
        std::fs::write(&path, wild).unwrap();
        let params = SoundFile::read(&path).unwrap().params;
        assert_eq!((params.setup.master_db, params.sound.echo_repeat, params.sound.reverb_time_s), (12.0, 0.85, 0.3));
        assert!(params.setup.key.unwrap() < 12);
        std::fs::remove_dir_all(folder).unwrap();
    }

    #[cfg(not(any(windows, target_os = "macos")))]
    #[test]
    fn a_missing_ending_is_added_unless_that_replaces_a_file() {
        let folder = folder("ending");
        let path = |name| folder.join(name);
        assert_eq!(dialog::with_ending(path("Friday")), path("Friday.ktv"));
        assert_eq!(dialog::with_ending(path("Friday.ktv")), path("Friday.ktv"));
        assert_eq!(dialog::with_ending(path("Friday.txt")), path("Friday.txt"));
        std::fs::write(path("Friday.ktv"), "").unwrap();
        assert_eq!(dialog::with_ending(path("Friday")), path("Friday"));
        std::fs::remove_dir_all(folder).unwrap();
    }
}
