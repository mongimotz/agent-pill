#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod agy;
mod autostart;
mod awake;
mod dictate;
mod gfx;
mod history;
mod host;
mod insert;
mod layout;
mod limits;
mod logos;
mod look;
mod mic;
mod panel;
mod pill;
mod prices;
mod providers;
#[cfg(feature = "screenshots")]
mod screenshots;
mod settings;
mod settings_view;
mod speech;
mod stats;
mod taskbar;
mod usage;

use chrono::{Local, NaiveDate};
use history::Days;
use host::{WarmUi, Win};
use look::*;
use pill::Seg;
use providers::{LimitSource, CLAUDE, CODEX, N, PROVIDERS};
use settings::Settings;
use stats::{Live, Prov, Snapshot};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};
use usage::{LimitWindow, Scanner, Turn, IDLE_TURN_MS};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::Threading::{GetCurrentThread, SetThreadPriority, THREAD_MODE_BACKGROUND_BEGIN, THREAD_MODE_BACKGROUND_END};
use windows::Win32::UI::WindowsAndMessaging::*;

const POLL: Duration = Duration::from_secs(2);
const SAVE_EVERY: Duration = Duration::from_secs(600);
const APP_ID: &str = "ch.mongimotz.agent-pill";

/// What the pill needs.
#[derive(Clone, Default)]
struct PillData {
    ready: bool,
    live: Vec<(u8, i64, u64, f64)>, // provider, started, written, cost
    limits: Vec<(u8, Vec<LimitWindow>, bool, i64)>, // provider, windows, cached, observed
    today_cost: f64,
}

#[derive(Clone, Copy, Default)]
struct PillRect {
    x: i32,
    y: i32,
    w: u32,
    h: u32,
    top: bool,
    screen: taskbar::Rect,
    taskbar: taskbar::Rect,
}

struct Shared {
    snapshot: Arc<Snapshot>,
    pill: PillData,
    pill_rect: Option<PillRect>,
    settings: Settings,
    settings_changed: bool,
    limits: [limits::PlanLimits; N],
    limits_refreshing: [bool; N],
    limits_failures: [u32; N],
    /// Whether a provider has had real activity since app launch (enables lazy limit checks).
    limits_activated: [bool; N],
    /// Last log activity timestamp (ms) per provider since boot.
    limits_last_active: [i64; N],
    /// Pending limit fetch request (true = manual/forced, bypasses activation & cooldown).
    limits_want: [Option<bool>; N],
    panel_open: bool,
    save_now: bool,
    saved: bool,
}

impl Default for Shared {
    fn default() -> Self {
        Shared {
            snapshot: Arc::new(Snapshot::default()),
            pill: PillData::default(),
            pill_rect: None,
            settings: Settings::default(),
            settings_changed: false,
            limits: std::array::from_fn(|_| limits::PlanLimits::default()),
            limits_refreshing: [false; N],
            limits_failures: [0; N],
            limits_activated: [false; N],
            limits_last_active: [0; N],
            limits_want: [None; N],
            panel_open: false,
            save_now: false,
            saved: false,
        }
    }
}

type State = Arc<Mutex<Shared>>;
type Wake = Arc<(Mutex<u64>, Condvar)>;

fn wake_limits(wake: &Wake) {
    let (m, cv) = &**wake;
    let mut g = m.lock().unwrap();
    *g = g.wrapping_add(1);
    cv.notify_all();
}

fn capitalize(s: &str) -> String {
    let mut c = s.chars();
    c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default()
}

// ---------------------------------------------------------------- pill content

fn limit_gauge(provider: u8, ws: &[LimitWindow], s: &Settings, live: bool, stale: bool, now: i64) -> Option<Seg> {
    let (primary, secondary) = pill_windows(ws, &s.limit_focus)?;
    let p_exp = is_expired(primary, now);
    let s_exp = secondary.is_some_and(|w| is_expired(w, now));
    Some(Seg::Gauge {
        provider,
        primary_pct: shown_pct(primary, s, now).round().clamp(0.0, 100.0) as u8,
        primary_warn: !p_exp && primary.used >= s.limit_at,
        secondary_pct: secondary.map(|w| shown_pct(w, s, now).round().clamp(0.0, 100.0) as u8),
        secondary_warn: secondary.is_some_and(|w| !s_exp && w.used >= s.limit_at),
        live,
        dimmed: stale || p_exp,
    })
}

fn pill_segments(s: &Settings, d: &PillData) -> Vec<Seg> {
    let now = now_ms();
    let (text, dim) = (pill::TEXT_RGB, pill::DIM_RGB);
    if !d.ready {
        return vec![Seg::Logo(CLAUDE)];
    }
    if s.pill_live && !d.live.is_empty() {
        let (p, started, written, cost) = d.live[0];
        let color = pill::provider_rgb(p);
        let limit = d
            .limits
            .iter()
            .find(|(q, _, _, _)| *q == p)
            .and_then(|(_, ws, cached, obs)| {
                let stale = *cached || (*obs > 0 && now - *obs > 15 * 60_000);
                limit_gauge(p, ws, s, true, stale, now)
            });
        let mut segs = match (s.pill_readout.as_str(), limit) {
            ("limit", Some(gauge)) => vec![gauge],
            ("tokens", _) => vec![Seg::Logo(p), Seg::Text(tokens(written), color)],
            ("cost", _) => vec![Seg::Logo(p), Seg::Text(money(cost), color)],
            _ => vec![Seg::Logo(p), Seg::Text(clock(now - started), color)],
        };
        if d.live.len() > 1 {
            segs.push(Seg::Small(format!("+{}", d.live.len() - 1), dim));
        }
        return segs;
    }
    match s.pill_idle.as_str() {
        "spend" => vec![Seg::Logo(CLAUDE), Seg::Text(money(d.today_cost), text), Seg::Small("today".into(), dim)],
        "limits" => {
            let mut segs = vec![];
            for (p, ws, cached, obs) in &d.limits {
                let stale = *cached || (*obs > 0 && now - *obs > 15 * 60_000);
                let Some(gauge) = limit_gauge(*p, ws, s, false, stale, now) else { continue };
                if !segs.is_empty() {
                    segs.push(Seg::Sep);
                }
                segs.push(gauge);
            }
            if segs.is_empty() { vec![Seg::Logo(CLAUDE)] } else { segs }
        }
        _ => vec![Seg::Logo(CLAUDE)],
    }
}

/// While dictation is active it takes the place of the normal content.
fn dictation_segments(s: dictate::Status) -> Option<Vec<Seg>> {
    use dictate::Status;
    match s {
        Status::Idle => None,
        Status::Listening(since) => Some(vec![Seg::Mic, Seg::Spectrum(mic::spectrum()), Seg::Text(clock(since.elapsed().as_millis() as i64), pill::TEXT_RGB)]),
        Status::Busy => Some(vec![Seg::Mic, Seg::Text("Transcribing…".into(), pill::TEXT_RGB)]),
        Status::Note { text, warn: false, .. } => Some(vec![Seg::Mic, Seg::Text(text, pill::TEXT_RGB)]),
        Status::Note { text, warn: true, .. } => Some(vec![Seg::Warn, Seg::Text(text, pill::WARN_RGB)]),
    }
}

// ---------------------------------------------------------------- notifications

/// Registers the app id with a name and icon, so Windows shows toasts as "Agent Pill".
fn register_app_id() {
    use windows::core::HSTRING;
    use windows::Win32::System::Registry::*;
    let dir = std::path::PathBuf::from(std::env::var("LOCALAPPDATA").unwrap_or_else(|_| ".".into())).join("agent-pill");
    let _ = std::fs::create_dir_all(&dir);
    let icon = dir.join("icon.png");
    let png: &[u8] = include_bytes!("../icons/icon.png");
    if std::fs::read(&icon).map_or(true, |old| old != png) {
        let _ = std::fs::write(&icon, png);
    }
    unsafe {
        let path = HSTRING::from(format!("Software\\Classes\\AppUserModelId\\{APP_ID}"));
        for (name, value) in [("DisplayName", "Agent Pill".to_string()), ("IconUri", icon.to_string_lossy().into_owned())] {
            let v: Vec<u16> = value.encode_utf16().chain([0]).collect();
            let _ = RegSetKeyValueW(HKEY_CURRENT_USER, &path, &HSTRING::from(name), REG_SZ.0, Some(v.as_ptr() as *const _), (v.len() * 2) as u32);
        }
        let _ = windows::Win32::UI::Shell::SetCurrentProcessExplicitAppUserModelID(&HSTRING::from(APP_ID));
    }
}

fn notify(title: String, body: String) {
    std::thread::spawn(move || {
        if let Err(e) = tauri_winrt_notification::Toast::new(APP_ID).title(&title).text1(&body).show() {
            eprintln!("toast: {e}");
        }
    });
}

// ---------------------------------------------------------------- history file

struct Hist {
    dir: String,
    own: Days,
    others: Days,
    devices: Vec<String>,
    loaded: Instant,
    saved_at: Option<String>,
    saved_once: bool,
    error: Option<String>,
    merged: Days,
}

impl Hist {
    fn load(dir: &str) -> Hist {
        let (own, others, devices) = history::load(dir);
        let merged = own.clone();
        Hist { dir: dir.into(), own, others, devices, loaded: Instant::now(), saved_at: None, saved_once: false, error: None, merged }
    }
    fn save(&mut self) {
        match history::save(&self.dir, &self.merged) {
            Ok(_) => {
                self.own = self.merged.clone();
                self.saved_once = true;
                self.saved_at = Some(Local::now().format("%H:%M").to_string());
                self.error = None;
            }
            Err(e) => self.error = Some(e),
        }
    }
}

fn add_days(into: &mut Days, from: &Days) {
    for (d, day) in from {
        let t = into.entry(d.clone()).or_default();
        for (k, a) in day {
            t.entry(k.clone()).or_default().add(a);
        }
    }
}

// ---------------------------------------------------------------- background threads

struct CachedStats {
    day: NaiveDate,
    today_cost: f64,
    used_recently: [bool; N],
    periods: [stats::Period; 4],
    activity: stats::Activity,
}

fn publish_initial_snapshot(state: &State, hist: &Hist, settings: &Settings, prices: &prices::Prices) {
    let today = Local::now().date_naive();
    let enabled = settings.providers;
    let mut all = hist.merged.clone();
    add_days(&mut all, &hist.others);
    let week_ago = (today - chrono::Duration::days(6)).to_string();
    let used_recently: [bool; N] = std::array::from_fn(|i| {
        all.range(week_ago.clone()..)
            .any(|(_, d)| d.iter().any(|((p, _, _), a)| stats::pid(p) == Some(i) && a.tokens() > 0))
    });
    let today_cost: f64 = stats::day_cost(all.get(&today.to_string()), &enabled).iter().sum();
    let periods = [
        stats::period(&all, Some(today), &enabled, stats::hourly_trend([[0.0; N]; 24], &enabled)),
        stats::period(&all, Some(today - chrono::Duration::days(6)), &enabled, stats::daily_trend(&all, 7, &enabled)),
        stats::period(&all, Some(today - chrono::Duration::days(29)), &enabled, stats::daily_trend(&all, 30, &enabled)),
        stats::period(&all, None, &enabled, stats::monthly_trend(&all, &enabled)),
    ];
    let activity = stats::activity(&all, &enabled);

    let (limits_arr, refreshing) = {
        let s = state.lock().unwrap();
        (s.limits.clone(), s.limits_refreshing)
    };
    let show: [bool; N] = std::array::from_fn(|i| enabled[i] && (!limits_arr[i].windows.is_empty() || used_recently[i]));
    let pill_data = PillData {
        ready: true,
        live: vec![],
        limits: settings
            .provider_order
            .iter()
            .map(|&i| i as usize)
            .filter(|&i| show[i] && !limits_arr[i].windows.is_empty())
            .map(|i| (i as u8, limits_arr[i].windows.clone(), limits_arr[i].cached, limits_arr[i].observed))
            .collect(),
        today_cost,
    };
    let snap = Snapshot {
        ready: true,
        providers: std::array::from_fn(|i| Prov {
            found: !limits_arr[i].windows.is_empty() || used_recently[i],
            enabled: enabled[i],
            show: show[i],
            reports_limits: PROVIDERS[i].reports_limits(),
            plan: capitalize(&limits_arr[i].plan),
            error: limits_arr[i].error.clone(),
            limits: limits_arr[i].windows.clone(),
            observed: limits_arr[i].observed,
            cached: limits_arr[i].cached,
            refreshing: refreshing[i],
        }),
        live: vec![],
        periods,
        activity,
        history: stats::HistInfo { saved_at: hist.saved_at.clone(), error: hist.error.clone(), devices: hist.devices.clone(), device: history::device() },
        prices_updated: prices.updated.clone(),
        prices_missing: prices.is_empty(),
    };
    let mut s = state.lock().unwrap();
    s.pill = pill_data;
    s.snapshot = Arc::new(snap);
}

fn scan_loop(state: State, wake: Wake) {
    let boot_ms = now_ms();
    let mut settings = state.lock().unwrap().settings.clone();
    // Instant local load on startup (no network stall, no CLI spawning)
    let local_prices = prices::Prices::load_local();
    let mut hist = Hist::load(&settings.history_dir);
    publish_initial_snapshot(&state, &hist, &settings, &local_prices);

    let mut sc = Scanner::new(local_prices);
    let mut next_price_check = Instant::now() + Duration::from_secs(60);
    let mut last_save = Instant::now();
    let mut was_working: HashMap<String, bool> = HashMap::new();
    let mut limit_alerted: HashSet<String> = HashSet::new();
    let mut budget_alerted: Option<NaiveDate> = None;
    let mut first = true;
    let mut hist_dirty = true;
    let mut cached: Option<CachedStats> = None;
    let mut last_codex_obs: i64 = 0;
    let mut last_snap_sig: Option<(
        Vec<(u8, i64, u64)>,
        Vec<(i64, bool, bool, Option<String>, usize)>,
        (Option<String>, Option<String>, usize),
        [bool; N],
    )> = None;

    loop {
        let mut settings_dirty = false;
        let changed = {
            let mut s = state.lock().unwrap();
            if std::mem::take(&mut s.settings_changed) { Some(s.settings.clone()) } else { None }
        };
        if let Some(new) = changed {
            if new.history_dir != settings.history_dir {
                hist = Hist::load(&new.history_dir);
                hist_dirty = true;
            }
            settings = new;
            settings_dirty = true;
        }
        // Defer price downloads out of startup; refresh once every 6h (cached 24h on disk)
        if Instant::now() >= next_price_check {
            next_price_check = Instant::now() + Duration::from_secs(6 * 3600);
            let p = prices::Prices::load(settings.price_updates);
            if p.fingerprint != sc.prices().fingerprint && !p.is_empty() {
                sc = Scanner::new(p);
                first = true;
                hist_dirty = true;
            }
        }

        // Run the initial historical log scan at background CPU/I/O priority so boot stays snappy.
        if first {
            unsafe {
                let _ = SetThreadPriority(GetCurrentThread(), THREAD_MODE_BACKGROUND_BEGIN);
            }
        }
        let outcome = sc.poll();
        if first {
            unsafe {
                let _ = SetThreadPriority(GetCurrentThread(), THREAD_MODE_BACKGROUND_END);
            }
        }
        let logs_changed = outcome.changed;
        awake::set_agents(sc.busy_until(), settings.awake_agents);
        let enabled = settings.providers;
        let now = now_ms();

        // Detect new harness activity after boot -> activate lazy limit fetching for that harness only.
        let mut wake_needed = false;
        {
            let mut s = state.lock().unwrap();
            for i in 0..N {
                if PROVIDERS[i].limits == LimitSource::Cli && enabled[i] && outcome.latest_ts[i] > boot_ms {
                    let newly_activated = !s.limits_activated[i];
                    s.limits_activated[i] = true;
                    s.limits_last_active[i] = s.limits_last_active[i].max(outcome.latest_ts[i]);
                    if newly_activated {
                        s.limits_want[i].get_or_insert(false);
                        wake_needed = true;
                    }
                }
            }
        }

        // Persist Codex CLI rate limits whenever newer limits appear in its logs.
        if sc.codex_limits.observed > last_codex_obs && !sc.codex_limits.windows.is_empty() {
            last_codex_obs = sc.codex_limits.observed;
            let mut s = state.lock().unwrap();
            if sc.codex_limits.observed > s.limits[CODEX as usize].observed {
                s.limits[CODEX as usize] = limits::PlanLimits {
                    windows: sc.codex_limits.windows.clone(),
                    plan: sc.codex_limits.plan.clone(),
                    observed: sc.codex_limits.observed,
                    error: None,
                    cached: sc.codex_limits.observed < boot_ms,
                };
                limits::save_cache(&s.limits);
            }
        }

        // Finished turns
        if logs_changed || first {
            let mut finished_cli = [false; N];
            for t in sc.all_turns() {
                let before = was_working.insert(t.key.clone(), t.working).unwrap_or(false);
                if !first && before && !t.working {
                    let pi = t.provider as usize;
                    if PROVIDERS[pi].limits == LimitSource::Cli {
                        finished_cli[pi] = true;
                    }
                    if settings.finish_alert && enabled[pi] && t.turn_end - t.turn_start >= settings.finish_min_s * 1000 {
                        let secs = (t.turn_end - t.turn_start) / 1000;
                        notify(format!("{} ✓ done", provider_name(t.provider)), format!("{} — after {}:{:02}", t.project, secs / 60, secs % 60));
                    }
                }
            }
            if finished_cli.iter().any(|&b| b) {
                let mut s = state.lock().unwrap();
                for (i, &done) in finished_cli.iter().enumerate() {
                    if done && enabled[i] {
                        s.limits_activated[i] = true;
                        s.limits_last_active[i] = s.limits_last_active[i].max(now);
                        s.limits_want[i].get_or_insert(false);
                        wake_needed = true;
                    }
                }
            }
            if was_working.len() > 2 * sc.turns.len() + 64 {
                let keys: HashSet<&String> = sc.all_turns().map(|t| &t.key).collect();
                was_working.retain(|k, _| keys.contains(k));
            }
        }
        if wake_needed {
            wake_limits(&wake);
        }

        if logs_changed || first {
            hist.merged = history::merge(&hist.own, &sc.days());
            hist_dirty = true;
        }

        // periodic save and reload of other devices' history files
        let mut others_reloaded = false;
        let save_now = std::mem::take(&mut state.lock().unwrap().save_now);
        let save_due = last_save.elapsed() >= SAVE_EVERY;
        if save_now || (!hist.saved_once && hist.error.is_none()) || (save_due && hist_dirty) {
            hist.save();
            hist_dirty = false;
            last_save = Instant::now();
            if save_now {
                state.lock().unwrap().saved = true;
            }
        } else if save_due {
            last_save = Instant::now();
        }
        if save_now || hist.loaded.elapsed() >= SAVE_EVERY {
            let (_, others, devices) = history::load(&hist.dir);
            hist.others = others;
            hist.devices = devices;
            hist.loaded = Instant::now();
            others_reloaded = true;
        }

        let today = Local::now().date_naive();
        let stats_dirty = first || logs_changed || settings_dirty || others_reloaded || cached.as_ref().is_none_or(|c| c.day != today);
        if stats_dirty {
            let mut all = hist.merged.clone();
            add_days(&mut all, &hist.others);
            let week_ago = (today - chrono::Duration::days(6)).to_string();
            let used_recently = std::array::from_fn(|i| {
                all.range(week_ago.clone()..)
                    .any(|(_, d)| d.iter().any(|((p, _, _), a)| stats::pid(p) == Some(i) && a.tokens() > 0))
            });
            let today_cost: f64 = stats::day_cost(all.get(&today.to_string()), &enabled).iter().sum();
            cached = Some(CachedStats {
                day: today,
                today_cost,
                used_recently,
                periods: [
                    stats::period(&all, Some(today), &enabled, stats::hourly_trend(sc.hours_today(), &enabled)),
                    stats::period(&all, Some(today - chrono::Duration::days(6)), &enabled, stats::daily_trend(&all, 7, &enabled)),
                    stats::period(&all, Some(today - chrono::Duration::days(29)), &enabled, stats::daily_trend(&all, 30, &enabled)),
                    stats::period(&all, None, &enabled, stats::monthly_trend(&all, &enabled)),
                ],
                activity: stats::activity(&all, &enabled),
            });
        }
        let st = cached.as_ref().unwrap();
        if settings.budget > 0.0 && st.today_cost >= settings.budget && budget_alerted != Some(today) {
            budget_alerted = Some(today);
            notify("Daily budget reached".into(), format!("API value today: ${:.2}", st.today_cost));
        }

        // limits
        let (limits_arr, refreshing) = {
            let s = state.lock().unwrap();
            (s.limits.clone(), s.limits_refreshing)
        };

        // live turns
        let mut live: Vec<&Turn> =
            sc.all_turns().filter(|t| t.working && now - t.last_write < IDLE_TURN_MS && enabled[t.provider as usize]).collect();
        live.sort_by_key(|t| t.turn_start);

        let limits_sig: Vec<(i64, bool, bool, Option<String>, usize)> = (0..N)
            .map(|i| (limits_arr[i].observed, limits_arr[i].cached, refreshing[i], limits_arr[i].error.clone(), limits_arr[i].windows.len()))
            .collect();
        let snap_sig = (
            live.iter().map(|t| (t.provider, t.turn_start, t.written)).collect::<Vec<_>>(),
            limits_sig,
            (hist.saved_at.clone(), hist.error.clone(), hist.devices.len()),
            sc.found,
        );
        first = false;
        if !stats_dirty && last_snap_sig.as_ref() == Some(&snap_sig) {
            std::thread::sleep(POLL);
            continue;
        }
        last_snap_sig = Some(snap_sig);

        // Only fire limit alert toasts on freshly observed (non-cached, non-expired) data.
        if settings.limit_alert {
            for i in 0..N {
                if !enabled[i] || limits_arr[i].cached {
                    continue;
                }
                for w in &limits_arr[i].windows {
                    if is_expired(w, now) {
                        continue;
                    }
                    let key = format!("{i}|{}|{}|{}", w.group.unwrap_or(""), w.label, w.resets_at.unwrap_or(0) / 3_600_000);
                    if w.used >= settings.limit_at && limit_alerted.insert(key) {
                        notify(format!("{} ⚠ Limit", provider_name(i as u8)), format!("{} at {:.0}%", card_tag(w), w.used));
                    }
                }
            }
        }

        // smart choice: a provider shows when it has limits, worked in the last 7 days, or works now
        let show: [bool; N] = std::array::from_fn(|i| {
            enabled[i] && (!limits_arr[i].windows.is_empty() || st.used_recently[i] || live.iter().any(|t| t.provider as usize == i))
        });

        let pill_data = PillData {
            ready: true,
            live: live.iter().map(|t| (t.provider, t.turn_start, t.written, t.cost)).collect(),
            limits: settings
                .provider_order
                .iter()
                .map(|&i| i as usize)
                .filter(|&i| show[i] && !limits_arr[i].windows.is_empty())
                .map(|i| (i as u8, limits_arr[i].windows.clone(), limits_arr[i].cached, limits_arr[i].observed))
                .collect(),
            today_cost: st.today_cost,
        };

        let snap = Snapshot {
            ready: true,
            providers: std::array::from_fn(|i| Prov {
                found: sc.found[i],
                enabled: enabled[i],
                show: show[i],
                reports_limits: PROVIDERS[i].reports_limits(),
                plan: capitalize(&limits_arr[i].plan),
                error: limits_arr[i].error.clone(),
                limits: limits_arr[i].windows.clone(),
                observed: limits_arr[i].observed,
                cached: limits_arr[i].cached,
                refreshing: refreshing[i],
            }),
            live: live
                .iter()
                .map(|t| Live {
                    provider: t.provider,
                    project: t.project.clone(),
                    model: usage::pretty_model(&t.model),
                    started: t.turn_start,
                    written: t.written,
                    cost: t.cost,
                })
                .collect(),
            periods: st.periods.clone(),
            activity: st.activity.clone(),
            history: stats::HistInfo { saved_at: hist.saved_at.clone(), error: hist.error.clone(), devices: hist.devices.clone(), device: history::device() },
            prices_updated: sc.prices().updated.clone(),
            prices_missing: sc.prices().is_empty(),
        };
        {
            let mut s = state.lock().unwrap();
            s.pill = pill_data;
            s.snapshot = Arc::new(snap);
        }
        std::thread::sleep(POLL);
    }
}

/// Single lazy limits coordinator: never spawns any CLI on startup or while idle.
/// Only runs a provider's CLI after that provider becomes active in this session
/// (or on explicit manual refresh), with at most one in-flight fetch per provider.
fn limits_worker_loop(state: State, wake: Wake) {
    let mut last_fetch: [Option<Instant>; N] = [None; N];
    const ACTIVE_WINDOW_MS: i64 = 30 * 60_000;
    const TURN_COOLDOWN: Duration = Duration::from_secs(90);
    const ACTIVE_POLL: Duration = Duration::from_secs(600);

    loop {
        let now = now_ms();
        let mut to_spawn: Vec<u8> = Vec::new();
        {
            let mut s = state.lock().unwrap();
            for i in 0..N {
                if PROVIDERS[i].limits != LimitSource::Cli || !s.settings.providers[i] || s.limits_refreshing[i] {
                    continue;
                }
                let want = s.limits_want[i];
                let forced = want == Some(true);
                let triggered = want.is_some();
                let active_recently = s.limits_activated[i] && (now - s.limits_last_active[i] < ACTIVE_WINDOW_MS);
                let fails = s.limits_failures[i];
                let backoff = if fails > 0 {
                    Duration::from_secs(300 * (1u64 << fails.min(3)))
                } else {
                    ACTIVE_POLL
                };
                let min_gap = if fails > 0 { backoff } else { TURN_COOLDOWN };
                let periodic_due = active_recently && last_fetch[i].map_or(true, |t| t.elapsed() >= backoff);
                let trigger_due = triggered && last_fetch[i].map_or(true, |t| t.elapsed() >= min_gap);

                if forced || trigger_due || periodic_due {
                    s.limits_want[i] = None;
                    s.limits_refreshing[i] = true;
                    last_fetch[i] = Some(Instant::now());
                    to_spawn.push(i as u8);
                }
            }
        }

        for p in to_spawn {
            let st = state.clone();
            let wk = wake.clone();
            std::thread::spawn(move || {
                let res = limits::fetch_provider(p);
                {
                    let mut s = st.lock().unwrap();
                    s.limits_refreshing[p as usize] = false;
                    if let Some(res) = res {
                        match res {
                            Ok(l) => {
                                s.limits_failures[p as usize] = 0;
                                s.limits[p as usize] = l;
                                limits::save_cache(&s.limits);
                            }
                            Err(e) => {
                                s.limits_failures[p as usize] = s.limits_failures[p as usize].saturating_add(1).min(4);
                                s.limits[p as usize].error = Some(e);
                            }
                        }
                    }
                }
                wake_limits(&wk);
            });
        }

        let (m, cv) = &*wake;
        let g = m.lock().unwrap();
        let _ = cv.wait_timeout(g, Duration::from_secs(15));
    }
}

// ---------------------------------------------------------------- UI thread

struct App {
    state: State,
    wake: Wake,
    panel: Option<(Win, panel::PanelView)>,
    settings: Option<(Win, settings_view::SettingsView)>,
    panel_warm: Option<WarmUi>,
    settings_warm: Option<WarmUi>,
    panel_closed_at: Option<Instant>,
}

thread_local! {
    static APP: RefCell<Option<App>> = const { RefCell::new(None) };
}

enum Do {
    Panel(panel::Action),
    Settings(settings_view::Action),
    ClosePanel,
    CloseSettings,
}

fn with_app<R>(f: impl FnOnce(&mut App) -> R) -> Option<R> {
    APP.with(|a| a.try_borrow_mut().ok().and_then(|mut a| a.as_mut().map(f)))
}

fn save_settings(state: &State, s: Settings) {
    let _ = s.save();
    dictate::configure(&s);
    let mut sh = state.lock().unwrap();
    sh.settings = s;
    sh.settings_changed = true;
}

/// Pixel rect for the panel next to the pill, for a panel `h` pixels high.
fn panel_place(state: &State, w: u32, h: u32, ppp: f32) -> (i32, i32) {
    let Some(p) = state.lock().unwrap().pill_rect else { return (100, 100) };
    let w = w as i32;
    let gap = (10.0 * ppp) as i32;
    if p.top {
        let x = (p.x + p.w as i32 / 2 - w / 2).clamp(p.screen.left + gap, p.screen.right - w - gap);
        (x, p.y + p.h as i32 + gap)
    } else {
        let top = p.y.min(p.taskbar.top);
        let x = (p.x + p.w as i32 - w).max(p.screen.left + gap);
        (x, (top - h as i32 - gap).max(p.screen.top + gap))
    }
}

/// Room for the panel in points.
fn panel_room(state: &State, ppp: f32) -> f32 {
    let Some(p) = state.lock().unwrap().pill_rect else { return 700.0 };
    let px = if p.top {
        let bottom = if p.taskbar.top >= p.screen.bottom - 4 { p.screen.bottom } else { p.taskbar.top };
        bottom - p.y - p.h as i32 - (30.0 * ppp) as i32
    } else {
        p.y.min(p.taskbar.top) - p.screen.top - (30.0 * ppp) as i32
    };
    (px as f32 / ppp).max(200.0)
}

impl App {
    fn trigger_manual_refresh(&self, target: Option<u8>) {
        {
            let mut s = self.state.lock().unwrap();
            for i in 0..N {
                if PROVIDERS[i].limits == LimitSource::Cli
                    && s.settings.providers[i]
                    && !s.limits_refreshing[i]
                    && target.map_or(true, |t| t as usize == i)
                {
                    s.limits_want[i] = Some(true);
                }
            }
        }
        wake_limits(&self.wake);
    }

    fn toggle_panel(&mut self) -> Option<HWND> {
        if self.panel.is_some() {
            self.close_panel();
            return None;
        }
        if self.panel_closed_at.is_some_and(|t| t.elapsed() < Duration::from_millis(300)) {
            return None;
        }
        let warm = self.panel_warm.take();
        let Some(mut win) = Win::new(true, "Agent Pill", panel::WIDTH, 100.0, None, warm) else { return None };
        win.w = (panel::WIDTH * win.ppp).round() as u32;
        win.h = (panel_room(&self.state, win.ppp) * win.ppp) as u32;
        self.state.lock().unwrap().panel_open = true;
        let hwnd = win.hwnd;
        self.panel = Some((win, panel::PanelView::default()));
        self.frame_panel();
        if let Some((w, _)) = &self.panel {
            schedule(w);
        }
        Some(hwnd)
    }

    fn close_panel(&mut self) {
        if let Some((w, _)) = self.panel.take() {
            self.panel_warm = Some(w.destroy_into_warm());
            self.panel_closed_at = Some(Instant::now());
        }
        self.state.lock().unwrap().panel_open = false;
    }

    fn open_settings(&mut self) -> Option<(HWND, bool)> {
        self.close_panel();
        if let Some((w, _)) = &self.settings {
            return Some((w.hwnd, true));
        }
        let warm = self.settings_warm.take();
        let Some(win) = Win::new(false, "Agent Pill – Settings", 760.0, 860.0, None, warm) else { return None };
        settings_view::style(&win.ctx);
        let s = self.state.lock().unwrap().settings.clone();
        let hwnd = win.hwnd;
        self.settings = Some((win, settings_view::SettingsView::new(s)));
        self.frame_settings();
        if let Some((w, _)) = &self.settings {
            schedule(w);
        }
        Some((hwnd, false))
    }

    fn frame_panel(&mut self) -> Vec<Do> {
        let mut out = vec![];
        let state = self.state.clone();
        let (snap, settings) = {
            let s = state.lock().unwrap();
            (s.snapshot.clone(), s.settings.clone())
        };
        let Some((win, view)) = self.panel.as_mut() else { return out };
        let room = panel_room(&state, win.ppp);
        win.h = (room * win.ppp) as u32;
        let (pw, ppp) = (win.w, win.ppp);
        let mut actions = vec![];
        view.awake = awake::state();
        view.dictation = (settings.dictate && speech::ready(&settings.dictate_engine, &settings.dictate_model)).then_some(settings.dictate_paused);
        win.frame(
            |ui| view.ui(ui, &snap, &settings, room, &mut actions),
            |h| panel_place(&state, pw, h, ppp),
        );
        out.extend(actions.into_iter().map(Do::Panel));
        out
    }

    fn frame_settings(&mut self) -> Vec<Do> {
        let snap = self.state.lock().unwrap().snapshot.clone();
        let Some((win, view)) = self.settings.as_mut() else { return vec![] };
        let mut actions = vec![];
        view.dictation = dictate::view(&view.s);
        win.frame(
            |ui| {
                view.ui(ui, &snap, &mut actions);
                0.0
            },
            |_| (0, 0),
        );
        actions.into_iter().map(Do::Settings).collect()
    }

    fn perform(&mut self, d: Do) -> Option<(HWND, bool)> {
        match d {
            Do::Panel(panel::Action::Period(p)) => {
                let mut s = self.state.lock().unwrap().settings.clone();
                s.period = p;
                save_settings(&self.state, s.clone());
                if let Some((_, v)) = self.settings.as_mut() {
                    v.s = s;
                }
            }
            Do::Panel(panel::Action::PauseDictation(paused)) => {
                let mut s = self.state.lock().unwrap().settings.clone();
                s.dictate_paused = paused;
                save_settings(&self.state, s);
                if let Some((_, v)) = self.settings.as_mut() {
                    v.s.dictate_paused = paused;
                }
                if let Some((w, _)) = self.panel.as_mut() {
                    w.want_frame();
                    schedule(w);
                }
            }
            Do::Panel(panel::Action::Awake(a)) => {
                match a {
                    panel::Awake::Off => awake::stop(),
                    panel::Awake::Keep(minutes) => awake::keep(minutes),
                }
                if let Some((w, _)) = self.panel.as_mut() {
                    w.want_frame();
                    schedule(w);
                }
            }
            Do::Panel(panel::Action::ScreensOff) => {
                self.close_panel();
                awake::screens_off();
            }
            Do::Panel(panel::Action::GoToBed) => {
                self.close_panel();
                awake::go_to_bed();
            }
            Do::Panel(panel::Action::RefreshLimits(p)) | Do::Settings(settings_view::Action::RefreshLimits(p)) => {
                self.trigger_manual_refresh(p);
            }
            Do::Panel(panel::Action::Settings) => return self.open_settings(),
            Do::Panel(panel::Action::SaveHistory) | Do::Settings(settings_view::Action::SaveHistory) => self.state.lock().unwrap().save_now = true,
            Do::Panel(panel::Action::Quit) => quit(&self.state),
            Do::Panel(panel::Action::Close) | Do::ClosePanel => self.close_panel(),
            Do::Settings(settings_view::Action::Save(s)) => save_settings(&self.state, s),
            Do::Settings(settings_view::Action::TestNote) => notify("Claude Code ✓ done".into(), "Test notification from Agent Pill".into()),
            Do::Settings(settings_view::Action::OpenFolder(p)) => {
                let _ = std::fs::create_dir_all(&p);
                let _ = std::process::Command::new("explorer").arg(p).spawn();
            }
            Do::Settings(settings_view::Action::DictationDownload) => {
                let s = self.state.lock().unwrap().settings.clone();
                let state = self.state.clone();
                speech::download(&s.dictate_engine, &s.dictate_model, move || {
                    let s = state.lock().unwrap().settings.clone();
                    dictate::configure(&s);
                });
            }
            Do::Settings(settings_view::Action::DictationCancel) => speech::cancel_download(),
            Do::Settings(settings_view::Action::DictationRemove) => {
                let s = self.state.lock().unwrap().settings.clone();
                dictate::remove_files(&s);
            }
            Do::Settings(settings_view::Action::Close) | Do::CloseSettings => {
                if let Some((w, _)) = self.settings.take() {
                    self.settings_warm = Some(w.destroy_into_warm());
                }
            }
        }
        None
    }

    fn win_mut(&mut self, hwnd: HWND) -> Option<&mut Win> {
        if let Some((w, _)) = self.panel.as_mut().filter(|(w, _)| w.hwnd == hwnd) {
            return Some(w);
        }
        self.settings.as_mut().filter(|(w, _)| w.hwnd == hwnd).map(|(w, _)| w)
    }

    fn pump(&mut self, hwnd: HWND) -> Vec<Do> {
        let is_panel = self.panel.as_ref().is_some_and(|(w, _)| w.hwnd == hwnd);
        let Some(w) = self.win_mut(hwnd) else { return vec![] };
        if w.due.is_some_and(|d| d > Instant::now()) {
            schedule(w);
            return vec![];
        }
        let out = if is_panel { self.frame_panel() } else { self.frame_settings() };
        if let Some(w) = self.win_mut(hwnd) {
            schedule(w);
        }
        out
    }
}

fn schedule(w: &Win) {
    unsafe {
        match w.due {
            Some(d) => {
                let ms = d.saturating_duration_since(Instant::now()).as_millis().clamp(1, 60_000) as u32;
                SetTimer(Some(w.hwnd), 1, ms, None);
            }
            None => {
                let _ = KillTimer(Some(w.hwnd), 1);
            }
        }
    }
}

fn show_window_focus(hwnd: HWND, restore: bool) {
    unsafe {
        let _ = ShowWindow(hwnd, if restore { SW_RESTORE } else { SW_SHOW });
        let _ = SetForegroundWindow(hwnd);
    }
}

fn run(actions: Vec<Do>) {
    for a in actions {
        if let Some((hwnd, restore)) = with_app(|app| app.perform(a)).flatten() {
            show_window_focus(hwnd, restore);
        }
    }
}

unsafe extern "system" fn window_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let result = with_app(|app| -> Option<(LRESULT, Vec<Do>)> {
        let is_panel = app.panel.as_ref().is_some_and(|(w, _)| w.hwnd == hwnd);
        let w = app.win_mut(hwnd)?;
        match msg {
            WM_TIMER => Some((LRESULT(0), app.pump(hwnd))),
            WM_PAINT => {
                w.paint_again();
                Some((LRESULT(0), vec![]))
            }
            WM_ERASEBKGND => Some((LRESULT(1), vec![])),
            WM_CLOSE => Some((LRESULT(0), vec![if is_panel { Do::ClosePanel } else { Do::CloseSettings }])),
            WM_ACTIVATE if is_panel && (wp.0 & 0xffff) as u32 == WA_INACTIVE => Some((LRESULT(0), vec![Do::ClosePanel])),
            WM_MOUSEACTIVATE if is_panel => Some((LRESULT(MA_ACTIVATE as isize), vec![])),
            WM_DPICHANGED if !is_panel => {
                w.ppp = ((wp.0 & 0xffff) as f32 / 96.0).max(0.5);
                let r = unsafe { &*(lp.0 as *const windows::Win32::Foundation::RECT) };
                unsafe {
                    let _ = SetWindowPos(hwnd, None, r.left, r.top, r.right - r.left, r.bottom - r.top, SWP_NOZORDER | SWP_NOACTIVATE);
                }
                w.client_size();
                w.want_frame();
                schedule(w);
                Some((LRESULT(0), vec![]))
            }
            _ => {
                let (used, immediate) = w.input(msg, wp, lp);
                if used {
                    if immediate && w.due.is_some_and(|d| d <= Instant::now()) {
                        let acts = app.pump(hwnd);
                        return Some((LRESULT(if msg == WM_SETCURSOR { 1 } else { 0 }), acts));
                    }
                    if let Some(w) = app.win_mut(hwnd) {
                        schedule(w);
                    }
                    Some((LRESULT(if msg == WM_SETCURSOR { 1 } else { 0 }), vec![]))
                } else {
                    None
                }
            }
        }
    })
    .flatten();
    match result {
        Some((r, acts)) => {
            run(acts);
            r
        }
        None => unsafe { DefWindowProcW(hwnd, msg, wp, lp) },
    }
}

// ---------------------------------------------------------------- pill host

struct PillHost {
    state: State,
}

impl pill::Host for PillHost {
    fn segments(&self) -> Vec<Seg> {
        let s = self.state.lock().unwrap();
        let mut segs = dictation_segments(dictate::status()).unwrap_or_else(|| pill_segments(&s.settings, &s.pill));
        if awake::state().active() {
            segs.push(Seg::Awake);
        }
        segs
    }

    fn place(&self, w: u32, scale: f64) -> Option<(i32, i32, u32)> {
        let (_, tb, tray) = taskbar::taskbar()?;
        let screen = taskbar::primary_screen();
        let (pos, when_hidden) = {
            let s = self.state.lock().unwrap();
            let dictating = s.settings.pill_when_dictating && dictate::status() != dictate::Status::Idle;
            (s.settings.pill_pos.clone(), s.settings.pill_when_hidden || dictating)
        };
        let tb_h = tb.bottom - tb.top;
        let h = ((tb_h as f64) - 12.0 * scale).clamp(20.0, 36.0 * scale) as u32;
        let margin = (10.0 * scale) as i32;
        let (x, y, top) = match pos.as_str() {
            "top-left" => (screen.left + margin, screen.top + margin, true),
            "top-center" => (screen.left + (screen.right - screen.left - w as i32) / 2, screen.top + margin, true),
            "top-right" => (screen.right - w as i32 - margin, screen.top + margin, true),
            _ => {
                let right = tray.map(|r| r.left).unwrap_or(tb.right - (260.0 * scale) as i32);
                let y = (tb.top + (tb_h - h as i32) / 2).min(screen.bottom - h as i32 - (6.0 * scale) as i32);
                (right - w as i32 - (8.0 * scale) as i32, y, false)
            }
        };
        let taskbar_hidden = !top && tb.top >= screen.bottom - (4.0 * scale) as i32;
        self.state.lock().unwrap().pill_rect = Some(PillRect { x, y, w, h, top, screen, taskbar: tb });
        if taskbar::fullscreen_app(screen) || (taskbar_hidden && !when_hidden) {
            return None;
        }
        Some((x, y, h))
    }

    fn owner(&self) -> isize {
        taskbar::taskbar().map(|t| t.0).unwrap_or(0)
    }

    fn click(&self) {
        if let Some(hwnd) = with_app(|app| app.toggle_panel()).flatten() {
            show_window_focus(hwnd, false);
        }
    }

    fn right_click(&self) {
        if let Some((hwnd, restore)) = with_app(|app| app.open_settings()).flatten() {
            show_window_focus(hwnd, restore);
        }
    }
}

fn quit(state: &State) {
    state.lock().unwrap().save_now = true;
    let start = Instant::now();
    while !state.lock().unwrap().saved && start.elapsed() < Duration::from_secs(3) {
        std::thread::sleep(Duration::from_millis(50));
    }
    unsafe { PostQuitMessage(0) };
}

fn main() {
    #[cfg(feature = "screenshots")]
    let args: Vec<String> = std::env::args().collect();
    #[cfg(feature = "screenshots")]
    if args.get(1).is_some_and(|a| a == "--screenshots") {
        if let Err(e) = screenshots::run(args.get(2).map_or("docs", |d| d.as_str())) {
            eprintln!("screenshots: {e}");
            std::process::exit(1);
        }
        return;
    }
    let _instance = unsafe {
        let h = windows::Win32::System::Threading::CreateMutexW(
            None,
            false,
            windows::core::w!("Local\\ch.mongimotz.agent-pill"),
        );
        if windows::Win32::Foundation::GetLastError() == windows::Win32::Foundation::ERROR_ALREADY_EXISTS {
            return;
        }
        h
    };
    unsafe {
        let _ = windows::Win32::UI::HiDpi::SetProcessDpiAwarenessContext(windows::Win32::UI::HiDpi::DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
    register_app_id();
    if autostart::enabled() {
        let _ = autostart::set(true);
    }
    let state: State = Arc::new(Mutex::new(Shared {
        settings: Settings::load(),
        limits: limits::load_cache(),
        ..Default::default()
    }));
    let wake: Wake = Arc::new((Mutex::new(0), Condvar::new()));

    let s1 = state.clone();
    let w1 = wake.clone();
    std::thread::spawn(move || scan_loop(s1, w1));
    let s2 = state.clone();
    let w2 = wake.clone();
    std::thread::spawn(move || limits_worker_loop(s2, w2));

    awake::start();
    let s = state.lock().unwrap().settings.clone();
    dictate::configure(&s);
    host::register(Some(window_proc));
    APP.with(|a| {
        *a.borrow_mut() = Some(App {
            state: state.clone(),
            wake,
            panel: None,
            settings: None,
            panel_warm: None,
            settings_warm: None,
            panel_closed_at: None,
        })
    });
    if pill::create(Box::new(PillHost { state })).is_none() {
        return;
    }
    unsafe {
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}
