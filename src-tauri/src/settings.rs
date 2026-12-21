//! User settings, kept as JSON in %APPDATA%\agent-island\settings.json.

use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Card {
    pub id: String,
    pub on: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub providers: [bool; 3], // claude, codex, opencode
    pub cards: Vec<Card>,
    pub limits_as: String,   // "used" | "left"
    pub limit_focus: String, // "smart" | "most" | "session" | "week"
    pub period: String,      // "today" | "week" | "month" | "all"
    pub pill_pos: String,       // "taskbar" | "top-left" | "top-center" | "top-right"
    pub pill_when_hidden: bool, // taskbar mode: show while the taskbar is auto-hidden
    pub pill_live: bool,
    pub pill_readout: String, // "time" | "tokens" | "limit" | "cost"
    pub pill_idle: String,    // "limits" | "spend" | "logo"
    pub finish_alert: bool,
    pub finish_min_s: i64,
    pub limit_alert: bool,
    pub limit_at: f64,
    pub budget: f64,
    pub price_updates: bool,
    pub history_dir: String,
}

pub const CARDS: [&str; 7] = ["limits", "spending", "now", "trend", "models", "projects", "activity"];

pub fn app_dir() -> PathBuf {
    PathBuf::from(std::env::var("APPDATA").unwrap_or_else(|_| ".".into())).join("agent-island")
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            providers: [true; 3],
            cards: CARDS.iter().map(|id| Card { id: id.to_string(), on: true }).collect(),
            limits_as: "used".into(),
            limit_focus: "smart".into(),
            period: "today".into(),
            pill_pos: "taskbar".into(),
            pill_when_hidden: true,
            pill_live: true,
            pill_readout: "time".into(),
            pill_idle: "limits".into(),
            finish_alert: true,
            finish_min_s: 60,
            limit_alert: true,
            limit_at: 80.0,
            budget: 0.0,
            price_updates: true,
            history_dir: app_dir().join("history").to_string_lossy().into_owned(),
        }
    }
}

impl Settings {
    pub fn load() -> Settings {
        let mut s: Settings = std::fs::read_to_string(app_dir().join("settings.json"))
            .ok()
            .and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or_default();
        // cards added in later versions join at the end
        for id in CARDS {
            if !s.cards.iter().any(|c| c.id == id) {
                s.cards.push(Card { id: id.into(), on: true });
            }
        }
        s.cards.retain(|c| CARDS.contains(&c.id.as_str()));
        if s.history_dir.trim().is_empty() {
            s.history_dir = Settings::default().history_dir;
        }
        s
    }

    pub fn save(&self) -> std::io::Result<()> {
        std::fs::create_dir_all(app_dir())?;
        std::fs::write(app_dir().join("settings.json"), serde_json::to_string_pretty(self)?)
    }
}
