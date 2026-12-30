//! User settings, kept as JSON in %APPDATA%\agent-pill\settings.json.

use crate::layout::{self, Widget};
use crate::providers::{self, DEFAULT_ORDER, LEGACY_ORDER, N, PROVIDERS};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::PathBuf;

pub const DEFAULT_PROVIDER_ORDER: [u8; N] = DEFAULT_ORDER;

/// Accepts both legacy `[bool; 4]` arrays (`[claude, codex, opencode, antigravity]`)
/// and keyed `{ "claude": true, ... }` maps. Unspecified providers default to enabled.
fn deserialize_providers<'de, D: serde::Deserializer<'de>>(d: D) -> Result<[bool; N], D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Raw {
        Array(Vec<bool>),
        Map(BTreeMap<String, bool>),
    }
    let mut out = [true; N];
    match Raw::deserialize(d)? {
        Raw::Array(v) => {
            for (pos, &on) in v.iter().enumerate() {
                if let Some(&idx) = LEGACY_ORDER.get(pos) {
                    out[idx as usize] = on;
                } else if pos < N {
                    out[pos] = on;
                }
            }
        }
        Raw::Map(map) => {
            for (k, on) in map {
                if let Some(i) = providers::by_id(&k) {
                    out[i] = on;
                }
            }
        }
    }
    Ok(out)
}

fn serialize_providers<S: serde::Serializer>(arr: &[bool; N], s: S) -> Result<S::Ok, S::Error> {
    let mut map = BTreeMap::new();
    for (i, &on) in arr.iter().enumerate() {
        map.insert(providers::id(i as u8), on);
    }
    map.serialize(s)
}

fn default_provider_order() -> [u8; N] {
    DEFAULT_PROVIDER_ORDER
}

fn deserialize_provider_order<'de, D: serde::Deserializer<'de>>(d: D) -> Result<[u8; N], D::Error> {
    let raw: Vec<String> = Vec::deserialize(d)?;
    let mut out = Vec::with_capacity(N);
    for id in raw {
        if let Some(i) = providers::by_id(&id) {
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
    let ids: Vec<&str> = order.iter().map(|&i| providers::id(i)).collect();
    ids.serialize(s)
}

/// Legacy card entry kept solely for one-way migration into `widgets`.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct LegacyCard {
    pub id: String,
    pub on: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    #[serde(
        deserialize_with = "deserialize_providers",
        serialize_with = "serialize_providers"
    )]
    pub providers: [bool; N],
    #[serde(
        default = "default_provider_order",
        deserialize_with = "deserialize_provider_order",
        serialize_with = "serialize_provider_order"
    )]
    pub provider_order: [u8; N],
    /// Widget grid layout (independent per-provider limit widgets + resizable tiles).
    #[serde(default)]
    pub widgets: Vec<Widget>,
    /// Legacy flat card order (migrated into `widgets` on load, not written back).
    #[serde(default, skip_serializing)]
    pub cards: Vec<LegacyCard>,
    pub limits_as: String,   // "used" | "left"
    pub limit_focus: String, // "session" | "week" (legacy "smart"/"most" treated as "session")
    pub period: String,      // "today" | "week" | "month" | "all"
    pub pill_pos: String,    // "taskbar" | "top-left" | "top-center" | "top-right"
    pub pill_when_hidden: bool,
    pub pill_when_dictating: bool, // with a hidden taskbar and `pill_when_hidden` off
    pub pill_live: bool,
    pub pill_readout: String, // "time" | "tokens" | "limit" | "cost"
    pub pill_idle: String,    // "limits" | "spend" | "logo"
    pub awake_agents: bool,   // keep the PC (not the screens) awake while agents work
    pub dictate: bool,
    pub dictate_paused: bool,   // button in the panel
    pub dictate_key: String,    // `dictate::KEYS`
    pub dictate_lang: String,   // `dictate::LANGUAGES`
    pub dictate_engine: String, // "gpu" | "cpu"
    pub dictate_model: String,  // `speech::MODELS`
    pub finish_alert: bool,
    pub finish_min_s: i64,
    pub limit_alert: bool,
    pub limit_at: f64,
    pub budget: f64,
    pub price_updates: bool,
    pub history_dir: String,
}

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

pub fn default_widgets() -> Vec<Widget> {
    let mut out = vec![
        Widget::new("awake", 0, 0, 2, 1, true),
        Widget::new("limit:claude", 0, 1, 1, 1, true),
        Widget::new("limit:antigravity", 1, 1, 1, 1, true),
        Widget::new("spending", 0, 2, 1, 1, true),
        Widget::new("now", 1, 2, 1, 1, true),
        Widget::new("trend", 0, 3, 2, 1, true),
        Widget::new("models", 0, 4, 1, 1, true),
        Widget::new("projects", 1, 4, 1, 1, true),
        Widget::new("activity", 0, 5, 2, 1, true),
    ];
    let mut row = 6u16;
    for p in PROVIDERS.iter().filter(|p| p.reports_limits()) {
        let id = format!("limit:{}", p.id);
        if !out.iter().any(|w| w.id == id) {
            out.push(Widget::new(id, 0, row, 1, 1, true));
            row += 1;
        }
    }
    out
}

/// Converts legacy flat `cards` into 2-column grid `widgets`, preserving order and visibility.
fn migrate_legacy_cards(cards: &[LegacyCard], provider_order: &[u8; N]) -> Vec<Widget> {
    let mut out = Vec::new();
    let mut col = 0u8;
    let mut row = 0u16;
    let mut push = |id: String, on: bool| {
        let (w, h) = layout::default_size(&id);
        if w == 2 && col > 0 {
            col = 0;
            row += 1;
        }
        out.push(Widget::new(id, col, row, w, h, on));
        if w == 2 {
            col = 0;
            row += 1;
        } else if col == 0 {
            col = 1;
        } else {
            col = 0;
            row += 1;
        }
    };
    for c in cards {
        if c.id == "limits" {
            for &p in provider_order {
                if PROVIDERS[p as usize].reports_limits() {
                    push(format!("limit:{}", providers::id(p)), c.on);
                }
            }
        } else if matches!(c.id.as_str(), "awake" | "spending" | "now" | "trend" | "models" | "projects" | "activity") {
            push(c.id.clone(), c.on);
        }
    }
    out
}

/// Ensures every known widget exists in `widgets` without dropping unknown ids or disturbing placement.
fn complete_widgets(widgets: &mut Vec<Widget>, legacy_cards: &[LegacyCard], provider_order: &[u8; N]) {
    if widgets.is_empty() {
        if !legacy_cards.is_empty() {
            *widgets = migrate_legacy_cards(legacy_cards, provider_order);
        } else {
            *widgets = default_widgets();
        }
    }
    for w in widgets.iter_mut() {
        w.clamp();
    }
    let mut next_row = widgets.iter().map(|w| w.row + w.h as u16).max().unwrap_or(0);
    for def in default_widgets() {
        if !widgets.iter().any(|w| w.id == def.id) {
            widgets.push(Widget::new(def.id, 0, next_row, def.w, def.h, true));
            next_row += def.h as u16;
        }
    }
    layout::resolve(widgets, None, |w| w.on);
}

impl Default for Settings {
    fn default() -> Self {
        let nvidia = crate::speech::has_nvidia();
        Settings {
            providers: [true; N],
            provider_order: DEFAULT_PROVIDER_ORDER,
            widgets: default_widgets(),
            cards: Vec::new(),
            limits_as: "used".into(),
            limit_focus: "session".into(),
            period: "today".into(),
            pill_pos: "taskbar".into(),
            pill_when_hidden: true,
            pill_when_dictating: true,
            pill_live: true,
            pill_readout: "time".into(),
            pill_idle: "limits".into(),
            awake_agents: true,
            dictate: false,
            dictate_paused: false,
            dictate_key: "rctrl".into(),
            dictate_lang: "auto".into(),
            dictate_engine: if nvidia { "gpu" } else { "cpu" }.into(),
            dictate_model: if nvidia { "turbo" } else { "small" }.into(),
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
        let legacy = std::mem::take(&mut s.cards);
        complete_widgets(&mut s.widgets, &legacy, &s.provider_order);
        if s.history_dir.trim().is_empty() {
            s.history_dir = Settings::default().history_dir;
        }
        let former = old_app_dir().to_string_lossy().into_owned();
        if let Some(rest) = s.history_dir.strip_prefix(&former) {
            s.history_dir = format!("{}{rest}", app_dir().to_string_lossy());
            let _ = s.save();
        }
        s
    }

    pub fn save(&self) -> std::io::Result<()> {
        let dir = app_dir();
        std::fs::create_dir_all(&dir)?;
        let path = dir.join("settings.json");
        let tmp = dir.join("settings.json.tmp");
        std::fs::write(&tmp, serde_json::to_string_pretty(self)?)?;
        std::fs::rename(&tmp, &path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::providers::{ANTIGRAVITY, CLAUDE, CODEX, OPENCODE};

    #[test]
    fn legacy_settings_migrate_providers_and_cards_to_independent_widgets() {
        let json = r#"{
            "providers": [true, false, true, true],
            "provider_order": ["codex", "antigravity"],
            "cards": [
                {"id": "awake", "on": true},
                {"id": "limits", "on": true},
                {"id": "spending", "on": false},
                {"id": "now", "on": true}
            ]
        }"#;
        let mut s: Settings = serde_json::from_str(json).unwrap();
        let legacy = std::mem::take(&mut s.cards);
        complete_widgets(&mut s.widgets, &legacy, &s.provider_order);

        assert!(s.providers[CLAUDE as usize]);
        assert!(!s.providers[CODEX as usize]);
        assert!(s.providers[OPENCODE as usize]);
        assert!(s.providers[ANTIGRAVITY as usize]);
        assert_eq!(s.provider_order[0], CODEX);
        assert_eq!(s.provider_order[1], ANTIGRAVITY);

        // Limits expanded into independent widgets
        let claude_w = s.widgets.iter().find(|w| w.id == "limit:claude").unwrap();
        let agy_w = s.widgets.iter().find(|w| w.id == "limit:antigravity").unwrap();
        let spend_w = s.widgets.iter().find(|w| w.id == "spending").unwrap();
        assert!(claude_w.on && agy_w.on);
        assert!(!spend_w.on);
        assert_eq!((claude_w.w, claude_w.h), (1, 1));
    }

    #[test]
    fn settings_roundtrip_with_map_providers_and_widgets() {
        let mut s = Settings::default();
        s.providers[OPENCODE as usize] = false;
        let json = serde_json::to_string(&s).unwrap();
        let back: Settings = serde_json::from_str(&json).unwrap();
        assert!(!back.providers[OPENCODE as usize]);
        assert!(back.providers[CLAUDE as usize]);
        assert_eq!(back.widgets, s.widgets);
    }

    #[test]
    fn dictation_is_off_for_new_and_old_settings() {
        assert!(!Settings::default().dictate);
        let old: Settings = serde_json::from_str(r#"{"pill_pos": "taskbar"}"#).unwrap();
        assert!(!old.dictate);
        assert_eq!(old.dictate_key, "rctrl");
    }
}
