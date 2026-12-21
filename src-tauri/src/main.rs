#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod history;
mod limits;
mod prices;
mod settings;
mod taskbar;
mod usage;

use chrono::{Datelike, Local, NaiveDate, TimeZone, Timelike};
use history::{Agg, Days};
use serde_json::{json, Value};
use settings::Settings;
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tauri::{AppHandle, Emitter, Manager, PhysicalPosition, PhysicalSize, WebviewWindow, WindowEvent};
use tauri_plugin_notification::NotificationExt;
use usage::{Entry, LimitWindow, Scanner, Turn, CLAUDE, IDLE_TURN_MS, OPENCODE, PROVIDER_IDS};

const POLL: Duration = Duration::from_secs(2);
const SAVE_EVERY: Duration = Duration::from_secs(600);
const NAMES: [&str; 3] = ["Claude", "Codex", "OpenCode"];

#[derive(Default)]
struct Shared {
    snapshot: Value,
    settings: Settings,
    settings_changed: bool,
    claude_limits: limits::ClaudeLimits,
    limits_due: bool,
    panel_open: bool,
    panel_hidden_at: Option<Instant>,
    pill_width: f64,
    panel_height: f64,
    save_now: bool,
    saved: bool,
}

type State = Arc<Mutex<Shared>>;

fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

fn capitalize(s: &str) -> String {
    let mut c = s.chars();
    c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default()
}

/// claude-opus-5-5-20260101 -> Opus 5.5, gpt-6.1-sol -> GPT-6.1 Sol
fn pretty_model(m: &str) -> String {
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
    if m.is_empty() { "Unbekannt".into() } else { m.to_string() }
}

fn limit_json(w: &LimitWindow) -> Value {
    json!({"label": w.label, "used": w.used, "resets_at": w.resets_at, "minutes": w.minutes})
}

fn pid(p: &str) -> usize {
    PROVIDER_IDS.iter().position(|x| *x == p).unwrap_or(0)
}

fn local_date(ms: i64) -> Option<chrono::DateTime<Local>> {
    Local.timestamp_millis_opt(ms).single()
}

struct Pricer {
    prices: prices::Prices,
}

impl Pricer {
    fn cost(&mut self, e: &Entry) -> f64 {
        if let Some(c) = e.known_cost {
            return c;
        }
        match self.prices.find(&e.model) {
            Some(p) => {
                let t = &e.tok;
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
}

/// Daily totals from the logs, plus today's totals per hour.
fn fresh_days(sc: &Scanner, pr: &mut Pricer) -> (Days, Vec<[f64; 3]>) {
    let mut days = Days::new();
    let mut hourly = vec![[0f64; 3]; 24];
    let today = Local::now().date_naive();
    for e in sc.all_entries() {
        let Some(l) = local_date(e.ts) else { continue };
        let c = pr.cost(e);
        let key = (PROVIDER_IDS[e.provider as usize].to_string(), pretty_model(&e.model), e.project.clone());
        let a = days.entry(l.date_naive().to_string()).or_default().entry(key).or_default();
        a.input += e.tok.input;
        a.output += e.tok.output;
        a.cache_read += e.tok.cache_read;
        a.cache_write += e.tok.cache_write + e.tok.cache_write_long;
        a.cost += c;
        if l.date_naive() == today {
            hourly[l.hour() as usize][e.provider as usize] += c;
        }
    }
    (days, hourly)
}

fn add_days(into: &mut Days, from: &Days) {
    for (d, day) in from {
        let t = into.entry(d.clone()).or_default();
        for (k, a) in day {
            t.entry(k.clone()).or_default().add(a);
        }
    }
}

fn date(s: &str) -> Option<NaiveDate> {
    NaiveDate::parse_from_str(s, "%Y-%m-%d").ok()
}

fn period(days: &Days, from: Option<NaiveDate>, enabled: &[bool; 3], trend: Value) -> Value {
    let (mut cost, mut tokens, mut cached, mut by) = (0f64, 0u64, 0u64, [0f64; 3]);
    let mut models: HashMap<(String, String), Agg> = HashMap::new();
    let mut projects: HashMap<String, Agg> = HashMap::new();
    for (d, day) in days {
        if from.is_some_and(|f| date(d).map_or(true, |x| x < f)) {
            continue;
        }
        for ((p, m, j), a) in day {
            let i = pid(p);
            if !enabled[i] {
                continue;
            }
            cost += a.cost;
            tokens += a.tokens();
            cached += a.cache_read;
            by[i] += a.cost;
            models.entry((m.clone(), p.clone())).or_default().add(a);
            if !j.is_empty() {
                projects.entry(j.clone()).or_default().add(a);
            }
        }
    }
    let rows = |mut v: Vec<(Value, Agg)>| -> Value {
        v.sort_by(|a, b| b.1.cost.total_cmp(&a.1.cost).then(b.1.tokens().cmp(&a.1.tokens())));
        v.into_iter()
            .take(5)
            .map(|(mut o, a)| {
                o["cost"] = json!(a.cost);
                o["tokens"] = json!(a.tokens());
                o
            })
            .collect()
    };
    json!({
        "spend": {"cost": cost, "tokens": tokens,
            "cache_pct": if tokens > 0 { cached as f64 / tokens as f64 * 100.0 } else { 0.0 }, "by_provider": by},
        "trend": trend,
        "models": rows(models.into_iter().map(|((m, p), a)| (json!({"name": m, "provider": p}), a)).collect()),
        "projects": rows(projects.into_iter().map(|(j, a)| (json!({"name": j}), a)).collect()),
    })
}

fn day_cost(day: Option<&history::Day>, enabled: &[bool; 3]) -> [f64; 3] {
    let mut out = [0f64; 3];
    if let Some(day) = day {
        for ((p, _, _), a) in day {
            let i = pid(p);
            if enabled[i] {
                out[i] += a.cost;
            }
        }
    }
    out
}

const WD: [&str; 7] = ["Mo", "Di", "Mi", "Do", "Fr", "Sa", "So"];
const MON: [&str; 12] = ["Jan", "Feb", "Mär", "Apr", "Mai", "Jun", "Jul", "Aug", "Sep", "Okt", "Nov", "Dez"];

fn daily_trend(days: &Days, n: i64, enabled: &[bool; 3]) -> Value {
    let today = Local::now().date_naive();
    let mut bars = vec![];
    let mut labels = vec![];
    for k in (0..n).rev() {
        let d = today - chrono::Duration::days(k);
        bars.push(day_cost(days.get(&d.to_string()), enabled));
        labels.push(if n <= 7 {
            format!("{} {}", WD[d.weekday().num_days_from_monday() as usize], d.format("%d.%m."))
        } else {
            d.format("%d.%m.").to_string()
        });
    }
    json!({"bars": bars, "labels": labels})
}

fn monthly_trend(days: &Days, enabled: &[bool; 3]) -> Value {
    let today = Local::now().date_naive();
    let first = days.keys().find_map(|d| date(d)).unwrap_or(today);
    // at least 6 months, so a short history still reads as a chart
    let start = first.min(today - chrono::Duration::days(150));
    let (mut y, mut m) = (start.year(), start.month());
    let mut bars = vec![];
    let mut labels = vec![];
    while (y, m) <= (today.year(), today.month()) {
        let prefix = format!("{y:04}-{m:02}");
        let mut sum = [0f64; 3];
        for (_, day) in days.range(prefix.clone()..format!("{prefix}~")) {
            let c = day_cost(Some(day), enabled);
            for i in 0..3 {
                sum[i] += c[i];
            }
        }
        bars.push(sum);
        labels.push(format!("{} {:02}", MON[m as usize - 1], y % 100));
        m += 1;
        if m > 12 {
            m = 1;
            y += 1;
        }
    }
    json!({"bars": bars, "labels": labels})
}

fn activity(days: &Days, enabled: &[bool; 3]) -> Value {
    let today = Local::now().date_naive();
    let first = today - chrono::Duration::days(usage::HISTORY_DAYS - 1);
    let grid: Vec<f64> = (0..usage::HISTORY_DAYS)
        .map(|k| day_cost(days.get(&(first + chrono::Duration::days(k)).to_string()), enabled).iter().sum())
        .collect();
    let total: f64 = grid.iter().sum();
    let active = grid.iter().filter(|c| **c > 0.0).count();
    let (bi, bc) = grid.iter().enumerate().fold((0, 0.0), |acc, (i, c)| if *c > acc.1 { (i, *c) } else { acc });
    let mut streak = 0;
    let mut i = grid.len() as i64 - 1;
    if grid[i as usize] == 0.0 {
        i -= 1;
    }
    while i >= 0 && grid[i as usize] > 0.0 {
        streak += 1;
        i -= 1;
    }
    let all: f64 = days.values().map(|d| day_cost(Some(d), enabled).iter().sum::<f64>()).sum();
    let since = days.iter().find(|(_, d)| day_cost(Some(d), enabled).iter().sum::<f64>() > 0.0).map(|(k, _)| k.clone());
    json!({
        "days": grid, "first_day": first.to_string(), "total": total, "active_days": active,
        "busiest_day": (first + chrono::Duration::days(bi as i64)).to_string(), "busiest_cost": bc,
        "streak": streak, "all_total": all, "since": since,
    })
}

struct Hist {
    dir: String,
    own: Days,
    others: Days,
    devices: Vec<String>,
    loaded: Instant,
    saved_at: Option<String>,
    path: Option<String>,
    error: Option<String>,
    merged: Days,
}

impl Hist {
    fn load(dir: &str) -> Hist {
        let (own, others, devices) = history::load(dir);
        Hist { dir: dir.into(), own, others, devices, loaded: Instant::now(), saved_at: None, path: None, error: None, merged: Days::new() }
    }
    fn save(&mut self) {
        match history::save(&self.dir, &self.merged) {
            Ok(p) => {
                self.own = self.merged.clone();
                self.path = Some(p);
                self.saved_at = Some(Local::now().format("%H:%M").to_string());
                self.error = None;
            }
            Err(e) => self.error = Some(e),
        }
    }
}

fn notify(app: &AppHandle, title: String, body: String) {
    let _ = app.notification().builder().title(title).body(body).show();
}

fn scan_loop(app: AppHandle, state: State) {
    let mut settings = state.lock().unwrap().settings.clone();
    let mut pr = Pricer { prices: prices::Prices::load(settings.price_updates) };
    let mut prices_loaded = Instant::now();
    let mut sc = Scanner::new();
    let mut hist = Hist::load(&settings.history_dir);
    let mut last_save = Instant::now();
    let mut was_working: HashMap<String, bool> = HashMap::new();
    let mut limit_alerted: HashSet<String> = HashSet::new();
    let mut budget_alerted: Option<NaiveDate> = None;
    let mut first = true;
    loop {
        let changed = {
            let mut s = state.lock().unwrap();
            let c = std::mem::take(&mut s.settings_changed);
            if c { Some(s.settings.clone()) } else { None }
        };
        if let Some(new) = changed {
            if new.history_dir != settings.history_dir {
                hist = Hist::load(&new.history_dir);
            }
            if new.price_updates && !settings.price_updates {
                pr = Pricer { prices: prices::Prices::load(true) };
            }
            settings = new;
        }
        sc.poll();
        if prices_loaded.elapsed() > Duration::from_secs(6 * 3600) {
            pr = Pricer { prices: prices::Prices::load(settings.price_updates) };
            prices_loaded = Instant::now();
        }
        let enabled = settings.providers;
        let now = now_ms();

        // finished turns
        for t in sc.all_turns() {
            let before = was_working.insert(t.key.clone(), t.working).unwrap_or(false);
            if !first && before && !t.working && settings.finish_alert && enabled[t.provider as usize]
                && t.turn_end - t.turn_start >= settings.finish_min_s * 1000
            {
                let secs = (t.turn_end - t.turn_start) / 1000;
                notify(&app, format!("{} ✓ fertig", NAMES[t.provider as usize]),
                    format!("{} · nach {}:{:02}", t.project, secs / 60, secs % 60));
            }
        }
        first = false;

        // history: logs merged with the saved file
        let (fresh, hourly) = fresh_days(&sc, &mut pr);
        hist.merged = history::merge(&hist.own, &fresh);
        let save_now = std::mem::take(&mut state.lock().unwrap().save_now);
        if save_now || last_save.elapsed() >= SAVE_EVERY || hist.path.is_none() && hist.error.is_none() {
            hist.save();
            last_save = Instant::now();
            if hist.loaded.elapsed() >= SAVE_EVERY {
                let (_, others, devices) = history::load(&hist.dir);
                hist.others = others;
                hist.devices = devices;
                hist.loaded = Instant::now();
            }
            if save_now {
                state.lock().unwrap().saved = true;
            }
        }
        let mut all = hist.merged.clone();
        add_days(&mut all, &hist.others);

        // limits
        let claude = state.lock().unwrap().claude_limits.clone();
        let codex = sc.codex_limits.clone();
        let codex_windows: Vec<LimitWindow> =
            codex.windows.iter().filter(|w| w.resets_at.map_or(true, |r| r > now)).cloned().collect();
        let none: Vec<LimitWindow> = vec![];
        let limit_sets: [(&Vec<LimitWindow>, String, Option<String>); 3] = [
            (&claude.windows, capitalize(&claude.plan), claude.error.clone()),
            (&codex_windows, capitalize(&codex.plan), None),
            (&none, String::new(), None),
        ];
        if settings.limit_alert {
            for (i, (windows, _, _)) in limit_sets.iter().enumerate() {
                if !enabled[i] {
                    continue;
                }
                for w in windows.iter() {
                    let key = format!("{i}|{}|{}", w.label, w.resets_at.unwrap_or(0) / 3_600_000);
                    if w.used >= settings.limit_at && limit_alerted.insert(key) {
                        let label = if w.label == "Week" { "Woche" } else { "Session" };
                        notify(&app, format!("{} ⚠ Limit", NAMES[i]), format!("{label} bei {:.0} %", w.used));
                    }
                }
            }
        }

        // live turns
        let mut live: Vec<&Turn> = sc
            .all_turns()
            .filter(|t| t.working && now - t.last_write < IDLE_TURN_MS && enabled[t.provider as usize])
            .collect();
        live.sort_by_key(|t| t.turn_start);
        let live_json: Vec<Value> = live
            .iter()
            .map(|t| {
                let (mut written, mut cost) = (0u64, 0f64);
                for e in sc.turn_entries(t) {
                    written += e.tok.output + e.tok.cache_write + e.tok.cache_write_long;
                    cost += pr.cost(e);
                }
                json!({"provider": PROVIDER_IDS[t.provider as usize], "project": t.project,
                    "model": pretty_model(&t.model), "started": t.turn_start, "written": written, "cost": cost})
            })
            .collect();

        // smart choice: a provider shows when it has limits, worked in the last 7 days, or works now
        let week_ago = (Local::now().date_naive() - chrono::Duration::days(6)).to_string();
        let used_recently = |i: usize| {
            all.range(week_ago.clone()..).any(|(_, d)| d.iter().any(|((p, _, _), a)| pid(p) == i && a.tokens() > 0))
        };
        let providers: Vec<Value> = (0..3)
            .map(|i| {
                let (windows, plan, error) = &limit_sets[i];
                let working = live.iter().any(|t| t.provider as usize == i);
                let show = enabled[i] && (!windows.is_empty() || used_recently(i) || working);
                json!({"id": PROVIDER_IDS[i], "name": NAMES[i], "found": sc.found[i], "enabled": enabled[i],
                    "show": show, "reports_limits": i != OPENCODE as usize, "plan": plan,
                    "limits": windows.iter().map(limit_json).collect::<Vec<_>>(), "error": error})
            })
            .collect();

        // periods
        let today = Local::now().date_naive();
        let mut hourly_f = hourly;
        for h in hourly_f.iter_mut() {
            for i in 0..3 {
                if !enabled[i] {
                    h[i] = 0.0;
                }
            }
        }
        let hour_labels: Vec<String> = (0..24).map(|h| format!("{h:02}:00")).collect();
        let periods = json!({
            "today": period(&all, Some(today), &enabled, json!({"bars": hourly_f, "labels": hour_labels})),
            "week": period(&all, Some(today - chrono::Duration::days(6)), &enabled, daily_trend(&all, 7, &enabled)),
            "month": period(&all, Some(today - chrono::Duration::days(29)), &enabled, daily_trend(&all, 30, &enabled)),
            "all": period(&all, None, &enabled, monthly_trend(&all, &enabled)),
        });

        // budget alert
        let today_cost: f64 = day_cost(all.get(&today.to_string()), &enabled).iter().sum();
        if settings.budget > 0.0 && today_cost >= settings.budget && budget_alerted != Some(today) {
            budget_alerted = Some(today);
            notify(&app, "Tagesbudget erreicht".into(), format!("API-Wert heute: ${today_cost:.2}"));
        }

        let snap = json!({
            "now": now,
            "providers": providers,
            "live": live_json,
            "periods": periods,
            "activity": activity(&all, &enabled),
            "history": {"path": hist.path, "saved_at": hist.saved_at, "error": hist.error,
                "devices": hist.devices, "device": history::device()},
            "claude_status": {"observed": claude.observed, "error": claude.error},
            "prices_updated": pr.prices.updated,
            "prices_missing": pr.prices.is_empty(),
        });
        state.lock().unwrap().snapshot = snap.clone();
        let _ = app.emit("snapshot", snap);
        std::thread::sleep(POLL);
    }
}

fn limits_loop(state: State) {
    let mut last: Option<Instant> = None;
    let mut failures = 0u32;
    loop {
        let (open, due, enabled) = {
            let mut s = state.lock().unwrap();
            let d = std::mem::take(&mut s.limits_due);
            (s.panel_open, d, s.settings.providers[CLAUDE as usize])
        };
        let every = if failures > 0 {
            Duration::from_secs(300 * (1u64 << failures.min(3)))
        } else if open {
            Duration::from_secs(60)
        } else {
            Duration::from_secs(300)
        };
        let stale = last.map_or(true, |t| t.elapsed() >= every);
        if enabled && (stale || (due && last.map_or(true, |t| t.elapsed() > Duration::from_secs(60)))) {
            last = Some(Instant::now());
            match limits::fetch() {
                Ok(l) => {
                    failures = 0;
                    state.lock().unwrap().claude_limits = l;
                }
                Err(e) => {
                    failures += 1;
                    state.lock().unwrap().claude_limits.error = Some(e);
                }
            }
        }
        std::thread::sleep(Duration::from_secs(3));
    }
}

struct Placement {
    x: i32,
    y: i32,
    w: u32,
    h: u32,
    /// pill at the top of the screen: the panel opens below it
    top: bool,
    /// taskbar mode with the taskbar slid away
    taskbar_hidden: bool,
    screen: taskbar::Rect,
}

fn pill_rect(pill: &WebviewWindow, state: &State) -> Option<Placement> {
    let (_, tb, tray) = taskbar::taskbar()?;
    let scale = pill.scale_factor().unwrap_or(1.0);
    let (width, pos) = {
        let s = state.lock().unwrap();
        (s.pill_width.max(40.0), s.settings.pill_pos.clone())
    };
    let screen = pill
        .primary_monitor()
        .ok()
        .flatten()
        .map(|m| taskbar::Rect {
            left: m.position().x,
            top: m.position().y,
            right: m.position().x + m.size().width as i32,
            bottom: m.position().y + m.size().height as i32,
        })
        .unwrap_or(tb);
    let tb_h = tb.bottom - tb.top;
    let h = ((tb_h as f64) - 12.0 * scale).min(36.0 * scale).max(20.0) as u32;
    let w = (width * scale).round() as u32;
    let margin = (10.0 * scale) as i32;
    let taskbar_hidden = tb.top >= screen.bottom - (4.0 * scale) as i32;
    let (x, y, top) = match pos.as_str() {
        "top-left" => (screen.left + margin, screen.top + margin, true),
        "top-center" => (screen.left + (screen.right - screen.left - w as i32) / 2, screen.top + margin, true),
        "top-right" => (screen.right - w as i32 - margin, screen.top + margin, true),
        _ => {
            let right = tray.map(|r| r.left).unwrap_or(tb.right - (260.0 * scale) as i32);
            let x = right - w as i32 - (8.0 * scale) as i32;
            // auto-hidden taskbar: float just above the screen edge
            let y = (tb.top + (tb_h - h as i32) / 2).min(screen.bottom - h as i32 - (6.0 * scale) as i32);
            (x, y, false)
        }
    };
    Some(Placement { x, y, w, h, top, taskbar_hidden: !top && taskbar_hidden, screen })
}

fn taskbar_loop(app: AppHandle, state: State) {
    let pill = app.get_webview_window("pill").unwrap();
    let mut last = None;
    let mut hidden = true;
    loop {
        if let Some(p) = pill_rect(&pill, &state) {
            let when_hidden = state.lock().unwrap().settings.pill_when_hidden;
            let hide = taskbar::fullscreen_app(p.screen) || (p.taskbar_hidden && !when_hidden);
            if hide && !hidden {
                let _ = pill.hide();
                hidden = true;
            } else if !hide {
                if last != Some((p.x, p.y, p.w, p.h)) {
                    let _ = pill.set_size(PhysicalSize::new(p.w, p.h));
                    let _ = pill.set_position(PhysicalPosition::new(p.x, p.y));
                    last = Some((p.x, p.y, p.w, p.h));
                }
                if hidden {
                    let _ = pill.show();
                    hidden = false;
                }
                if let (Ok(hwnd), Some((tbh, _, _))) = (pill.hwnd(), taskbar::taskbar()) {
                    taskbar::attach(hwnd.0 as isize, tbh);
                }
            }
        }
        std::thread::sleep(Duration::from_millis(120));
    }
}

fn place_panel(app: &AppHandle, state: &State) {
    let (Some(pill), Some(panel)) = (app.get_webview_window("pill"), app.get_webview_window("panel")) else { return };
    let Some(p) = pill_rect(&pill, state) else { return };
    let Some((_, tb, _)) = taskbar::taskbar() else { return };
    let scale = panel.scale_factor().unwrap_or(1.0);
    let ph = state.lock().unwrap().panel_height;
    let w = (540.0 * scale) as i32;
    let gap = (10.0 * scale) as i32;
    let want = (if ph > 0.0 { ph } else { 640.0 }) * scale;
    let (x, y, h);
    if p.top {
        let bottom = if p.taskbar_hidden || tb.top >= p.screen.bottom - 4 { p.screen.bottom } else { tb.top };
        h = want.min((bottom - p.y - p.h as i32 - 2 * gap) as f64).max(200.0) as i32;
        y = p.y + p.h as i32 + gap;
        x = (p.x + p.w as i32 / 2 - w / 2).clamp(p.screen.left + gap, p.screen.right - w - gap);
    } else {
        let top = p.y.min(tb.top);
        h = want.min(top as f64 - 24.0 * scale).max(200.0) as i32;
        y = (top - h - gap).max(p.screen.top + gap);
        x = (p.x + p.w as i32 - w).max(p.screen.left + gap);
    }
    let _ = panel.set_size(PhysicalSize::new(w as u32, h as u32));
    let _ = panel.set_position(PhysicalPosition::new(x, y));
}

#[tauri::command]
fn get_snapshot(state: tauri::State<State>) -> Value {
    state.lock().unwrap().snapshot.clone()
}

#[tauri::command]
fn get_settings(state: tauri::State<State>) -> Settings {
    state.lock().unwrap().settings.clone()
}

#[tauri::command]
fn set_settings(settings: Settings, app: AppHandle, state: tauri::State<State>) -> Result<(), String> {
    settings.save().map_err(|e| e.to_string())?;
    {
        let mut s = state.lock().unwrap();
        s.settings = settings.clone();
        s.settings_changed = true;
    }
    let _ = app.emit("settings", settings);
    Ok(())
}

#[tauri::command]
fn test_notification(app: AppHandle) {
    notify(&app, "Claude ✓ fertig".into(), "Testmeldung von Agent Island".into());
}

#[tauri::command]
fn save_history(state: tauri::State<State>) {
    state.lock().unwrap().save_now = true;
}

#[tauri::command]
fn open_folder(path: String) {
    let _ = std::fs::create_dir_all(&path);
    let _ = std::process::Command::new("explorer").arg(path).spawn();
}

#[tauri::command]
fn open_settings(app: AppHandle, state: tauri::State<State>) {
    if let Some(p) = app.get_webview_window("panel") {
        let _ = p.hide();
    }
    state.lock().unwrap().panel_open = false;
    if let Some(w) = app.get_webview_window("settings") {
        let _ = w.show();
        let _ = w.unminimize();
        let _ = w.set_focus();
    }
}

#[tauri::command]
fn set_pill_width(width: f64, state: tauri::State<State>) {
    state.lock().unwrap().pill_width = width;
}

#[tauri::command]
fn set_panel_height(height: f64, app: AppHandle, state: tauri::State<State>) {
    let changed = {
        let mut s = state.lock().unwrap();
        let c = (s.panel_height - height).abs() > 1.0;
        s.panel_height = height;
        c && s.panel_open
    };
    if changed {
        place_panel(&app, state.inner());
    }
}

#[tauri::command]
fn toggle_panel(app: AppHandle, state: tauri::State<State>) {
    let panel = app.get_webview_window("panel").unwrap();
    let st = state.inner().clone();
    if st.lock().unwrap().panel_hidden_at.is_some_and(|t| t.elapsed() < Duration::from_millis(300)) {
        return; // the click on the pill just closed the panel
    }
    if panel.is_visible().unwrap_or(false) {
        let _ = panel.hide();
        st.lock().unwrap().panel_open = false;
    } else {
        place_panel(&app, &st);
        {
            let mut s = st.lock().unwrap();
            s.panel_open = true;
            s.limits_due = true;
        }
        let _ = panel.show();
        let _ = panel.set_focus();
    }
}

#[tauri::command]
fn hide_panel(app: AppHandle, state: tauri::State<State>) {
    if let Some(p) = app.get_webview_window("panel") {
        let _ = p.hide();
    }
    state.lock().unwrap().panel_open = false;
}

#[tauri::command]
fn quit(app: AppHandle, state: tauri::State<State>) {
    // save the history first, wait at most 3 s
    state.lock().unwrap().save_now = true;
    let st = state.inner().clone();
    std::thread::spawn(move || {
        let start = Instant::now();
        while !st.lock().unwrap().saved && start.elapsed() < Duration::from_secs(3) {
            std::thread::sleep(Duration::from_millis(50));
        }
        app.exit(0);
    });
}

fn main() {
    let state: State = Arc::new(Mutex::new(Shared { pill_width: 110.0, settings: Settings::load(), ..Default::default() }));
    tauri::Builder::default()
        .plugin(tauri_plugin_notification::init())
        .manage(state.clone())
        .invoke_handler(tauri::generate_handler![
            get_snapshot, get_settings, set_settings, save_history, test_notification, open_folder, open_settings,
            set_pill_width, set_panel_height, toggle_panel, hide_panel, quit
        ])
        .setup(move |app| {
            let h = app.handle().clone();
            let s = state.clone();
            if let Some(panel) = app.get_webview_window("panel") {
                let (s2, p2) = (s.clone(), panel.clone());
                panel.on_window_event(move |e| {
                    if let WindowEvent::Focused(false) = e {
                        let _ = p2.hide();
                        let mut st = s2.lock().unwrap();
                        st.panel_open = false;
                        st.panel_hidden_at = Some(Instant::now());
                    }
                });
            }
            if let Some(win) = app.get_webview_window("settings") {
                let w2 = win.clone();
                win.on_window_event(move |e| {
                    if let WindowEvent::CloseRequested { api, .. } = e {
                        api.prevent_close();
                        let _ = w2.hide();
                    }
                });
            }
            let (h1, s1) = (h.clone(), s.clone());
            std::thread::spawn(move || scan_loop(h1, s1));
            let s3 = s.clone();
            std::thread::spawn(move || limits_loop(s3));
            std::thread::spawn(move || taskbar_loop(h, s));
            Ok(())
        })
        .run(tauri::generate_context!())
        .expect("error while running Agent Island");
}
