//! Plan limits read from the agent CLIs without making a model request, plus a
//! minimal on-disk cache (`%LOCALAPPDATA%\agent-pill\limits.json`) so startup
//! shows the last known state immediately without spawning any CLI.

use crate::providers::{self, ANTIGRAVITY, CLAUDE, N};
use crate::usage::LimitWindow;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct PlanLimits {
    pub windows: Vec<LimitWindow>,
    pub plan: String,
    pub observed: i64,
    pub error: Option<String>,
    /// True when loaded from disk cache before a fresh check this session.
    pub cached: bool,
}

#[derive(Serialize, Deserialize)]
struct CachedWindow {
    label: String,
    group: Option<String>,
    used: f64,
    resets_at: Option<i64>,
    minutes: f64,
}

#[derive(Serialize, Deserialize)]
struct CachedProvider {
    plan: String,
    observed: i64,
    windows: Vec<CachedWindow>,
}

#[derive(Serialize, Deserialize)]
struct LimitsCacheFile {
    version: u32,
    providers: BTreeMap<String, CachedProvider>,
}

fn cache_path() -> PathBuf {
    let base = std::env::var("LOCALAPPDATA").unwrap_or_else(|_| ".".into());
    PathBuf::from(base).join("agent-pill").join("limits.json")
}

fn static_label(s: &str) -> Option<&'static str> {
    match s {
        "Session" => Some("Session"),
        "Week" => Some("Week"),
        "Month" => Some("Month"),
        _ => None,
    }
}

fn static_group(s: Option<&str>) -> Option<&'static str> {
    match s {
        Some("Gemini") => Some("Gemini"),
        Some("Claude") => Some("Claude"),
        _ => None,
    }
}

fn from_cache_json(text: &str) -> [PlanLimits; N] {
    let mut out: [PlanLimits; N] = std::array::from_fn(|_| PlanLimits::default());
    let Ok(file) = serde_json::from_str::<LimitsCacheFile>(text) else {
        return out;
    };
    for (id, entry) in file.providers {
        let Some(idx) = providers::by_id(&id) else { continue };
        let windows: Vec<LimitWindow> = entry
            .windows
            .into_iter()
            .filter_map(|w| {
                Some(LimitWindow {
                    label: static_label(&w.label)?,
                    group: static_group(w.group.as_deref()),
                    used: w.used.clamp(0.0, 100.0),
                    resets_at: w.resets_at,
                    minutes: w.minutes,
                })
            })
            .collect();
        if !windows.is_empty() && entry.observed > 0 {
            out[idx] = PlanLimits {
                windows,
                plan: entry.plan,
                observed: entry.observed,
                error: None,
                cached: true,
            };
        }
    }
    out
}

fn to_cache_json(limits: &[PlanLimits; N]) -> Result<String, String> {
    let mut map = BTreeMap::new();
    for (i, l) in limits.iter().enumerate() {
        if l.observed <= 0 || l.windows.is_empty() {
            continue;
        }
        map.insert(
            providers::id(i as u8).to_string(),
            CachedProvider {
                plan: l.plan.clone(),
                observed: l.observed,
                windows: l
                    .windows
                    .iter()
                    .map(|w| CachedWindow {
                        label: w.label.to_string(),
                        group: w.group.map(str::to_string),
                        used: w.used,
                        resets_at: w.resets_at,
                        minutes: w.minutes,
                    })
                    .collect(),
            },
        );
    }
    serde_json::to_string(&LimitsCacheFile { version: 1, providers: map }).map_err(|e| e.to_string())
}

pub fn load_cache() -> [PlanLimits; N] {
    std::fs::read_to_string(cache_path())
        .map(|t| from_cache_json(&t))
        .unwrap_or_else(|_| std::array::from_fn(|_| PlanLimits::default()))
}

pub fn save_cache(limits: &[PlanLimits; N]) {
    let Ok(json) = to_cache_json(limits) else { return };
    let path = cache_path();
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let tmp = path.with_extension("json.tmp");
    if std::fs::write(&tmp, json).is_ok() {
        let _ = std::fs::rename(&tmp, &path);
    }
}

pub fn fetch_provider(provider: u8) -> Option<Result<PlanLimits, String>> {
    match provider {
        CLAUDE => Some(fetch_claude()),
        ANTIGRAVITY => Some(fetch_agy()),
        _ => None,
    }
}

fn find_exe(extra_dirs: &[PathBuf], name: &str) -> Option<PathBuf> {
    let mut dirs = extra_dirs.to_vec();
    if let Some(path) = std::env::var_os("PATH") {
        dirs.extend(std::env::split_paths(&path));
    }
    dirs.into_iter().map(|d| d.join(name)).find(|p| p.is_file())
}

fn find_claude() -> Option<PathBuf> {
    let home = PathBuf::from(std::env::var("USERPROFILE").unwrap_or_default());
    find_exe(&[home.join(".local").join("bin")], "claude.exe")
}

fn find_agy() -> Option<PathBuf> {
    let local = PathBuf::from(std::env::var("LOCALAPPDATA").unwrap_or_default());
    find_exe(&[local.join("agy").join("bin")], "agy.exe")
}

fn ms(s: &Value) -> Option<i64> {
    s.as_str()
        .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
        .map(|d| d.timestamp_millis())
}

pub fn fetch_claude() -> Result<PlanLimits, String> {
    let exe = find_claude().ok_or("Claude Code not found")?;
    let mut cmd = Command::new(exe);
    cmd.args([
        "--print", "--input-format", "stream-json", "--output-format", "stream-json", "--verbose",
        "--no-session-persistence", "--tools", "", "--strict-mcp-config", "--mcp-config",
        r#"{"mcpServers":{}}"#, "--setting-sources", "", "--settings", r#"{"disableAllHooks":true}"#,
    ])
    .stdin(Stdio::piped())
    .stdout(Stdio::piped())
    .stderr(Stdio::null())
    .env("DISABLE_AUTOUPDATER", "1");
    // the app may itself run inside an agent session
    for (k, _) in std::env::vars() {
        if (k.starts_with("CLAUDE") || k.starts_with("ANTHROPIC")) && k != "CLAUDE_CONFIG_DIR" {
            cmd.env_remove(k);
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    let mut child = cmd.spawn().map_err(|e| e.to_string())?;
    let mut stdin = child.stdin.take().unwrap();
    let stdout = child.stdout.take().unwrap();

    let (tx, rx) = mpsc::channel::<Value>();
    std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            if let Ok(v) = serde_json::from_str::<Value>(&line) {
                if tx.send(v).is_err() {
                    break;
                }
            }
        }
    });

    let mut ask = |id: &str, req: Value| -> Result<Value, String> {
        let msg = json!({"type": "control_request", "request_id": id, "request": req});
        writeln!(stdin, "{msg}").map_err(|e| e.to_string())?;
        stdin.flush().map_err(|e| e.to_string())?;
        loop {
            let v = rx.recv_timeout(Duration::from_secs(25)).map_err(|_| "Claude Code does not answer".to_string())?;
            if v["type"] == "control_response" && v["response"]["request_id"] == id {
                let r = &v["response"];
                if r["subtype"] != "success" {
                    return Err(r["error"].as_str().unwrap_or("Error").to_string());
                }
                return Ok(r["response"].clone());
            }
        }
    };
    let result = ask("initialize", json!({"subtype": "initialize"}))
        .and_then(|_| ask("usage", json!({"subtype": "get_usage", "skip_behaviors": true})));
    let _ = child.kill();
    let _ = child.wait();
    let r = result?;

    if r["rate_limits_available"] != true {
        return Err("Not signed in to Claude Code".into());
    }
    let rl = &r["rate_limits"];
    let mut windows = vec![];
    for (k, label, minutes) in [("five_hour", "Session", 300.0), ("seven_day", "Week", 10080.0)] {
        let w = &rl[k];
        let used = w["utilization_precise"].as_f64().or_else(|| w["utilization"].as_f64());
        if let Some(used) = used {
            windows.push(LimitWindow { label, group: None, used, resets_at: ms(&w["resets_at"]), minutes });
        }
    }
    let plan = match r["subscription_type"].as_str().unwrap_or("") {
        "" => String::new(),
        s => {
            let mut c = s.chars();
            c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default()
        }
    };
    Ok(PlanLimits { windows, plan, observed: chrono::Utc::now().timestamp_millis(), error: None, cached: false })
}

fn parse_agy_usage(text: &str) -> Result<Vec<LimitWindow>, String> {
    let v: Value = serde_json::from_str(text).map_err(|_| "Unexpected answer from Antigravity".to_string())?;
    if v["status"].as_str() != Some("SUCCESS") {
        let msg = v["error"]
            .as_str()
            .or_else(|| v["response"].as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("Antigravity error");
        return Err(msg.to_string());
    }
    let groups = v["command"]["data"]["groups"].as_array().ok_or("No plan limits reported")?;
    let mut windows = vec![];
    for g in groups {
        let name = g["name"].as_str().unwrap_or("");
        let buckets = g["buckets"].as_array().map(Vec::as_slice).unwrap_or(&[]);
        let is_gemini = name.to_ascii_lowercase().contains("gemini")
            || buckets.iter().any(|b| b["id"].as_str().is_some_and(|id| id.starts_with("gemini-")));
        let group = if is_gemini { "Gemini" } else { "Claude" };

        let mut parsed = vec![];
        for b in buckets {
            let (label, minutes) = match b["window"].as_str().unwrap_or("") {
                "5h" => ("Session", 300.0),
                "weekly" => ("Week", 10080.0),
                _ => continue,
            };
            let Some(rem) = b["remaining_fraction"].as_f64() else { continue };
            let used = ((1.0 - rem) * 100.0).clamp(0.0, 100.0);
            parsed.push(LimitWindow { label, group: Some(group), used, resets_at: ms(&b["reset_time"]), minutes });
        }
        // show 5h before weekly, matching Claude Code and Codex CLI
        parsed.sort_by_key(|w| if w.label == "Session" { 0 } else { 1 });

        // third-party (Claude) quota stays hidden until it has been used at all
        if !is_gemini && !parsed.iter().any(|w| w.used > 0.0 || w.resets_at.is_some()) {
            continue;
        }
        windows.extend(parsed);
    }
    if windows.is_empty() {
        return Err("No plan limits reported".into());
    }
    Ok(windows)
}

pub fn fetch_agy() -> Result<PlanLimits, String> {
    let exe = find_agy().ok_or("Antigravity CLI not found")?;
    // `agy usage` starts every MCP server in ~/.gemini/config/mcp_config.json and has no
    // flag or setting against it. An empty home avoids that; the login is in the
    // Windows credential store, so it still works.
    let home = PathBuf::from(std::env::var("LOCALAPPDATA").unwrap_or_default()).join("agent-pill").join("agy-home");
    std::fs::create_dir_all(&home).map_err(|e| format!("Cannot create {}: {e}", home.display()))?;
    let mut cmd = Command::new(exe);
    cmd.args(["usage", "--json"])
        .env("USERPROFILE", &home)
        .env("HOME", &home)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    // the app may itself run inside an agent session
    for (k, _) in std::env::vars() {
        if k.starts_with("ANTIGRAVITY_") {
            cmd.env_remove(k);
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    let mut child = cmd.spawn().map_err(|e| e.to_string())?;
    let mut stdout = child.stdout.take().unwrap();

    let (tx, rx) = mpsc::channel::<String>();
    std::thread::spawn(move || {
        let mut s = String::new();
        let _ = stdout.read_to_string(&mut s);
        let _ = tx.send(s);
    });

    let out = match rx.recv_timeout(Duration::from_secs(25)) {
        Ok(s) => {
            let _ = child.wait();
            s
        }
        Err(_) => {
            let _ = child.kill();
            let _ = child.wait();
            return Err("Antigravity does not answer".into());
        }
    };
    let windows = parse_agy_usage(&out)?;
    Ok(PlanLimits { windows, plan: String::new(), observed: chrono::Utc::now().timestamp_millis(), error: None, cached: false })
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r#"{
        "status": "SUCCESS",
        "command": {
            "name": "usage",
            "data": {
                "groups": [
                    {
                        "name": "Gemini Models",
                        "buckets": [
                            {"id": "gemini-weekly", "window": "weekly", "remaining_fraction": 0.99, "reset_time": "2026-12-28T09:11:04Z"},
                            {"id": "gemini-5h", "window": "5h", "remaining_fraction": 0.95, "reset_time": "2026-12-21T19:11:04Z"}
                        ]
                    },
                    {
                        "name": "Claude and GPT models",
                        "buckets": [
                            {"id": "3p-weekly", "window": "weekly", "remaining_fraction": 1},
                            {"id": "3p-5h", "window": "5h", "remaining_fraction": 1}
                        ]
                    }
                ]
            }
        }
    }"#;

    #[test]
    fn hides_unused_claude_group_and_orders_5h_first() {
        let ws = parse_agy_usage(SAMPLE).unwrap();
        assert_eq!(ws.len(), 2);
        assert_eq!((ws[0].group, ws[0].label), (Some("Gemini"), "Session"));
        assert!((ws[0].used - 5.0).abs() < 1e-6);
        assert_eq!((ws[1].group, ws[1].label), (Some("Gemini"), "Week"));
        assert!((ws[1].used - 1.0).abs() < 1e-6);
    }

    #[test]
    fn shows_claude_group_once_used() {
        let used = SAMPLE.replace(
            r#""id": "3p-5h", "window": "5h", "remaining_fraction": 1"#,
            r#""id": "3p-5h", "window": "5h", "remaining_fraction": 0.8, "reset_time": "2026-12-21T19:11:04Z""#,
        );
        let ws = parse_agy_usage(&used).unwrap();
        assert_eq!(ws.len(), 4);
        assert_eq!((ws[2].group, ws[2].label), (Some("Claude"), "Session"));
        assert!((ws[2].used - 20.0).abs() < 1e-6);
        assert_eq!((ws[3].group, ws[3].label), (Some("Claude"), "Week"));
        assert!((ws[3].used - 0.0).abs() < 1e-6);
    }

    #[test]
    fn cache_roundtrips_and_marks_entries_cached() {
        let mut limits: [PlanLimits; N] = std::array::from_fn(|_| PlanLimits::default());
        limits[CLAUDE as usize] = PlanLimits {
            windows: vec![LimitWindow { label: "Session", group: None, used: 42.5, resets_at: Some(1_800_000_000_000), minutes: 300.0 }],
            plan: "Max".into(),
            observed: 1_799_990_000_000,
            error: Some("transient".into()),
            cached: false,
        };
        let json = to_cache_json(&limits).unwrap();
        let loaded = from_cache_json(&json);
        assert!(loaded[CLAUDE as usize].cached);
        assert!(loaded[CLAUDE as usize].error.is_none());
        assert_eq!(loaded[CLAUDE as usize].plan, "Max");
        assert_eq!(loaded[CLAUDE as usize].windows.len(), 1);
        assert!((loaded[CLAUDE as usize].windows[0].used - 42.5).abs() < 1e-6);
    }
}
