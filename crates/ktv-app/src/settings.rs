//! What the app remembers between runs.

use crate::theme::Theme;
use ktv_dsp::{Params, presets};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub params: Params,
    /// Name of the preset the sound started from.
    pub preset: String,
    /// Device ids. `None` follows the system default.
    pub input: Option<String>,
    pub output: Option<String>,
    pub theme: Theme,
    /// Shows the big equalizer.
    pub advanced: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            params: Params::default(),
            preset: presets()[0].0.into(),
            input: None,
            output: None,
            theme: Theme::Dark,
            advanced: false,
        }
    }
}

impl Settings {
    fn path() -> Option<PathBuf> {
        let var = |name| std::env::var_os(name).filter(|v| !v.is_empty()).map(PathBuf::from);
        let base = if cfg!(windows) {
            var("APPDATA")
        } else if cfg!(target_os = "macos") {
            var("HOME").map(|home| home.join("Library/Application Support"))
        } else {
            var("XDG_CONFIG_HOME").or_else(|| Some(var("HOME")?.join(".config")))
        };
        Some(base?.join("ktv").join("settings.json"))
    }

    /// Falls back to defaults if there is no file yet or it cannot be read.
    pub fn load() -> Self {
        let text = Self::path().and_then(|p| std::fs::read_to_string(p).ok());
        let settings: Self = text.and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
        Self { params: settings.params.limited(), ..settings }
    }

    pub fn save(&self) -> Result<(), String> {
        let path = Self::path().ok_or("no settings folder")?;
        let text = serde_json::to_string_pretty(self).map_err(|e| e.to_string())?;
        path.parent().map_or(Ok(()), std::fs::create_dir_all).map_err(|e| e.to_string())?;
        std::fs::write(path, text).map_err(|e| e.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn survives_a_round_trip_and_missing_fields() {
        let mut settings = Settings { preset: "Ballad".into(), theme: Theme::Light, ..Default::default() };
        settings.params.setup.mics[1].on = true;
        settings.advanced = true;
        settings.params.sound.eq[2] = ktv_dsp::EqBand { hz: 640.0, db: -4.5, octaves: 0.4 };
        let text = serde_json::to_string(&settings).unwrap();
        assert_eq!(serde_json::from_str::<Settings>(&text).unwrap(), settings);
        let old: Settings = serde_json::from_str(r#"{"preset":"Pop","params":{"setup":{"shift_hz":5.0}}}"#).unwrap();
        assert_eq!((old.preset.as_str(), old.params.setup.shift_hz), ("Pop", 5.0));
        assert_eq!(old.params.sound, Settings::default().params.sound);
        assert_eq!(old.theme, Theme::Dark);
        // Version 0.1.0 knew five fixed bands.
        let text = r#"{"params":{"sound":{"eq_db":[-1.0,-3.0,0.5,3.0,4.0],"echo":0.2}}}"#;
        let sound = serde_json::from_str::<Settings>(text).unwrap().params.sound;
        assert_eq!((sound.eq, sound.echo), (ktv_dsp::main_bands([-1.0, -3.0, 0.5, 3.0, 4.0]), 0.2));
    }
}
