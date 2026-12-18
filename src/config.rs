//! User settings, stored as JSON in the per-user config folder
//! (%APPDATA%\VelaPlayer\config.json on Windows).

use serde::{Deserialize, Serialize};
use std::fs;
use std::path::PathBuf;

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
        }
    }
}

pub fn config_path() -> Option<PathBuf> {
    dirs::config_dir().map(|d| d.join("VelaPlayer").join("config.json"))
}

pub fn parse(text: &str) -> Config {
    let mut cfg: Config = serde_json::from_str(text).unwrap_or_default();
    cfg.window_width = cfg.window_width.clamp(480, 8000);
    cfg.window_height = cfg.window_height.clamp(320, 8000);
    cfg.volume = cfg.volume.clamp(0, 200);
    if cfg.language != "ar" {
        cfg.language = "en".into();
    }
    cfg
}

pub fn load() -> Config {
    config_path()
        .and_then(|p| fs::read_to_string(p).ok())
        .map(|t| parse(&t))
        .unwrap_or_default()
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
        let fixed = parse(&serde_json::to_string(&cfg).unwrap());
        assert_eq!(fixed.volume, 200);
        assert_eq!(fixed.language, "en");
    }
}
