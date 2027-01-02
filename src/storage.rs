//! What the app keeps on the computer: the data folder, the settings and the volume.

use std::{fs, io, path::{Path, PathBuf}};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::equalizer::Gains;

/// What the person picked on the Settings page, besides what the library keeps.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// Closing the window leaves the music on, with the icon near the clock.
    pub keep_playing: bool,
    /// `None` until the person picks, so Soloist keeps what it had.
    pub normalize: Option<bool>,
    pub check_updates: bool,
    /// The first run got to the end once.
    pub setup_done: bool,
    /// Size of everything in the window, in percent.
    pub zoom: i32,
    /// Lyrics in other alphabets also come in Latin letters.
    pub romanize: bool,
    /// Lyrics also come in another language. Not stored, so the app always opens with the original.
    #[serde(skip)]
    pub translate: bool,
    /// Which one, or empty for the one of Windows.
    pub translate_to: String,
    /// Moves smoothly even if Windows has its animation effects off.
    pub always_animate: bool,
    /// The most times the window is drawn in a second.
    pub frames: i32,
    /// How much later the lyrics light up, in tenths of a second. Negative is earlier.
    pub lyrics_delay: i32,
    pub equalizer: bool,
    pub gains: Gains,
}

impl Default for Settings {
    fn default() -> Self {
        Self { keep_playing: false, normalize: None, check_updates: true, setup_done: false, zoom: 100, romanize: true, translate: false, translate_to: String::new(), always_animate: false, frames: 60, lyrics_delay: 0, equalizer: false, gains: Gains::default() }
    }
}

impl Settings {
    /// What the equalizer does to the sound now.
    pub fn sound(&self) -> Gains {
        if self.equalizer { self.gains } else { Gains::default() }
    }
}

pub fn read_settings(file: &Path) -> Settings {
    fs::read(file).ok().and_then(|t| serde_json::from_slice(&t).ok()).unwrap_or_default()
}

/// Windows data folder for this user.
/// With SUZU_MUSIC_TEST, the folder it names: to try the first run again without touching the real data.
pub fn local_data() -> PathBuf {
    std::env::var_os("SUZU_MUSIC_TEST").or_else(|| std::env::var_os("LOCALAPPDATA")).map_or_else(std::env::temp_dir, PathBuf::from)
}

/// Writes to a temporary file and swaps at the end, so half a file is never left behind.
pub fn save(file: &Path, data: &impl Serialize) -> io::Result<()> {
    let temporary = file.with_extension("tmp");
    fs::write(&temporary, serde_json::to_vec(data)?)?;
    fs::rename(temporary, file)
}

/// Volume from the last time the app was used.
pub fn read_volume(file: &Path) -> Option<u8> {
    let v: Value = serde_json::from_str(&fs::read_to_string(file).ok()?).ok()?;
    // "geral" is the name the first versions used.
    v["volume"].as_u64().or(v["geral"].as_u64()).map(|n| n.min(100) as u8)
}

pub fn save_volume(file: &Path, volume: u8) -> io::Result<()> {
    save(file, &json!({"volume": volume}))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_missing_from_the_file_keep_their_default() {
        let file = std::env::temp_dir().join(format!("suzu-settings-{}.json", std::process::id()));
        fs::write(&file, r#"{"keep_playing":true}"#).unwrap();
        assert_eq!(read_settings(&file), Settings { keep_playing: true, ..Settings::default() });
        let picked = Settings { normalize: Some(false), check_updates: false, ..Settings::default() };
        save(&file, &picked).unwrap();
        assert_eq!(read_settings(&file), picked);
        // The translation is only for while the app is open, and its language stays.
        save(&file, &Settings { translate: true, translate_to: "ja".into(), ..Settings::default() }).unwrap();
        assert_eq!(read_settings(&file), Settings { translate_to: "ja".into(), ..Settings::default() });
        fs::write(&file, r#"{"translate":true}"#).unwrap();
        assert!(!read_settings(&file).translate);
    }

    #[test]
    fn remembers_the_volume() {
        let file = std::env::temp_dir().join(format!("suzu-{}.json", std::process::id()));
        save_volume(&file, 70).unwrap();
        assert_eq!(read_volume(&file), Some(70));
        // File from the versions that had a volume per song.
        fs::write(&file, r#"{"volume":51,"songs":{"a":10}}"#).unwrap();
        assert_eq!(read_volume(&file), Some(51));
        fs::write(&file, "{broken").unwrap();
        assert_eq!(read_volume(&file), None);
    }
}
