//! Claude plan limits, read the way /usage does: Claude Code's control protocol
//! (`get_usage`). No model request is made; Claude Code handles the sign-in.

use crate::usage::LimitWindow;
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

#[derive(Clone, Debug, Default)]
pub struct ClaudeLimits {
    pub windows: Vec<LimitWindow>,
    pub plan: String,
    pub observed: i64,
    pub error: Option<String>,
}

fn find_claude() -> Option<PathBuf> {
    let home = PathBuf::from(std::env::var("USERPROFILE").unwrap_or_default());
    let mut dirs: Vec<PathBuf> = vec![home.join(".local").join("bin")];
    if let Some(path) = std::env::var_os("PATH") {
        dirs.extend(std::env::split_paths(&path));
    }
    dirs.into_iter()
        .map(|d| d.join("claude.exe"))
        .find(|p| p.is_file())
}

fn ms(s: &Value) -> Option<i64> {
    s.as_str()
        .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
        .map(|d| d.timestamp_millis())
}

pub fn fetch() -> Result<ClaudeLimits, String> {
    let exe = find_claude().ok_or("Claude Code nicht gefunden")?;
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
            let v = rx.recv_timeout(Duration::from_secs(25)).map_err(|_| "Claude Code antwortet nicht".to_string())?;
            if v["type"] == "control_response" && v["response"]["request_id"] == id {
                let r = &v["response"];
                if r["subtype"] != "success" {
                    return Err(r["error"].as_str().unwrap_or("Fehler").to_string());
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
        return Err("Nicht bei Claude angemeldet".into());
    }
    let rl = &r["rate_limits"];
    let mut windows = vec![];
    for (k, label, minutes) in [("five_hour", "Session", 300.0), ("seven_day", "Week", 10080.0)] {
        let w = &rl[k];
        let used = w["utilization_precise"].as_f64().or_else(|| w["utilization"].as_f64());
        if let Some(used) = used {
            windows.push(LimitWindow { label, used, resets_at: ms(&w["resets_at"]), minutes });
        }
    }
    let plan = match r["subscription_type"].as_str().unwrap_or("") {
        "" => String::new(),
        s => {
            let mut c = s.chars();
            c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default()
        }
    };
    Ok(ClaudeLimits { windows, plan, observed: chrono::Utc::now().timestamp_millis(), error: None })
}
