//! Reads the usage logs that Claude Code, Codex and OpenCode write locally.
//! Files are read incrementally; only appended lines are parsed on each poll.

use chrono::{DateTime, Utc};
use serde_json::Value;
use std::collections::HashMap;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

pub const CLAUDE: u8 = 0;
pub const CODEX: u8 = 1;
pub const OPENCODE: u8 = 2;
pub const PROVIDER_IDS: [&str; 3] = ["claude", "codex", "opencode"];

/// Days in the activity grid: 13 weeks.
pub const HISTORY_DAYS: i64 = 91;
/// A running turn whose log stays silent this long is not shown as working.
pub const IDLE_TURN_MS: i64 = 10 * 60 * 1000;

#[derive(Clone, Copy, Default, Debug)]
pub struct Tokens {
    pub input: u64,
    pub output: u64,
    pub cache_read: u64,
    pub cache_write: u64,      // short-lived (5 min)
    pub cache_write_long: u64, // 1 h
}

impl Tokens {
    pub fn total(&self) -> u64 {
        self.input + self.output + self.cache_read + self.cache_write + self.cache_write_long
    }
}

#[derive(Clone, Debug)]
pub struct Entry {
    pub ts: i64, // ms
    pub provider: u8,
    pub model: String,
    pub project: String,
    pub tok: Tokens,
    /// Session the entry belongs to (same as Turn::key).
    pub session: String,
    /// Cost written by the tool itself (OpenCode); otherwise priced from the list.
    pub known_cost: Option<f64>,
}

#[derive(Clone, Debug, Default)]
pub struct Turn {
    pub provider: u8,
    pub key: String,
    pub project: String,
    pub model: String,
    pub working: bool,
    pub turn_start: i64,
    pub turn_end: i64,
    pub last_write: i64,
    /// index into entries where the current turn starts
    pub first_entry: usize,
}

#[derive(Clone, Debug, Default)]
pub struct LimitWindow {
    pub label: &'static str,
    pub used: f64,
    pub resets_at: Option<i64>, // ms
    pub minutes: f64,
}

#[derive(Clone, Debug, Default)]
pub struct CodexLimits {
    pub windows: Vec<LimitWindow>,
    pub plan: String,
    pub observed: i64,
}

struct Tail {
    offset: u64,
}

pub struct Scanner {
    home: PathBuf,
    tails: HashMap<PathBuf, Tail>,
    pub entries: Vec<Entry>,
    /// Claude writes one response several times while streaming; keep the last copy.
    claude_ids: HashMap<String, usize>,
    pub turns: HashMap<String, Turn>,
    /// Claude session -> folder it was started in
    claude_projects: HashMap<String, String>,
    codex_state: HashMap<PathBuf, CodexFile>,
    pub codex_limits: CodexLimits,
    opencode_mtime: Option<std::time::SystemTime>,
    opencode_entries: Vec<Entry>,
    opencode_turns: Vec<Turn>,
    pub found: [bool; 3],
}

#[derive(Default)]
struct CodexFile {
    project: String,
    model: String,
    last_total: u64,
}

fn iso_ms(s: Option<&str>) -> i64 {
    s.and_then(|s| DateTime::parse_from_rfc3339(s).ok())
        .map(|d| d.timestamp_millis())
        .unwrap_or(0)
}

fn now_ms() -> i64 {
    Utc::now().timestamp_millis()
}

fn basename(p: &str) -> String {
    let t = p.trim_end_matches(['\\', '/']);
    t.rsplit(['\\', '/']).next().unwrap_or(t).to_string()
}

fn u(v: &Value) -> u64 {
    v.as_u64().unwrap_or(0)
}

fn mtime_ms(p: &Path) -> i64 {
    std::fs::metadata(p)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// New complete lines of a file since the last read.
fn read_new(tails: &mut HashMap<PathBuf, Tail>, path: &Path) -> Vec<Value> {
    let tail = tails.entry(path.to_path_buf()).or_insert(Tail { offset: 0 });
    let Ok(mut f) = File::open(path) else { return vec![] };
    let len = f.metadata().map(|m| m.len()).unwrap_or(0);
    if len < tail.offset {
        tail.offset = 0;
    }
    if len == tail.offset {
        return vec![];
    }
    if f.seek(SeekFrom::Start(tail.offset)).is_err() {
        return vec![];
    }
    let mut buf = Vec::new();
    if f.read_to_end(&mut buf).is_err() {
        return vec![];
    }
    let Some(end) = buf.iter().rposition(|&b| b == b'\n') else { return vec![] };
    tail.offset += end as u64 + 1;
    buf[..=end]
        .split(|&b| b == b'\n')
        .filter(|l| !l.is_empty())
        .filter_map(|l| serde_json::from_slice(l).ok())
        .collect()
}

impl Scanner {
    pub fn new() -> Scanner {
        let home = PathBuf::from(std::env::var("USERPROFILE").unwrap_or_else(|_| ".".into()));
        Scanner {
            home,
            tails: HashMap::new(),
            entries: Vec::new(),
            claude_ids: HashMap::new(),
            turns: HashMap::new(),
            claude_projects: HashMap::new(),
            codex_state: HashMap::new(),
            codex_limits: CodexLimits::default(),
            opencode_mtime: None,
            opencode_entries: Vec::new(),
            opencode_turns: Vec::new(),
            found: [false; 3],
        }
    }

    pub fn poll(&mut self) {
        // read every log there is: the history file keeps what agents delete later
        let since = 0;
        self.poll_claude(since);
        self.poll_codex(since);
        if let Err(e) = self.poll_opencode(since) {
            eprintln!("opencode: {e}");
        }
    }

    /// All entries: incremental ones plus the OpenCode set rebuilt from its database.
    pub fn all_entries(&self) -> impl Iterator<Item = &Entry> {
        self.entries.iter().chain(self.opencode_entries.iter())
    }

    pub fn all_turns(&self) -> impl Iterator<Item = &Turn> {
        self.turns.values().chain(self.opencode_turns.iter())
    }

    // ---------------- Claude Code ----------------
    fn poll_claude(&mut self, since: i64) {
        let root = self.home.join(".claude").join("projects");
        self.found[CLAUDE as usize] = root.exists();
        let pattern = format!("{}/**/*.jsonl", root.display());
        let Ok(paths) = glob::glob(&pattern) else { return };
        for path in paths.flatten() {
            let mt = mtime_ms(&path);
            if mt < since && !self.tails.contains_key(&path) {
                continue;
            }
            // top level: projects/<project>/<session>.jsonl ; deeper = subagents
            let top = path.parent().and_then(|p| p.parent()) == Some(root.as_path());
            let session_file = if top {
                path.clone()
            } else {
                // projects/<project>/<session>/subagents/x.jsonl -> projects/<project>/<session>.jsonl
                let mut p = path.clone();
                while p.parent().map_or(false, |q| q.parent() != Some(root.as_path())) {
                    p = p.parent().unwrap().to_path_buf();
                }
                p.parent().map(|q| q.join(format!("{}.jsonl", p.file_name().unwrap_or_default().to_string_lossy()))).unwrap_or(p)
            };
            let key = format!("claude:{}", session_file.display());
            for rec in read_new(&mut self.tails, &path) {
                self.claude_record(&rec, top, &key);
            }
        }
    }

    fn claude_record(&mut self, rec: &Value, top: bool, key: &str) {
        let ts = iso_ms(rec["timestamp"].as_str());
        let cwd = rec["cwd"].as_str().map(basename).unwrap_or_default();
        let project = match self.claude_projects.get(key) {
            Some(p) => p.clone(),
            None if !cwd.is_empty() => {
                self.claude_projects.insert(key.to_string(), cwd.clone());
                cwd
            }
            None => String::new(),
        };
        let kind = rec["type"].as_str().unwrap_or("");
        let sidechain = rec["isSidechain"].as_bool().unwrap_or(false);

        if kind == "assistant" {
            let msg = &rec["message"];
            let model = msg["model"].as_str().unwrap_or("").to_string();
            if let (Some(id), Some(usage)) = (msg["id"].as_str(), msg.get("usage")) {
                if !model.starts_with('<') {
                    let long = u(&usage["cache_creation"]["ephemeral_1h_input_tokens"]);
                    let cw = u(&usage["cache_creation_input_tokens"]);
                    let tok = Tokens {
                        input: u(&usage["input_tokens"]),
                        output: u(&usage["output_tokens"]),
                        cache_read: u(&usage["cache_read_input_tokens"]),
                        cache_write: cw.saturating_sub(long),
                        cache_write_long: long,
                    };
                    let e = Entry { ts, provider: CLAUDE, model: model.clone(), project: project.clone(), tok, session: key.to_string(), known_cost: None };
                    match self.claude_ids.get(id) {
                        Some(&i) => {
                            if tok.total() >= self.entries[i].tok.total() {
                                self.entries[i].tok = tok;
                            }
                        }
                        None => {
                            self.claude_ids.insert(id.to_string(), self.entries.len());
                            self.entries.push(e);
                        }
                    }
                }
            }
            if top && !sidechain {
                if let Some(t) = self.turns.get_mut(key) {
                    t.last_write = t.last_write.max(ts);
                    if !model.is_empty() && !model.starts_with('<') {
                        t.model = model;
                    }
                    // headless runs (claude -p) end without a turn_duration record
                    if msg["stop_reason"].as_str() == Some("end_turn") && t.working {
                        t.working = false;
                        t.turn_end = ts;
                    }
                }
            }
            return;
        }
        if !top || sidechain {
            return;
        }
        let entries_len = self.entries.len();
        let t = self.turns.entry(key.to_string()).or_insert_with(|| Turn {
            provider: CLAUDE,
            key: key.to_string(),
            ..Default::default()
        });
        if !project.is_empty() {
            t.project = project;
        }
        if matches!(kind, "user" | "attachment" | "progress") {
            t.last_write = t.last_write.max(ts);
        }
        match kind {
            "user" if !rec["isMeta"].as_bool().unwrap_or(false) => {
                let content = &rec["message"]["content"];
                let text = match content {
                    Value::String(s) => Some(s.clone()),
                    Value::Array(a) => {
                        let parts: Vec<&str> = a
                            .iter()
                            .filter(|c| c["type"] == "text")
                            .filter_map(|c| c["text"].as_str())
                            .collect();
                        if parts.is_empty() { None } else { Some(parts.join(" ")) }
                    }
                    _ => None,
                };
                let Some(text) = text else { return };
                if text.starts_with("[Request interrupted") {
                    t.working = false;
                    t.turn_end = ts;
                } else if !text.trim_start().starts_with('<') {
                    t.working = true;
                    t.turn_start = ts;
                    t.turn_end = 0;
                    t.first_entry = entries_len;
                }
            }
            "system" if rec["subtype"] == "turn_duration" => {
                if t.working {
                    t.working = false;
                    t.turn_end = ts;
                }
            }
            _ => {}
        }
    }

    // ---------------- Codex ----------------
    fn poll_codex(&mut self, since: i64) {
        let root = self.home.join(".codex").join("sessions");
        self.found[CODEX as usize] = self.home.join(".codex").exists();
        let pattern = format!("{}/**/*.jsonl", root.display());
        let Ok(paths) = glob::glob(&pattern) else { return };
        for path in paths.flatten() {
            let mt = mtime_ms(&path);
            if mt < since && !self.tails.contains_key(&path) {
                continue;
            }
            let key = format!("codex:{}", path.display());
            for rec in read_new(&mut self.tails, &path) {
                self.codex_record(&rec, &path, &key);
            }
        }
    }

    fn codex_record(&mut self, rec: &Value, path: &Path, key: &str) {
        let ts = iso_ms(rec["timestamp"].as_str());
        let p = &rec["payload"];
        let st = self.codex_state.entry(path.to_path_buf()).or_default();
        match rec["type"].as_str().unwrap_or("") {
            "session_meta" => {
                st.project = p["cwd"].as_str().map(basename).unwrap_or_default();
            }
            "turn_context" => {
                if let Some(m) = p["model"].as_str() {
                    st.model = m.to_string();
                }
            }
            "event_msg" => {
                if let Some(t) = self.turns.get_mut(key) {
                    t.last_write = t.last_write.max(ts);
                }
                let st = self.codex_state.entry(path.to_path_buf()).or_default();
                let entries_len = self.entries.len();
                let (project, model) = (st.project.clone(), st.model.clone());
                match p["type"].as_str().unwrap_or("") {
                    "task_started" => {
                        let t = self.turns.entry(key.to_string()).or_insert_with(|| Turn {
                            provider: CODEX,
                            key: key.to_string(),
                            ..Default::default()
                        });
                        t.project = project;
                        t.model = model;
                        t.working = true;
                        t.turn_start = ts;
                        t.turn_end = 0;
                        t.last_write = ts;
                        t.first_entry = entries_len;
                    }
                    "task_complete" | "turn_aborted" => {
                        if let Some(t) = self.turns.get_mut(key) {
                            t.working = false;
                            t.turn_end = ts;
                        }
                    }
                    "token_count" => {
                        let info = &p["info"];
                        let total = u(&info["total_token_usage"]["total_tokens"]);
                        let last = &info["last_token_usage"];
                        if total > st.last_total && last.is_object() {
                            st.last_total = total;
                            let cached = u(&last["cached_input_tokens"]);
                            let tok = Tokens {
                                input: u(&last["input_tokens"]).saturating_sub(cached),
                                output: u(&last["output_tokens"]),
                                cache_read: cached,
                                cache_write: u(&last["cache_write_input_tokens"]),
                                cache_write_long: 0,
                            };
                            if tok.total() > 0 {
                                self.entries.push(Entry { ts, provider: CODEX, model, project, tok, session: key.to_string(), known_cost: None });
                            }
                        }
                        let rl = &p["rate_limits"];
                        if rl.is_object() && ts >= self.codex_limits.observed {
                            let mut windows = vec![];
                            for (k, label) in [("primary", "Session"), ("secondary", "Week")] {
                                let w = &rl[k];
                                if let Some(used) = w["used_percent"].as_f64() {
                                    let resets = w["resets_at"]
                                        .as_i64()
                                        .map(|s| s * 1000)
                                        .or_else(|| w["resets_in_seconds"].as_i64().map(|s| ts + s * 1000));
                                    let minutes = w["window_minutes"].as_f64().unwrap_or(if k == "primary" { 300.0 } else { 10080.0 });
                                    windows.push(LimitWindow { label, used, resets_at: resets, minutes });
                                }
                            }
                            if !windows.is_empty() {
                                self.codex_limits.windows = windows;
                                self.codex_limits.observed = ts;
                            }
                            if let Some(plan) = rl["plan_type"].as_str() {
                                self.codex_limits.plan = plan.to_string();
                            }
                        }
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }

    // ---------------- OpenCode ----------------
    fn poll_opencode(&mut self, since: i64) -> rusqlite::Result<()> {
        let db = self.home.join(".local/share/opencode/opencode.db");
        self.found[OPENCODE as usize] = db.exists();
        if !db.exists() {
            return Ok(());
        }
        // the WAL file changes on every write
        let wal = self.home.join(".local/share/opencode/opencode.db-wal");
        let mt = std::fs::metadata(&wal).or_else(|_| std::fs::metadata(&db)).and_then(|m| m.modified()).ok();
        let stale_turns = self.opencode_turns.iter().any(|t| t.working);
        if mt.is_some() && mt == self.opencode_mtime && !stale_turns {
            return Ok(());
        }
        self.opencode_mtime = mt;
        let con = rusqlite::Connection::open_with_flags(&db, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        con.busy_timeout(std::time::Duration::from_secs(1))?;

        let mut entries = vec![];
        let mut stmt = con.prepare("select session_id, data from message where time_created >= ?1")?;
        let rows = stmt.query_map([since], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
        for (sid, data) in rows.flatten() {
            let Ok(m) = serde_json::from_str::<Value>(&data) else { continue };
            if m["role"] != "assistant" {
                continue;
            }
            let t = &m["tokens"];
            let tok = Tokens {
                input: u(&t["input"]),
                output: u(&t["output"]) + u(&t["reasoning"]),
                cache_read: u(&t["cache"]["read"]),
                cache_write: u(&t["cache"]["write"]),
                cache_write_long: 0,
            };
            if tok.total() == 0 {
                continue;
            }
            let cost = m["cost"].as_f64().filter(|c| *c > 0.0);
            entries.push(Entry {
                session: format!("opencode:{sid}"),
                ts: m["time"]["created"].as_i64().unwrap_or(0),
                provider: OPENCODE,
                model: m["modelID"].as_str().unwrap_or("").to_string(),
                project: m["path"]["cwd"].as_str().map(basename).unwrap_or_default(),
                tok,
                // free models report 0: keep 0 instead of a list price
                known_cost: Some(cost.unwrap_or(0.0)),
            });
        }
        entries.sort_by_key(|e| e.ts);

        let mut turns = vec![];
        let recent = now_ms() - IDLE_TURN_MS;
        let mut st = con.prepare("select id, directory from session where parent_id is null and time_updated >= ?1")?;
        let sessions: Vec<(String, String)> =
            st.query_map([recent], |r| Ok((r.get(0)?, r.get(1)?)))?.flatten().collect();
        for (sid, dir) in sessions {
            let mut q = con.prepare("select time_created, data from message where session_id = ?1 order by time_created desc limit 40")?;
            let msgs: Vec<(i64, String)> = q.query_map([&sid], |r| Ok((r.get(0)?, r.get(1)?)))?.flatten().collect();
            let Some((user_ts, _)) = msgs.iter().find(|(_, d)| d.contains("\"role\":\"user\"")) else { continue };
            let Some((newest_ts, newest)) = msgs.first() else { continue };
            let n: Value = serde_json::from_str(newest).unwrap_or(Value::Null);
            let working = n["role"] == "user"
                || (n["error"].is_null() && (n["time"]["completed"].is_null() || n["finish"] == "tool-calls"));
            let first_entry = entries.iter().position(|e| e.ts >= *user_ts).unwrap_or(entries.len());
            turns.push(Turn {
                provider: OPENCODE,
                key: format!("opencode:{sid}"),
                project: basename(&dir),
                model: n["modelID"].as_str().unwrap_or("").to_string(),
                working,
                turn_start: *user_ts,
                turn_end: if working { 0 } else { n["time"]["completed"].as_i64().unwrap_or(*newest_ts) },
                last_write: n["time"]["completed"].as_i64().unwrap_or(*newest_ts).max(*newest_ts),
                first_entry,
            });
        }
        self.opencode_entries = entries;
        self.opencode_turns = turns;
        Ok(())
    }

    /// Entries that belong to a turn (for the "Now" card).
    pub fn turn_entries<'a>(&'a self, t: &'a Turn) -> Box<dyn Iterator<Item = &'a Entry> + 'a> {
        let list = if t.provider == OPENCODE { &self.opencode_entries } else { &self.entries };
        Box::new(list.iter().filter(move |e| e.session == t.key && e.ts >= t.turn_start))
    }
}
