//! User settings, kept as JSON in %APPDATA%\agent-pill\settings.json.

use serde::{Deserialize, Serialize};
use crate::usage::N;
use std::path::PathBuf;

/// Reads the provider switches; files from older versions have fewer, the new ones start on.
fn providers<'de, D: serde::Deserializer<'de>>(d: D) -> Result<[bool; N], D::Error> {
    let v: Vec<bool> = Vec::deserialize(d)?;
    Ok(std::array::from_fn(|i| v.get(i).copied().unwrap_or(true)))
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Card {
    pub id: String,
    pub on: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    #[serde(deserialize_with = "providers")]
    pub providers: [bool; N], // claude, codex, opencode, antigravity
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
    PathBuf::from(std::env::var("APPDATA").unwrap_or_else(|_| ".".into())).join("agent-pill")
}

/// Folder of the app's former name "Agent Island".
fn old_app_dir() -> PathBuf {
    PathBuf::from(std::env::var("APPDATA").unwrap_or_else(|_| ".".into())).join("agent-island")
}

/// Moves settings and history from the former folder, once.
fn migrate() {
    let (old, new) = (old_app_dir(), app_dir());
    if old.exists() && !new.exists() {
        if let Err(e) = std::fs::rename(&old, &new) {
            eprintln!("moving {} to {}: {e}", old.display(), new.display());
        }
    }
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            providers: [true; N],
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
        migrate();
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
        // a history folder inside the former app folder moved with it
        let former = old_app_dir().to_string_lossy().into_owned();
        if let Some(rest) = s.history_dir.strip_prefix(&former) {
            s.history_dir = format!("{}{rest}", app_dir().to_string_lossy());
            let _ = s.save();
        }
        s
    }

    pub fn save(&self) -> std::io::Result<()> {
        std::fs::create_dir_all(app_dir())?;
        std::fs::write(app_dir().join("settings.json"), serde_json::to_string_pretty(self)?)
    }
}
