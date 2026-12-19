//! User settings, stored as JSON in %LOCALAPPDATA%\VelaPlayer\config.json.
//! A file that cannot be read is moved aside (config.json.broken) and the defaults are used.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// Equalizer values in dB: the preamp, then the ten bands from 60 Hz to 16 kHz.
pub const EQ_DEFAULT: [f32; 11] = [5.0, 8.0, 4.8, -5.6, -8.0, -3.2, 4.0, 8.8, 11.2, 11.2, 11.2];
/// The sliders run from minus to plus this many dB.
pub const EQ_LIMIT: f32 = 12.0;

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default)]
pub struct Config {
    pub window_width: u32,
    pub window_height: u32,
    pub volume: i32,
    pub last_folder: Option<String>,
    pub language: String,
    pub dark: bool,
    pub library_folders: Vec<String>,
    /// Index into the playback speed list.
    pub speed: usize,
    pub eq: Vec<f32>,
    /// The file that was playing when the window closed, and where it was.
    pub last_file: Option<String>,
    pub last_pos_ms: i64,
    /// Lengths in milliseconds of files libVLC was asked about, keyed by full path. Filled in
    /// the background so the next start shows durations at once.
    pub durations: BTreeMap<String, i64>,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            window_width: 1100,
            window_height: 700,
            volume: 80,
            last_folder: None,
            language: "en".into(),
            dark: true,
            library_folders: Vec::new(),
            speed: 1,
            eq: EQ_DEFAULT.to_vec(),
            last_file: None,
            last_pos_ms: 0,
            durations: BTreeMap::new(),
        }
    }
}

/// Set by the UI self-test so its settings go to a temporary folder, not to the user's profile.
static PATH_OVERRIDE: OnceLock<PathBuf> = OnceLock::new();

pub fn use_test_folder(dir: &Path) {
    let _ = PATH_OVERRIDE.set(dir.join("config.json"));
}

pub fn config_path() -> Option<PathBuf> {
    if let Some(p) = PATH_OVERRIDE.get() {
        return Some(p.clone());
    }
    dirs::data_local_dir().map(|d| d.join("VelaPlayer").join("config.json"))
}

/// Where v0.3.1 and older builds kept the settings (the roaming profile).
fn legacy_config_path() -> Option<PathBuf> {
    dirs::config_dir().map(|d| d.join("VelaPlayer").join("config.json"))
}

pub fn parse(text: &str) -> Config {
    let mut cfg: Config = serde_json::from_str(text).unwrap_or_default();
    cfg.window_width = cfg.window_width.clamp(480, 8000);
    cfg.window_height = cfg.window_height.clamp(320, 8000);
    cfg.volume = cfg.volume.clamp(0, 200);
    cfg.speed = cfg.speed.min(4);
    if cfg.eq.len() != EQ_DEFAULT.len() {
        cfg.eq = EQ_DEFAULT.to_vec();
    }
    for v in cfg.eq.iter_mut() {
        *v = if v.is_finite() { v.clamp(-EQ_LIMIT, EQ_LIMIT) } else { 0.0 };
    }
    cfg.last_pos_ms = cfg.last_pos_ms.max(0);
    cfg.durations.retain(|_, ms| *ms > 0);
    if cfg.language != "ar" {
        cfg.language = "en".into();
    }
    cfg
}

/// Reads the settings file. A file that is not valid JSON is kept as config.json.broken.
fn read_file(path: &Path) -> Option<Config> {
    let text = fs::read_to_string(path).ok()?;
    if serde_json::from_str::<Config>(&text).is_err() {
        let _ = fs::rename(path, path.with_extension("json.broken"));
        return Some(Config::default());
    }
    Some(parse(&text))
}

pub fn load() -> Config {
    if let Some(cfg) = config_path().and_then(|p| read_file(&p)) {
        return cfg;
    }
    if PATH_OVERRIDE.get().is_none() {
        if let Some(text) = legacy_config_path().and_then(|p| fs::read_to_string(p).ok()) {
            return parse(&text);
        }
    }
    Config::default()
}

pub fn save(cfg: &Config) -> Result<(), String> {
    let path = config_path().ok_or("no config folder")?;
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    let text = serde_json::to_string_pretty(cfg).map_err(|e| e.to_string())?;
    let tmp = path.with_extension("json.tmp");
    fs::write(&tmp, text).map_err(|e| e.to_string())?;
    fs::rename(&tmp, &path).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_fields_fall_back_to_defaults() {
        let cfg = parse(r#"{"volume": 40}"#);
        assert_eq!(cfg.volume, 40);
        assert_eq!(cfg.window_width, 1100);
        assert_eq!(cfg.language, "en");
        assert_eq!(cfg.eq.len(), EQ_DEFAULT.len());
    }

    #[test]
    fn broken_json_gives_defaults() {
        assert_eq!(parse("not json"), Config::default());
    }

    #[test]
    fn values_are_clamped_and_round_trip() {
        let mut cfg = Config::default();
        cfg.volume = 500;
        cfg.language = "fr".into();
        cfg.eq[2] = 40.0;
        cfg.speed = 9;
        let fixed = parse(&serde_json::to_string(&cfg).unwrap());
        assert_eq!(fixed.volume, 200);
        assert_eq!(fixed.language, "en");
        assert_eq!(fixed.eq[2], EQ_LIMIT);
        assert_eq!(fixed.speed, 4);
    }

    #[test]
    fn durations_round_trip_and_bad_values_are_dropped() {
        let cfg = parse(r#"{"durations": {"C:\\a.mkv": 61000, "C:\\b.mkv": -5, "C:\\c.mkv": 0}}"#);
        assert_eq!(cfg.durations.len(), 1);
        assert_eq!(cfg.durations.get("C:\\a.mkv"), Some(&61000));
        let again = parse(&serde_json::to_string(&cfg).unwrap());
        assert_eq!(again.durations, cfg.durations);
    }
}
