//! User settings, kept as JSON in %APPDATA%\agent-pill\settings.json.

use crate::usage::{ANTIGRAVITY, CLAUDE, CODEX, N, OPENCODE, PROVIDER_IDS};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

pub const DEFAULT_PROVIDER_ORDER: [u8; N] = [CLAUDE, ANTIGRAVITY, CODEX, OPENCODE];

/// Reads the provider switches; files from older versions have fewer, the new ones start on.
fn providers<'de, D: serde::Deserializer<'de>>(d: D) -> Result<[bool; N], D::Error> {
    let v: Vec<bool> = Vec::deserialize(d)?;
    Ok(std::array::from_fn(|i| v.get(i).copied().unwrap_or(true)))
}

fn default_provider_order() -> [u8; N] {
    DEFAULT_PROVIDER_ORDER
}

fn deserialize_provider_order<'de, D: serde::Deserializer<'de>>(d: D) -> Result<[u8; N], D::Error> {
    let raw: Vec<String> = Vec::deserialize(d)?;
    let mut out = Vec::with_capacity(N);
    for id in raw {
        if let Some(i) = PROVIDER_IDS.iter().position(|&p| p == id) {
            let p = i as u8;
            if !out.contains(&p) {
                out.push(p);
            }
        }
    }
    for p in DEFAULT_PROVIDER_ORDER {
        if !out.contains(&p) {
            out.push(p);
        }
    }
    Ok(std::array::from_fn(|i| out[i]))
}

fn serialize_provider_order<S: serde::Serializer>(order: &[u8; N], s: S) -> Result<S::Ok, S::Error> {
    let ids: Vec<&str> = order.iter().map(|&i| PROVIDER_IDS[i as usize]).collect();
    ids.serialize(s)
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
    #[serde(
        default = "default_provider_order",
        deserialize_with = "deserialize_provider_order",
        serialize_with = "serialize_provider_order"
    )]
    pub provider_order: [u8; N],
    pub cards: Vec<Card>,
    pub limits_as: String,   // "used" | "left"
    pub limit_focus: String, // "session" | "week" (legacy "smart"/"most" treated as "session")
    pub period: String,      // "today" | "week" | "month" | "all"
    pub pill_pos: String,       // "taskbar" | "top-left" | "top-center" | "top-right"
    pub pill_when_hidden: bool, // taskbar mode: show while the taskbar is auto-hidden
    pub pill_live: bool,
    pub pill_readout: String, // "time" | "tokens" | "limit" | "cost"
    pub pill_idle: String,    // "limits" | "spend" | "logo"
    pub awake_agents: bool, // keep the PC (not the screens) awake while agents work
    pub finish_alert: bool,
    pub finish_min_s: i64,
    pub limit_alert: bool,
    pub limit_at: f64,
    pub budget: f64,
    pub price_updates: bool,
    pub history_dir: String,
}

pub const CARDS: [&str; 8] = ["awake", "limits", "spending", "now", "trend", "models", "projects", "activity"];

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
            provider_order: DEFAULT_PROVIDER_ORDER,
            cards: CARDS.iter().map(|id| Card { id: id.to_string(), on: true }).collect(),
            limits_as: "used".into(),
            limit_focus: "session".into(),
            period: "today".into(),
            pill_pos: "taskbar".into(),
            pill_when_hidden: true,
            pill_live: true,
            pill_readout: "time".into(),
            pill_idle: "limits".into(),
            awake_agents: true,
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

/// Cards added in later versions join at their default position.
fn complete_cards(cards: &mut Vec<Card>) {
    cards.retain(|c| CARDS.contains(&c.id.as_str()));
    for (i, id) in CARDS.iter().enumerate() {
        if !cards.iter().any(|c| c.id == *id) {
            cards.insert(i.min(cards.len()), Card { id: id.to_string(), on: true });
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
        complete_cards(&mut s.cards);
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn new_cards_join_at_their_default_position() {
        let card = |id: &str| Card { id: id.into(), on: id != "trend" };
        let mut cards: Vec<Card> = ["now", "limits", "gone", "spending", "trend", "models", "projects", "activity"].map(card).into();
        complete_cards(&mut cards);
        let ids: Vec<&str> = cards.iter().map(|c| c.id.as_str()).collect();
        assert_eq!(ids, ["awake", "now", "limits", "spending", "trend", "models", "projects", "activity"]);
        assert!(!cards[4].on);
    }

    #[test]
    fn provider_order_defaults_and_roundtrips() {
        let legacy: Settings = serde_json::from_str("{}").unwrap();
        assert_eq!(legacy.provider_order, [CLAUDE, ANTIGRAVITY, CODEX, OPENCODE]);

        let custom: Settings = serde_json::from_str(r#"{"provider_order":["codex","antigravity"]}"#).unwrap();
        assert_eq!(custom.provider_order, [CODEX, ANTIGRAVITY, CLAUDE, OPENCODE]);

        let json = serde_json::to_string(&custom).unwrap();
        let back: Settings = serde_json::from_str(&json).unwrap();
        assert_eq!(back.provider_order, custom.provider_order);
    }
}
