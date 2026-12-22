//! Reads the usage logs that Claude Code, Codex and OpenCode write locally.
//!
//! Files are read incrementally: only appended lines are parsed on each poll.
//! Each response is priced when it is read and added to daily totals, so no
//! single log entry is kept in memory.

use crate::history::{Day, Days};
use crate::prices::Prices;
use chrono::{DateTime, Local, TimeZone, Timelike};
use serde_json::Value;
use std::collections::{HashMap, HashSet, VecDeque};
use std::hash::{Hash, Hasher};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

pub const CLAUDE: u8 = 0;
pub const CODEX: u8 = 1;
pub const OPENCODE: u8 = 2;
pub const ANTIGRAVITY: u8 = 3;
/// Number of providers.
pub const N: usize = 4;
pub const PROVIDER_IDS: [&str; N] = ["claude", "codex", "opencode", "antigravity"];

/// Days in the activity grid: 13 weeks.
pub const HISTORY_DAYS: i64 = 91;
/// A running turn whose log stays silent this long is not shown as working.
pub const IDLE_TURN_MS: i64 = 10 * 60 * 1000;
/// Agents count as done when no log grew for this long. Short enough to matter,
/// long enough for the pauses between a background task and the agent's next turn.
pub const QUIET_MS: i64 = 10 * 60 * 1000;
/// A running tool, such as a build, writes nothing until it is done. After this
/// long it more likely hangs or waits for a permission.
const TOOL_MS: i64 = 60 * 60 * 1000;
/// Claude repeats a streamed response a few lines later, with growing usage;
/// the last few responses are kept to replace them with the larger copy.
const RECENT_IDS: usize = 512;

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
    /// Tokens the model wrote: output and cache writes.
    pub fn written(&self) -> u64 {
        self.output + self.cache_write + self.cache_write_long
    }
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
    /// tokens written and API value of the current turn
    pub written: u64,
    pub cost: f64,
}

#[derive(Clone, Debug, Default)]
pub struct LimitWindow {
    pub label: &'static str,
    pub group: Option<&'static str>,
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

/// What one response added, so a later copy of it can replace it.
struct Contrib {
    id: String,
    day: String,
    hour: usize,
    key: (String, String, String),
    tok: Tokens,
    cost: f64,
    session: String,
    ts: i64,
}

#[derive(Default)]
struct CodexFile {
    project: String,
    model: String,
    last_total: u64,
}

/// Daily totals plus cost per hour (for today's trend).
#[derive(Default)]
pub struct Totals {
    pub days: Days,
    pub hours: HashMap<String, [[f64; N]; 24]>,
}

impl Totals {
    fn add(&mut self, provider: u8, day: &str, hour: usize, key: &(String, String, String), tok: &Tokens, cost: f64, sign: i8) {
        let a = self.days.entry(day.to_string()).or_default().entry(key.clone()).or_default();
        let apply = |v: &mut u64, d: u64| *v = if sign > 0 { *v + d } else { v.saturating_sub(d) };
        apply(&mut a.input, tok.input);
        apply(&mut a.output, tok.output);
        apply(&mut a.cache_read, tok.cache_read);
        apply(&mut a.cache_write, tok.cache_write + tok.cache_write_long);
        a.cost += cost * sign as f64;
        self.hours.entry(day.to_string()).or_insert([[0.0; N]; 24])[hour][provider as usize] += cost * sign as f64;
    }
}

pub struct Scanner {
    home: PathBuf,
    prices: Prices,
    /// newest conversation record of any Claude session or subagent
    last_activity: i64,
    /// tools without a result yet, by id
    open_tools: HashMap<String, i64>,
    tails: HashMap<PathBuf, u64>,
    totals: Totals,
    recent: VecDeque<Contrib>,
    /// hashes of all response ids seen; resumed sessions copy old responses into new files
    seen: HashSet<u64>,
    pub turns: HashMap<String, Turn>,
    /// Claude session -> folder it was started in
    claude_projects: HashMap<String, String>,
    codex_files: HashMap<PathBuf, CodexFile>,
    pub codex_limits: CodexLimits,
    opencode_stamp: Option<std::time::SystemTime>,
    opencode: Totals,
    opencode_turns: Vec<Turn>,
    /// agy conversation file -> change stamp and contents
    agy_convs: HashMap<PathBuf, (Option<std::time::SystemTime>, crate::agy::Conv)>,
    agy: Totals,
    agy_turns: Vec<Turn>,
    pub found: [bool; N],
}

fn iso_ms(s: Option<&str>) -> i64 {
    s.and_then(|s| DateTime::parse_from_rfc3339(s).ok()).map(|d| d.timestamp_millis()).unwrap_or(0)
}

fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

fn basename(p: &str) -> String {
    let t = p.trim_end_matches(['\\', '/']);
    t.rsplit(['\\', '/']).next().unwrap_or(t).to_string()
}

fn u(v: &Value) -> u64 {
    v.as_u64().unwrap_or(0)
}

fn capitalize(s: &str) -> String {
    let mut c = s.chars();
    c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default()
}

/// claude-opus-5-5-20260101 -> Opus 5.5, gpt-6.1-sol -> GPT-6.1 Sol
pub fn pretty_model(m: &str) -> String {
    let m = m.rsplit('/').next().unwrap_or(m);
    if let Some(rest) = m.strip_prefix("claude-") {
        let parts: Vec<&str> = rest.split('-').filter(|p| p.len() < 8).collect();
        if let Some((name, ver)) = parts.split_first() {
            return format!("{} {}", capitalize(name), ver.join(".")).trim().to_string();
        }
    }
    if let Some(rest) = m.strip_prefix("gpt-") {
        let mut it = rest.splitn(2, '-');
        let ver = it.next().unwrap_or("");
        let tail = it.next().map(|t| t.split('-').map(capitalize).collect::<Vec<_>>().join(" ")).unwrap_or_default();
        return format!("GPT-{ver} {tail}").trim().to_string();
    }
    if let Some(rest) = m.strip_prefix("gemini-") {
        return format!("Gemini {}", rest.split('-').map(capitalize).collect::<Vec<_>>().join(" "));
    }
    if m.is_empty() { "Unknown".into() } else { m.to_string() }
}

fn day_hour(ts: i64) -> Option<(String, usize)> {
    let l = Local.timestamp_millis_opt(ts).single()?;
    Some((l.date_naive().to_string(), l.hour() as usize))
}

fn price(prices: &mut Prices, model: &str, t: &Tokens) -> f64 {
    match prices.find(model) {
        Some(p) => {
            let p = p.rates(t.input + t.cache_read + t.cache_write + t.cache_write_long);
            (t.input as f64 * p.input
                + t.output as f64 * p.output
                + t.cache_read as f64 * p.cache_read
                + t.cache_write as f64 * p.cache_write
                + t.cache_write_long as f64 * p.cache_write_long)
                / 1e6
        }
        None => 0.0,
    }
}

/// Calls `f` for each new complete line of a file since the last read.
/// Reads in blocks, so a large log never sits in memory as a whole.
/// All `.jsonl` files below `root` with their sizes, sorted by path. On Windows
/// the directory listing already carries the size, so this costs no extra calls per file.
fn jsonl_files(root: &Path) -> Vec<(PathBuf, u64)> {
    let mut out = vec![];
    let mut dirs = vec![root.to_path_buf()];
    while let Some(dir) = dirs.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else { continue };
        for e in entries.flatten() {
            let Ok(m) = e.metadata() else { continue };
            let path = e.path();
            if m.is_dir() {
                dirs.push(path);
            } else if path.extension().is_some_and(|x| x == "jsonl") {
                out.push((path, m.len()));
            }
        }
    }
    out.sort();
    out
}

fn read_new(tails: &mut HashMap<PathBuf, u64>, path: &Path, len: u64, mut f: impl FnMut(Value)) -> bool {
    let offset = tails.entry(path.to_path_buf()).or_insert(0);
    if len < *offset {
        *offset = 0;
    }
    if len == *offset {
        return false;
    }
    let Ok(mut file) = File::open(path) else { return false };
    if file.seek(SeekFrom::Start(*offset)).is_err() {
        return false;
    }
    let mut read_any = false;
    let mut buf: Vec<u8> = Vec::new();
    let mut block = vec![0u8; 256 * 1024];
    loop {
        let n = match file.read(&mut block) {
            Ok(0) | Err(_) => break,
            Ok(n) => n,
        };
        read_any = true;
        buf.extend_from_slice(&block[..n]);
        let Some(end) = buf.iter().rposition(|&b| b == b'\n') else { continue };
        for line in buf[..end].split(|&b| b == b'\n').filter(|l| !l.is_empty()) {
            if let Ok(v) = serde_json::from_slice(line) {
                f(v);
            }
        }
        *offset += end as u64 + 1;
        buf.drain(..=end);
    }
    read_any
}

impl Scanner {
    pub fn new(prices: Prices) -> Scanner {
        Scanner {
            home: PathBuf::from(std::env::var("USERPROFILE").unwrap_or_else(|_| ".".into())),
            prices,
            tails: HashMap::new(),
            last_activity: 0,
            open_tools: HashMap::new(),
            totals: Totals::default(),
            recent: VecDeque::new(),
            seen: HashSet::new(),
            turns: HashMap::new(),
            claude_projects: HashMap::new(),
            codex_files: HashMap::new(),
            codex_limits: CodexLimits::default(),
            opencode_stamp: None,
            opencode: Totals::default(),
            opencode_turns: Vec::new(),
            agy_convs: HashMap::new(),
            agy: Totals::default(),
            agy_turns: Vec::new(),
            found: [false; N],
        }
    }

    pub fn prices(&self) -> &Prices {
        &self.prices
    }

    /// Polls all providers. Returns true if any log data or availability changed.
    pub fn poll(&mut self) -> bool {
        let mut changed = false;
        changed |= self.poll_claude();
        changed |= self.poll_codex();
        match self.poll_opencode() {
            Ok(c) => changed |= c,
            Err(e) => eprintln!("opencode: {e}"),
        }
        changed |= self.poll_agy();
        // forget finished sessions after a day
        let old = now_ms() - 86_400_000;
        self.turns.retain(|_, t| t.working || t.last_write > old);
        self.open_tools.retain(|_, ts| *ts > old);
        let keep = Local::now().date_naive().pred_opt().map(|d| d.to_string()).unwrap_or_default();
        self.totals.hours.retain(|d, _| *d >= keep);
        changed
    }

    /// Agents count as busy until this time. Wider than the live turns: it also
    /// sees subagents, turns that a background task started, and long tools.
    pub fn busy_until(&self) -> i64 {
        let turns = self.all_turns().map(|t| t.last_write + if t.working { TOOL_MS } else { QUIET_MS });
        let tools = self.open_tools.values().map(|ts| ts + TOOL_MS);
        turns.chain(tools).fold(self.last_activity + QUIET_MS, i64::max)
    }

    /// Daily totals from all logs.
    pub fn days(&self) -> Days {
        let mut out = self.totals.days.clone();
        for (d, day) in self.opencode.days.iter().chain(&self.agy.days) {
            let t: &mut Day = out.entry(d.clone()).or_default();
            for (k, a) in day {
                t.entry(k.clone()).or_default().add(a);
            }
        }
        out
    }

    /// Today's cost per hour and provider.
    pub fn hours_today(&self) -> [[f64; N]; 24] {
        let today = Local::now().date_naive().to_string();
        let mut h = self.totals.hours.get(&today).copied().unwrap_or([[0.0; N]; 24]);
        for o in [&self.opencode, &self.agy].into_iter().filter_map(|t| t.hours.get(&today)) {
            for i in 0..24 {
                for p in 0..N {
                    h[i][p] += o[i][p];
                }
            }
        }
        h
    }

    pub fn all_turns(&self) -> impl Iterator<Item = &Turn> {
        self.turns.values().chain(self.opencode_turns.iter()).chain(self.agy_turns.iter())
    }

    /// Adds a response to the totals and to its session's running turn.
    fn add(&mut self, c: &Contrib, provider: u8, sign: i8) {
        self.totals.add(provider, &c.day, c.hour, &c.key, &c.tok, c.cost, sign);
        if let Some(t) = self.turns.get_mut(&c.session) {
            if t.turn_start > 0 && c.ts >= t.turn_start {
                let w = c.tok.written();
                t.written = if sign > 0 { t.written + w } else { t.written.saturating_sub(w) };
                t.cost += c.cost * sign as f64;
            }
        }
    }

    fn usage(&mut self, provider: u8, id: Option<&str>, ts: i64, model: &str, project: &str, session: &str, tok: Tokens) {
        let Some((day, hour)) = day_hour(ts) else { return };
        let cost = price(&mut self.prices, model, &tok);
        let c = Contrib {
            id: id.unwrap_or("").to_string(),
            day,
            hour,
            key: (PROVIDER_IDS[provider as usize].to_string(), pretty_model(model), project.to_string()),
            tok,
            cost,
            session: session.to_string(),
            ts,
        };
        if let Some(id) = id {
            if let Some(i) = self.recent.iter().position(|r| r.id == id) {
                // a later copy of the same response: keep the larger one
                if tok.total() <= self.recent[i].tok.total() {
                    return;
                }
                let old = self.recent.remove(i).unwrap();
                self.add(&old, provider, -1);
            } else {
                let mut h = std::collections::hash_map::DefaultHasher::new();
                id.hash(&mut h);
                if !self.seen.insert(h.finish()) {
                    return; // counted before, in another file
                }
            }
        }
        self.add(&c, provider, 1);
        if id.is_some() {
            self.recent.push_back(c);
            if self.recent.len() > RECENT_IDS {
                self.recent.pop_front();
            }
        }
    }

    // ---------------- Claude Code ----------------
    fn poll_claude(&mut self) -> bool {
        let root = self.home.join(".claude").join("projects");
        let found = root.exists();
        let mut changed = self.found[CLAUDE as usize] != found;
        self.found[CLAUDE as usize] = found;
        for (path, len) in jsonl_files(&root) {
            // top level: projects/<project>/<session>.jsonl ; deeper = subagents of that session
            let top = path.parent().and_then(|p| p.parent()) == Some(root.as_path());
            let session_file = if top {
                path.clone()
            } else {
                let mut p = path.clone();
                while p.parent().map_or(false, |q| q.parent() != Some(root.as_path())) {
                    p = p.parent().unwrap().to_path_buf();
                }
                p.parent()
                    .map(|q| q.join(format!("{}.jsonl", p.file_name().unwrap_or_default().to_string_lossy())))
                    .unwrap_or(p)
            };
            let key = format!("claude:{}", session_file.display());
            let mut tails = std::mem::take(&mut self.tails);
            changed |= read_new(&mut tails, &path, len, |rec| self.claude_record(&rec, top, &key));
            self.tails = tails;
        }
        changed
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
        if matches!(kind, "user" | "assistant") {
            self.last_activity = self.last_activity.max(ts);
            for part in rec["message"]["content"].as_array().into_iter().flatten() {
                if let Some(id) = part["id"].as_str().filter(|_| part["type"] == "tool_use") {
                    self.open_tools.insert(id.to_string(), ts);
                } else if let Some(id) = part["tool_use_id"].as_str() {
                    self.open_tools.remove(id);
                }
            }
        }

        if kind == "assistant" {
            let msg = &rec["message"];
            let model = msg["model"].as_str().unwrap_or("");
            if top && !sidechain {
                if let Some(t) = self.turns.get_mut(key) {
                    t.last_write = t.last_write.max(ts);
                    if !model.is_empty() && !model.starts_with('<') {
                        t.model = model.to_string();
                    }
                }
            }
            if let (Some(id), Some(usage)) = (msg["id"].as_str(), msg.get("usage")) {
                if !model.starts_with('<') {
                    let long = u(&usage["cache_creation"]["ephemeral_1h_input_tokens"]);
                    let tok = Tokens {
                        input: u(&usage["input_tokens"]),
                        output: u(&usage["output_tokens"]),
                        cache_read: u(&usage["cache_read_input_tokens"]),
                        cache_write: u(&usage["cache_creation_input_tokens"]).saturating_sub(long),
                        cache_write_long: long,
                    };
                    self.usage(CLAUDE, Some(id), ts, model, &project, key, tok);
                }
            }
            // headless runs (claude -p) end without a turn_duration record
            if top && !sidechain && msg["stop_reason"].as_str() == Some("end_turn") {
                if let Some(t) = self.turns.get_mut(key) {
                    if t.working {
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
        let t = self.turns.entry(key.to_string()).or_insert_with(|| Turn {
            provider: CLAUDE,
            key: key.to_string(),
            ..Default::default()
        });
        if !project.is_empty() {
            t.project = project;
        }
        // only conversation records count as activity; titles, modes and summaries do not
        if matches!(kind, "user" | "attachment" | "progress") {
            t.last_write = t.last_write.max(ts);
        }
        match kind {
            "user" if !rec["isMeta"].as_bool().unwrap_or(false) => {
                let text = match &rec["message"]["content"] {
                    Value::String(s) => Some(s.clone()),
                    Value::Array(a) => {
                        let parts: Vec<&str> =
                            a.iter().filter(|c| c["type"] == "text").filter_map(|c| c["text"].as_str()).collect();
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
                    t.written = 0;
                    t.cost = 0.0;
                }
            }
            "system" if rec["subtype"] == "turn_duration" && t.working => {
                t.working = false;
                t.turn_end = ts;
            }
            _ => {}
        }
    }

    // ---------------- Codex ----------------
    fn poll_codex(&mut self) -> bool {
        let root = self.home.join(".codex").join("sessions");
        let found = self.home.join(".codex").exists();
        let mut changed = self.found[CODEX as usize] != found;
        self.found[CODEX as usize] = found;
        for (path, len) in jsonl_files(&root) {
            let key = format!("codex:{}", path.display());
            let mut tails = std::mem::take(&mut self.tails);
            changed |= read_new(&mut tails, &path, len, |rec| self.codex_record(&rec, &path, &key));
            self.tails = tails;
        }
        changed
    }

    fn codex_record(&mut self, rec: &Value, path: &Path, key: &str) {
        let ts = iso_ms(rec["timestamp"].as_str());
        let p = &rec["payload"];
        let st = self.codex_files.entry(path.to_path_buf()).or_default();
        match rec["type"].as_str().unwrap_or("") {
            "session_meta" => st.project = p["cwd"].as_str().map(basename).unwrap_or_default(),
            "turn_context" => {
                if let Some(m) = p["model"].as_str() {
                    st.model = m.to_string();
                }
            }
            "event_msg" => {
                let (project, model) = (st.project.clone(), st.model.clone());
                if let Some(t) = self.turns.get_mut(key) {
                    t.last_write = t.last_write.max(ts);
                }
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
                        t.written = 0;
                        t.cost = 0.0;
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
                        let st = self.codex_files.get_mut(path).unwrap();
                        if total > st.last_total && last.is_object() {
                            st.last_total = total;
                            let cached = u(&last["cached_input_tokens"]);
                            // OpenAI counts cached tokens inside input
                            let tok = Tokens {
                                input: u(&last["input_tokens"]).saturating_sub(cached),
                                output: u(&last["output_tokens"]),
                                cache_read: cached,
                                cache_write: u(&last["cache_write_input_tokens"]),
                                cache_write_long: 0,
                            };
                            if tok.total() > 0 {
                                self.usage(CODEX, None, ts, &model, &project, key, tok);
                            }
                        }
                        self.codex_rate_limits(&p["rate_limits"], ts);
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }

    fn codex_rate_limits(&mut self, rl: &Value, ts: i64) {
        if !rl.is_object() || ts < self.codex_limits.observed {
            return;
        }
        let mut windows = vec![];
        for (k, label, minutes) in [("primary", "Session", 300.0), ("secondary", "Week", 10080.0)] {
            let w = &rl[k];
            if let Some(used) = w["used_percent"].as_f64() {
                let resets = w["resets_at"]
                    .as_i64()
                    .map(|s| s * 1000)
                    .or_else(|| w["resets_in_seconds"].as_i64().map(|s| ts + s * 1000));
                windows.push(LimitWindow {
                    label,
                    group: None,
                    used,
                    resets_at: resets,
                    minutes: w["window_minutes"].as_f64().unwrap_or(minutes),
                });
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

    // ---------------- OpenCode ----------------
    /// Rebuilt from the database whenever it changes (it is small).
    fn poll_opencode(&mut self) -> rusqlite::Result<bool> {
        let dir = self.home.join(".local/share/opencode");
        let db = dir.join("opencode.db");
        let found = db.exists();
        let found_changed = self.found[OPENCODE as usize] != found;
        self.found[OPENCODE as usize] = found;
        if !found {
            return Ok(found_changed);
        }
        // the WAL file changes on every write
        let stamp = std::fs::metadata(dir.join("opencode.db-wal"))
            .or_else(|_| std::fs::metadata(&db))
            .and_then(|m| m.modified())
            .ok();
        if stamp.is_some() && stamp == self.opencode_stamp && !self.opencode_turns.iter().any(|t| t.working) {
            return Ok(found_changed);
        }
        self.opencode_stamp = stamp;
        let con = rusqlite::Connection::open_with_flags(&db, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        con.busy_timeout(std::time::Duration::from_secs(1))?;

        let mut totals = Totals::default();
        let mut by_session: HashMap<String, Vec<(i64, Tokens, f64)>> = HashMap::new();
        let mut stmt = con.prepare("select session_id, data from message")?;
        let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
        for (sid, data) in rows.flatten() {
            if !data.contains("\"role\":\"assistant\"") {
                continue;
            }
            let Ok(m) = serde_json::from_str::<Value>(&data) else { continue };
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
            let ts = m["time"]["created"].as_i64().unwrap_or(0);
            let Some((day, hour)) = day_hour(ts) else { continue };
            // OpenCode writes its own cost; free models report 0
            let cost = m["cost"].as_f64().unwrap_or(0.0);
            let model = m["modelID"].as_str().unwrap_or("");
            let project = m["path"]["cwd"].as_str().map(basename).unwrap_or_default();
            totals.add(OPENCODE, &day, hour, &("opencode".into(), pretty_model(model), project), &tok, cost, 1);
            by_session.entry(sid).or_default().push((ts, tok, cost));
        }

        let mut turns = vec![];
        let mut st = con.prepare("select id, directory from session where parent_id is null and time_updated >= ?1")?;
        let sessions: Vec<(String, String)> =
            st.query_map([now_ms() - IDLE_TURN_MS], |r| Ok((r.get(0)?, r.get(1)?)))?.flatten().collect();
        for (sid, dir) in sessions {
            let mut q = con.prepare("select time_created, data from message where session_id = ?1 order by time_created desc limit 40")?;
            let msgs: Vec<(i64, String)> = q.query_map([&sid], |r| Ok((r.get(0)?, r.get(1)?)))?.flatten().collect();
            let Some((user_ts, _)) = msgs.iter().find(|(_, d)| d.contains("\"role\":\"user\"")) else { continue };
            let Some((newest_ts, newest)) = msgs.first() else { continue };
            let n: Value = serde_json::from_str(newest).unwrap_or(Value::Null);
            let working = n["role"] == "user"
                || (n["error"].is_null() && (n["time"]["completed"].is_null() || n["finish"] == "tool-calls"));
            let completed = n["time"]["completed"].as_i64().unwrap_or(*newest_ts);
            let (mut written, mut cost) = (0, 0.0);
            for (ts, tok, c) in by_session.get(&sid).into_iter().flatten() {
                if ts >= user_ts {
                    written += tok.written();
                    cost += c;
                }
            }
            turns.push(Turn {
                provider: OPENCODE,
                key: format!("opencode:{sid}"),
                project: basename(&dir),
                model: n["modelID"].as_str().unwrap_or("").to_string(),
                working,
                turn_start: *user_ts,
                turn_end: if working { 0 } else { completed },
                last_write: completed.max(*newest_ts),
                written,
                cost,
            });
        }
        self.opencode = totals;
        self.opencode_turns = turns;
        Ok(true)
    }

    /// Antigravity CLI: re-reads a conversation file when it changed.
    fn poll_agy(&mut self) -> bool {
        let root = self.home.join(".gemini").join("antigravity-cli");
        let found = root.exists();
        let found_changed = self.found[ANTIGRAVITY as usize] != found;
        self.found[ANTIGRAVITY as usize] = found;
        let Ok(entries) = std::fs::read_dir(root.join("conversations")) else { return found_changed };
        let stamp = |p: &Path| {
            let m = |p: &Path| std::fs::metadata(p).and_then(|m| m.modified()).ok();
            let wal = PathBuf::from(format!("{}-wal", p.display()));
            m(p).max(m(&wal))
        };
        let mut changed = false;
        let mut present = HashSet::new();
        for e in entries.flatten() {
            let path = e.path();
            if path.extension().is_none_or(|x| x != "db") {
                continue;
            }
            present.insert(path.clone());
            let s = stamp(&path);
            if self.agy_convs.get(&path).is_some_and(|(old, _)| *old == s) {
                continue;
            }
            match crate::agy::read(&path) {
                Ok(conv) => {
                    self.agy_convs.insert(path, (s, conv));
                    changed = true;
                }
                Err(e) => eprintln!("agy {}: {e}", path.display()),
            }
        }
        let before = self.agy_convs.len();
        self.agy_convs.retain(|p, _| present.contains(p));
        changed |= self.agy_convs.len() != before;
        if !changed {
            return found_changed;
        }

        let now = now_ms();
        let convs = std::mem::take(&mut self.agy_convs);
        let mut totals = Totals::default();
        let mut seen = HashSet::new();
        for (_, conv) in convs.values() {
            for g in &conv.gens {
                if !g.id.is_empty() && !seen.insert(g.id.as_str()) {
                    continue; // the same response in a copied conversation
                }
                let Some((day, hour)) = day_hour(g.ts) else { continue };
                let cost = price(&mut self.prices, &g.model, &g.tok);
                let key = ("antigravity".to_string(), pretty_model(&g.model), conv.project.clone());
                totals.add(ANTIGRAVITY, &day, hour, &key, &g.tok, cost, 1);
            }
        }
        self.agy = totals;
        let mut turns = vec![];
        for (path, (_, conv)) in &convs {
            if now - conv.last_ts >= IDLE_TURN_MS || conv.user_ts == 0 {
                continue;
            }
            let (mut written, mut cost) = (0, 0.0);
            for g in conv.gens.iter().filter(|g| g.ts >= conv.user_ts) {
                written += g.tok.written();
                cost += price(&mut self.prices, &g.model, &g.tok);
            }
            turns.push(Turn {
                provider: ANTIGRAVITY,
                key: format!("agy:{}", path.display()),
                project: conv.project.clone(),
                model: conv.gens.last().map(|g| g.model.clone()).unwrap_or_default(),
                working: conv.working,
                turn_start: conv.user_ts,
                turn_end: if conv.working { 0 } else { conv.last_ts },
                last_write: conv.last_ts,
                written,
                cost,
            });
        }
        self.agy_convs = convs;
        self.agy_turns = turns;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn at(ts: i64) -> String {
        chrono::DateTime::from_timestamp_millis(ts).unwrap().to_rfc3339()
    }

    #[test]
    fn busy_covers_tools_subagents_and_the_quiet_time() {
        let t = 1_790_000_000_000;
        let min = 60_000;
        let mut sc = Scanner::new(Prices::default());
        let tool = |ts, id: &str| json!({"type": "assistant", "timestamp": at(ts), "message": {"content": [{"type": "tool_use", "id": id}]}});
        let result = |ts, id: &str| json!({"type": "user", "timestamp": at(ts), "message": {"content": [{"type": "tool_result", "tool_use_id": id}]}});
        // two tools at once, without a turn that counts as working
        sc.claude_record(&tool(t, "a"), true, "k");
        sc.claude_record(&tool(t + min, "b"), true, "k");
        sc.claude_record(&result(t + 2 * min, "a"), true, "k");
        assert_eq!(sc.busy_until(), t + min + TOOL_MS);
        sc.claude_record(&result(t + 3 * min, "b"), true, "k");
        assert_eq!(sc.busy_until(), t + 3 * min + QUIET_MS);
        // a subagent
        let sub = json!({"type": "assistant", "isSidechain": true, "timestamp": at(t + 8 * min), "message": {"content": [{"type": "text", "text": "x"}]}});
        sc.claude_record(&sub, false, "k");
        assert_eq!(sc.busy_until(), t + 8 * min + QUIET_MS);
        // titles and summaries are no work
        sc.claude_record(&json!({"type": "summary", "timestamp": at(t + 9 * min)}), true, "k");
        assert_eq!(sc.busy_until(), t + 8 * min + QUIET_MS);
    }
}
