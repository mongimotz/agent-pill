//! Reads local usage logs for all supported coding harnesses.
//!
//! JSONL files are read incrementally in 256 KB blocks. Each response is priced
//! when read and added to daily totals, so no single log entry is kept in memory.

use crate::history::{Day, Days};
use crate::prices::Prices;
pub use crate::providers::{ANTIGRAVITY, CLAUDE, CODEX, COPILOT, CURSOR, FX, KIRO, MUSE, N, OPENCODE, PI};
use crate::providers;
use chrono::{DateTime, Local, TimeZone, Timelike};
use serde_json::Value;
use std::collections::{HashMap, HashSet, VecDeque};
use std::fs::File;
use std::hash::{Hash, Hasher};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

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

#[derive(Clone, Debug, Default, PartialEq)]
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

/// Summary of a single scanner poll.
#[derive(Clone, Copy, Debug, Default)]
pub struct PollOutcome {
    pub changed: bool,
    /// Newest log record timestamp observed per provider during this poll.
    pub latest_ts: [i64; N],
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

#[derive(Default)]
struct PiFile {
    project: String,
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
    pi_files: HashMap<PathBuf, PiFile>,
    opencode_stamp: Option<std::time::SystemTime>,
    opencode: Totals,
    opencode_turns: Vec<Turn>,
    /// agy conversation file -> change stamp and contents
    agy_convs: HashMap<PathBuf, (Option<std::time::SystemTime>, crate::agy::Conv)>,
    agy: Totals,
    agy_turns: Vec<Turn>,
    /// newest record timestamp observed per provider during the active poll
    poll_latest: [i64; N],
    /// cached slow-path detection (PATH / config file scans), refreshed every 60s
    detect_checked: Option<std::time::Instant>,
    cached_pi_dir: Option<PathBuf>,
    cached_path_found: [bool; N],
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
    if let Some(rest) = m.strip_prefix("grok-") {
        return format!("Grok {}", rest.split('-').map(capitalize).collect::<Vec<_>>().join(" "));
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

fn exe_on_path(names: &[&str]) -> bool {
    let Some(path) = std::env::var_os("PATH") else { return false };
    for dir in std::env::split_paths(&path) {
        for name in names {
            if dir.join(name).is_file() {
                return true;
            }
        }
    }
    false
}

/// All `.jsonl` files (or a named file) below `root` with their sizes, sorted by path.
fn jsonl_files_named(root: &Path, exact_name: Option<&str>) -> Vec<(PathBuf, u64)> {
    let mut out = vec![];
    if !root.exists() {
        return out;
    }
    let mut dirs = vec![root.to_path_buf()];
    while let Some(dir) = dirs.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else { continue };
        for e in entries.flatten() {
            let Ok(m) = e.metadata() else { continue };
            let path = e.path();
            if m.is_dir() {
                dirs.push(path);
            } else {
                let matches = match exact_name {
                    Some(name) => path.file_name().is_some_and(|n| n == name),
                    None => path.extension().is_some_and(|x| x == "jsonl"),
                };
                if matches {
                    out.push((path, m.len()));
                }
            }
        }
    }
    out.sort();
    out
}

fn jsonl_files(root: &Path) -> Vec<(PathBuf, u64)> {
    jsonl_files_named(root, None)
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

fn expand_home(raw: &str, home: &Path) -> PathBuf {
    if let Some(rest) = raw.strip_prefix("~/").or_else(|| raw.strip_prefix("~\\")) {
        home.join(rest)
    } else if raw == "~" {
        home.to_path_buf()
    } else {
        PathBuf::from(raw)
    }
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
            pi_files: HashMap::new(),
            opencode_stamp: None,
            opencode: Totals::default(),
            opencode_turns: Vec::new(),
            agy_convs: HashMap::new(),
            agy: Totals::default(),
            agy_turns: Vec::new(),
            poll_latest: [0; N],
            detect_checked: None,
            cached_pi_dir: None,
            cached_path_found: [false; N],
            found: [false; N],
        }
    }

    fn refresh_slow_detection(&mut self) {
        if self.detect_checked.is_some_and(|t| t.elapsed() < std::time::Duration::from_secs(60)) {
            return;
        }
        self.detect_checked = Some(std::time::Instant::now());
        self.cached_pi_dir = Some(self.resolve_pi_sessions_dir());
        self.cached_path_found[MUSE as usize] = exe_on_path(&["muse.exe", "muse.cmd", "muse"]);
        self.cached_path_found[COPILOT as usize] = exe_on_path(&["copilot.exe", "copilot.cmd", "copilot"]);
        self.cached_path_found[CURSOR as usize] = exe_on_path(&["grok-build.exe", "grok-build.cmd"]);
        self.cached_path_found[KIRO as usize] = exe_on_path(&["kiro-cli.exe", "kiro-cli.cmd", "kiro-cli"]);
    }

    pub fn prices(&self) -> &Prices {
        &self.prices
    }

    fn note_ts(&mut self, provider: u8, ts: i64) {
        if ts > 0 {
            let slot = &mut self.poll_latest[provider as usize];
            if ts > *slot {
                *slot = ts;
            }
        }
    }

    /// Polls all providers. Returns whether any data changed and the newest timestamp seen per provider.
    pub fn poll(&mut self) -> PollOutcome {
        self.poll_latest = [0; N];
        self.refresh_slow_detection();
        let mut changed = false;
        changed |= self.poll_claude();
        changed |= self.poll_codex();
        match self.poll_opencode() {
            Ok(c) => changed |= c,
            Err(e) => eprintln!("opencode: {e}"),
        }
        changed |= self.poll_agy();
        changed |= self.poll_muse();
        changed |= self.poll_copilot();
        changed |= self.poll_pi();
        changed |= self.detect_others();

        // forget finished sessions after a day
        let old = now_ms() - 86_400_000;
        self.turns.retain(|_, t| t.working || t.last_write > old);
        self.open_tools.retain(|_, ts| *ts > old);
        let keep = Local::now().date_naive().pred_opt().map(|d| d.to_string()).unwrap_or_default();
        self.totals.hours.retain(|d, _| *d >= keep);
        PollOutcome { changed, latest_ts: self.poll_latest }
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

    fn usage(
        &mut self,
        provider: u8,
        id: Option<&str>,
        ts: i64,
        model: &str,
        project: &str,
        session: &str,
        tok: Tokens,
        reported_cost: Option<f64>,
    ) {
        let Some((day, hour)) = day_hour(ts) else { return };
        self.note_ts(provider, ts);
        let cost = reported_cost
            .filter(|c| c.is_finite() && *c > 0.0)
            .unwrap_or_else(|| price(&mut self.prices, model, &tok));
        let c = Contrib {
            id: id.unwrap_or("").to_string(),
            day,
            hour,
            key: (providers::id(provider).to_string(), pretty_model(model), project.to_string()),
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

    fn set_found(&mut self, provider: u8, found: bool) -> bool {
        let slot = &mut self.found[provider as usize];
        let changed = *slot != found;
        *slot = found;
        changed
    }

    // ---------------- Claude Code ----------------
    fn poll_claude(&mut self) -> bool {
        let root = self.home.join(".claude").join("projects");
        let mut changed = self.set_found(CLAUDE, root.exists());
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
            self.note_ts(CLAUDE, ts);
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
                    self.usage(CLAUDE, Some(id), ts, model, &project, key, tok, None);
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

    // ---------------- Codex CLI ----------------
    fn poll_codex(&mut self) -> bool {
        let root = self.home.join(".codex").join("sessions");
        let found = root.exists() || self.home.join(".codex").join("auth.json").exists();
        let mut changed = self.set_found(CODEX, found);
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
                self.note_ts(CODEX, ts);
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
                                self.usage(CODEX, None, ts, &model, &project, key, tok, None);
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
        let found_changed = self.set_found(OPENCODE, found);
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
            self.note_ts(OPENCODE, ts);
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

    // ---------------- Antigravity ----------------
    /// Antigravity CLI: re-reads a conversation file when it changed.
    fn poll_agy(&mut self) -> bool {
        let root = self.home.join(".gemini").join("antigravity-cli");
        let found_changed = self.set_found(ANTIGRAVITY, root.exists());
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
                    self.note_ts(ANTIGRAVITY, conv.last_ts);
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

    // ---------------- Muse Code ----------------
    fn muse_sessions_dir(&self) -> PathBuf {
        if let Ok(dir) = std::env::var("MUSE_SESSIONS") {
            let trimmed = dir.trim();
            if !trimmed.is_empty() {
                return expand_home(trimmed, &self.home);
            }
        }
        if let Ok(xdg) = std::env::var("XDG_DATA_HOME") {
            let trimmed = xdg.trim();
            if !trimmed.is_empty() {
                return expand_home(trimmed, &self.home).join("muse").join("sessions");
            }
        }
        self.home.join(".local").join("share").join("muse").join("sessions")
    }

    fn poll_muse(&mut self) -> bool {
        let root = self.muse_sessions_dir();
        let found = root.exists() || self.cached_path_found[MUSE as usize];
        let mut changed = self.set_found(MUSE, found);
        for (path, len) in jsonl_files_named(&root, Some("session.jsonl")) {
            let key = format!("muse:{}", path.display());
            let mut tails = std::mem::take(&mut self.tails);
            changed |= read_new(&mut tails, &path, len, |rec| self.muse_record(&rec, &key));
            self.tails = tails;
        }
        changed
    }

    fn muse_record(&mut self, rec: &Value, key: &str) {
        if rec["record_type"] != "event" || rec["payload_type"] != "runtime.session" {
            return;
        }
        let event = &rec["payload"]["event"];
        let kind = event["kind"].as_str().unwrap_or("");
        if !matches!(kind, "model_completed" | "automated_review_completed") {
            return;
        }
        let Some(recorded_us) = rec["recorded_at"].as_i64() else { return };
        if recorded_us < 0 {
            return;
        }
        let ts = recorded_us / 1_000;
        let model = event["model"]
            .as_str()
            .or_else(|| event["model"]["model_id"].as_str())
            .unwrap_or("");
        if model.is_empty() {
            return;
        }
        let usage = &event["usage"];
        let input = u(&usage["input_tokens"]);
        let cache_read = input.min(
            usage["cache_read_tokens"]
                .as_u64()
                .or_else(|| usage["cached_input_tokens"].as_u64())
                .or_else(|| usage["cached_tokens"].as_u64())
                .unwrap_or(0),
        );
        let cache_write = input.saturating_sub(cache_read).min(u(&usage["cache_write_tokens"]));
        let tok = Tokens {
            input: input.saturating_sub(cache_read + cache_write),
            output: u(&usage["output_tokens"]),
            cache_read,
            cache_write,
            cache_write_long: 0,
        };
        if tok.total() == 0 {
            return;
        }
        let dedupe_id = rec["payload"]["source_run_record_id"]
            .as_str()
            .or_else(|| rec["id"].as_str())
            .map(|id| format!("muse:{kind}:{id}"));
        self.usage(MUSE, dedupe_id.as_deref(), ts, model, "", key, tok, None);
    }

    // ---------------- GitHub Copilot ----------------
    fn copilot_sessions_dir(&self) -> PathBuf {
        let base = std::env::var("COPILOT_HOME")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .map(|s| expand_home(s.trim(), &self.home))
            .unwrap_or_else(|| self.home.join(".copilot"));
        base.join("session-state")
    }

    fn poll_copilot(&mut self) -> bool {
        let root = self.copilot_sessions_dir();
        let found = root.exists() || self.cached_path_found[COPILOT as usize];
        let mut changed = self.set_found(COPILOT, found);
        for (path, len) in jsonl_files_named(&root, Some("events.jsonl")) {
            let key = format!("copilot:{}", path.display());
            let mut tails = std::mem::take(&mut self.tails);
            changed |= read_new(&mut tails, &path, len, |rec| self.copilot_record(&rec, &key));
            self.tails = tails;
        }
        changed
    }

    fn copilot_record(&mut self, rec: &Value, key: &str) {
        if rec["type"] != "session.usage_record" {
            return;
        }
        let ts = iso_ms(rec["timestamp"].as_str());
        if ts == 0 {
            return;
        }
        let usage = &rec["data"]["usage"];
        let model = usage["model"].as_str().map(str::trim).unwrap_or("");
        if model.is_empty() {
            return;
        }
        // Copilot includes both cache counters in input
        let input = u(&usage["inputTokens"]);
        let cache_read = input.min(u(&usage["cacheReadTokens"]));
        let cache_write = input.saturating_sub(cache_read).min(u(&usage["cacheWriteTokens"]));
        let tok = Tokens {
            input: input.saturating_sub(cache_read + cache_write),
            output: u(&usage["outputTokens"]),
            cache_read,
            cache_write,
            cache_write_long: 0,
        };
        if tok.total() == 0 {
            return;
        }
        let dedupe_id = rec["id"].as_str().map(|id| format!("copilot:{id}"));
        self.usage(COPILOT, dedupe_id.as_deref(), ts, model, "", key, tok, None);
    }

    // ---------------- Pi ----------------
    fn resolve_pi_sessions_dir(&self) -> PathBuf {
        if let Ok(dir) = std::env::var("PI_CODING_AGENT_SESSION_DIR") {
            let trimmed = dir.trim();
            if !trimmed.is_empty() {
                return expand_home(trimmed, &self.home);
            }
        }
        let agent_dir = std::env::var("PI_CODING_AGENT_DIR")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .map(|s| expand_home(s.trim(), &self.home))
            .unwrap_or_else(|| self.home.join(".pi").join("agent"));
        if let Ok(raw) = std::fs::read_to_string(agent_dir.join("settings.json")) {
            if let Ok(v) = serde_json::from_str::<Value>(&raw) {
                if let Some(cfg) = v["sessionDir"].as_str().filter(|s| !s.trim().is_empty()) {
                    let expanded = expand_home(cfg.trim(), &self.home);
                    if expanded.is_absolute() {
                        return expanded;
                    }
                }
            }
        }
        agent_dir.join("sessions")
    }

    fn poll_pi(&mut self) -> bool {
        let root = self.cached_pi_dir.clone().unwrap_or_else(|| self.resolve_pi_sessions_dir());
        let found = root.exists() || self.home.join(".pi").join("agent").exists();
        let mut changed = self.set_found(PI, found);
        for (path, len) in jsonl_files(&root) {
            let key = format!("pi:{}", path.display());
            let mut tails = std::mem::take(&mut self.tails);
            changed |= read_new(&mut tails, &path, len, |rec| self.pi_record(&rec, &path, &key));
            self.tails = tails;
        }
        changed
    }

    fn pi_record(&mut self, rec: &Value, path: &Path, key: &str) {
        let kind = rec["type"].as_str().unwrap_or("");
        if kind == "session" {
            let st = self.pi_files.entry(path.to_path_buf()).or_default();
            if let Some(cwd) = rec["cwd"].as_str() {
                st.project = basename(cwd);
            }
            return;
        }
        let ts = iso_ms(rec["timestamp"].as_str());
        if ts == 0 {
            return;
        }
        let source = if kind == "message" {
            let msg = &rec["message"];
            if !matches!(msg["role"].as_str(), Some("assistant" | "toolResult")) {
                return;
            }
            msg
        } else if matches!(kind, "usage" | "compaction" | "branch_summary") {
            rec
        } else {
            return;
        };
        if source["provider"].as_str() == Some("faux") {
            return;
        }
        let usage = &source["usage"];
        if !usage.is_object() {
            return;
        }
        let cache_write_total = u(&usage["cacheWrite"]);
        let cache_write_long = cache_write_total.min(u(&usage["cacheWrite1h"]));
        let tok = Tokens {
            input: u(&usage["input"]),
            output: u(&usage["output"]),
            cache_read: u(&usage["cacheRead"]),
            cache_write: cache_write_total.saturating_sub(cache_write_long),
            cache_write_long,
        };
        let reported_cost = usage["cost"]["total"].as_f64().filter(|c| c.is_finite() && *c > 0.0);
        if tok.total() == 0 && reported_cost.is_none() {
            return;
        }
        let model = source["responseModel"]
            .as_str()
            .or_else(|| source["model"].as_str())
            .unwrap_or("Tools/summaries");
        let project = self.pi_files.get(path).map(|s| s.project.clone()).unwrap_or_default();
        let dedupe_id = rec["id"].as_str().map(|id| format!("pi:{id}:{ts}:{model}"));
        self.usage(PI, dedupe_id.as_deref(), ts, model, &project, key, tok, reported_cost);
    }

    // ---------------- Detection-only T3 Code harnesses ----------------
    fn detect_others(&mut self) -> bool {
        let mut changed = false;
        // Avoid false-positives from Cursor IDE (~/.cursor/auth.json) or npm's `fx` JSON viewer.
        let cursor_found = self.home.join(".grok-build").exists()
            || self.home.join(".cursor").join("cli-config.json").exists()
            || self.cached_path_found[CURSOR as usize];
        changed |= self.set_found(CURSOR, cursor_found);

        let kiro_found = self.home.join(".kiro").join("agents").exists()
            || self.home.join(".kiro").join("settings").exists()
            || self.cached_path_found[KIRO as usize];
        changed |= self.set_found(KIRO, kiro_found);

        let fx_found = self.home.join(".fx").join("sessions").exists()
            || self.home.join(".fx").join("config.json").exists();
        changed |= self.set_found(FX, fx_found);
        changed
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
        sc.claude_record(&tool(t, "a"), true, "k");
        sc.claude_record(&tool(t + min, "b"), true, "k");
        sc.claude_record(&result(t + 2 * min, "a"), true, "k");
        assert_eq!(sc.busy_until(), t + min + TOOL_MS);
        sc.claude_record(&result(t + 3 * min, "b"), true, "k");
        assert_eq!(sc.busy_until(), t + 3 * min + QUIET_MS);
        let sub = json!({"type": "assistant", "isSidechain": true, "timestamp": at(t + 8 * min), "message": {"content": [{"type": "text", "text": "x"}]}});
        sc.claude_record(&sub, false, "k");
        assert_eq!(sc.busy_until(), t + 8 * min + QUIET_MS);
        sc.claude_record(&json!({"type": "summary", "timestamp": at(t + 9 * min)}), true, "k");
        assert_eq!(sc.busy_until(), t + 8 * min + QUIET_MS);
    }

    #[test]
    fn parses_pi_copilot_and_muse_usage_records() {
        let t = 1_790_000_000_000i64;
        let mut sc = Scanner::new(Prices::default());
        let p = PathBuf::from("session.jsonl");
        sc.pi_record(
            &json!({
                "type": "message",
                "id": "m1",
                "timestamp": at(t),
                "message": {
                    "role": "assistant",
                    "provider": "anthropic",
                    "model": "claude-opus-5-5",
                    "usage": { "input": 100, "output": 50, "cacheRead": 200, "cacheWrite": 20, "cost": { "total": 0.42 } }
                }
            }),
            &p,
            "pi:test",
        );
        // duplicate should be ignored
        sc.pi_record(
            &json!({
                "type": "message",
                "id": "m1",
                "timestamp": at(t),
                "message": {
                    "role": "assistant",
                    "provider": "anthropic",
                    "model": "claude-opus-5-5",
                    "usage": { "input": 100, "output": 50, "cacheRead": 200, "cacheWrite": 20, "cost": { "total": 0.42 } }
                }
            }),
            &p,
            "pi:test",
        );
        sc.copilot_record(
            &json!({
                "type": "session.usage_record",
                "id": "c1",
                "timestamp": at(t),
                "data": { "usage": { "accounting": { "sourceSessionId": "s1" }, "model": "gpt-5", "inputTokens": 500, "outputTokens": 100, "cacheReadTokens": 300, "cacheWriteTokens": 50 } }
            }),
            "copilot:test",
        );
        sc.muse_record(
            &json!({
                "schema_version": 1,
                "record_type": "event",
                "payload_type": "runtime.session",
                "payload_schema_version": 1,
                "id": "e1",
                "recorded_at": t * 1000,
                "stream": { "kind": "session", "id": "ms1" },
                "payload": {
                    "source_run_record_id": "run1",
                    "event": {
                        "kind": "model_completed",
                        "model": "muse-large",
                        "usage": { "input_tokens": 400, "output_tokens": 80, "cache_read_tokens": 100 }
                    }
                }
            }),
            "muse:test",
        );

        let days = sc.days();
        assert_eq!(days.len(), 1);
        let day = days.values().next().unwrap();
        let pi_agg = day.get(&("pi".into(), "Opus 5.5".into(), "".into())).unwrap();
        assert_eq!(pi_agg.tokens(), 370);
        assert!((pi_agg.cost - 0.42).abs() < 1e-6);

        let copilot_agg = day.get(&("copilot".into(), "GPT-5".into(), "".into())).unwrap();
        assert_eq!((copilot_agg.input, copilot_agg.cache_read, copilot_agg.cache_write, copilot_agg.output), (150, 300, 50, 100));

        let muse_agg = day.get(&("muse".into(), "muse-large".into(), "".into())).unwrap();
        assert_eq!((muse_agg.input, muse_agg.cache_read, muse_agg.output), (300, 100, 80));
    }
}
