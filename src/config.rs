//! App settings & theme constants (ported from `setting.json` and `theme.json`).

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::db::app_dir;

pub const VERSION: &str = "2.0.4";
/// Relock to Home after this many seconds in the background.
pub const SESSION_TIMEOUT_SECS: u64 = 900;

// Theme colors (hex) from resources/theme.json.
pub const MAJOR_TEXT: &str = "#4F4F4F";
pub const MINOR_TEXT: &str = "#828282";
pub const FAIL_BG: &str = "#EB5757";

/// Selectable accent colors (matches the RN palette).
pub const ACCENT_COLORS: [&str; 4] = ["#6FCF97", "#27AE60", "#2F80ED", "#F2994A"];
pub const DEFAULT_ACCENT: &str = "#6FCF97";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MongoSetting {
    #[serde(rename = "backupURL")]
    pub backup_url: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Settings {
    pub mongodb: MongoSetting,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            mongodb: MongoSetting {
                backup_url: "http://192.168.0.150:3300".to_string(),
            },
        }
    }
}

fn settings_path() -> PathBuf {
    let mut p = app_dir();
    p.push("setting.json");
    p
}

/// Load `~/.mynote/setting.json`, creating it with defaults on first run.
pub fn load_settings() -> Settings {
    let path = settings_path();
    if let Ok(text) = std::fs::read_to_string(&path) {
        if let Ok(s) = serde_json::from_str::<Settings>(&text) {
            return s;
        }
    }
    let defaults = Settings::default();
    let _ = std::fs::create_dir_all(app_dir());
    if let Ok(text) = serde_json::to_string_pretty(&defaults) {
        let _ = std::fs::write(&path, text);
    }
    defaults
}

/// Parse a `#RRGGBB` hex string into an egui color; falls back to the default accent.
pub fn hex_color(hex: &str) -> egui::Color32 {
    let h = hex.trim_start_matches('#');
    if h.len() == 6 {
        if let (Ok(r), Ok(g), Ok(b)) = (
            u8::from_str_radix(&h[0..2], 16),
            u8::from_str_radix(&h[2..4], 16),
            u8::from_str_radix(&h[4..6], 16),
        ) {
            return egui::Color32::from_rgb(r, g, b);
        }
    }
    egui::Color32::from_rgb(0x6F, 0xCF, 0x97)
}

/// Persist the chosen accent color (like the RN app's AsyncStorage `MyNote` key).
pub fn save_accent(hex: &str) {
    let mut p = app_dir();
    p.push("accent.txt");
    let _ = std::fs::create_dir_all(app_dir());
    let _ = std::fs::write(p, hex);
}

pub fn load_accent() -> String {
    let mut p = app_dir();
    p.push("accent.txt");
    std::fs::read_to_string(p)
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| DEFAULT_ACCENT.to_string())
}
