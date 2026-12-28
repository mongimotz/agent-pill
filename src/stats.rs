//! Numbers for the panel: periods, trend bars, activity grid.

use crate::history::{Agg, Day, Days};
use crate::providers::{self, N};
use crate::usage::LimitWindow;
use chrono::{Datelike, Local, NaiveDate};
use std::collections::HashMap;

pub const PERIODS: [(&str, &str); 4] = [("today", "Today"), ("week", "7 days"), ("month", "30 days"), ("all", "All time")];

pub fn period_index(id: &str) -> usize {
    PERIODS.iter().position(|(k, _)| *k == id).unwrap_or(0)
}

#[derive(Clone, Default)]
pub struct Prov {
    pub found: bool,
    pub enabled: bool,
    pub show: bool,
    pub reports_limits: bool,
    pub plan: String,
    pub error: Option<String>,
    pub limits: Vec<LimitWindow>,
    pub observed: i64,
    /// True when showing persisted cached limits before a fresh fetch this session.
    pub cached: bool,
    pub refreshing: bool,
}

#[derive(Clone, Default)]
pub struct Live {
    pub provider: u8,
    pub project: String,
    pub model: String,
    pub started: i64,
    pub written: u64,
    pub cost: f64,
}

#[derive(Clone, Default)]
pub struct Row {
    pub name: String,
    pub provider: Option<u8>,
    pub cost: f64,
}

#[derive(Clone, Default)]
pub struct Trend {
    pub bars: Vec<[f64; N]>,
    pub labels: Vec<String>,
}

#[derive(Clone, Default)]
pub struct Period {
    pub cost: f64,
    pub tokens: u64,
    pub cache_pct: f64,
    pub by: [f64; N],
    pub trend: Trend,
    pub models: Vec<Row>,
    pub projects: Vec<Row>,
}

#[derive(Clone, Default)]
pub struct Activity {
    pub days: Vec<f64>,
    pub first_day: NaiveDate,
    pub total: f64,
    pub active_days: usize,
    pub busiest_day: NaiveDate,
    pub busiest_cost: f64,
    pub streak: usize,
    pub all_total: f64,
    pub since: Option<NaiveDate>,
}

#[derive(Clone, Default)]
pub struct HistInfo {
    pub saved_at: Option<String>,
    pub error: Option<String>,
    pub devices: Vec<String>,
    pub device: String,
}

#[derive(Clone, Default)]
pub struct Snapshot {
    pub ready: bool,
    pub providers: [Prov; N],
    pub live: Vec<Live>,
    pub periods: [Period; 4],
    pub activity: Activity,
    pub history: HistInfo,
    pub prices_updated: String,
    pub prices_missing: bool,
}

pub fn pid(p: &str) -> Option<usize> {
    providers::by_id(p)
}

fn date(s: &str) -> Option<NaiveDate> {
    NaiveDate::parse_from_str(s, "%Y-%m-%d").ok()
}

pub fn day_cost(day: Option<&Day>, enabled: &[bool; N]) -> [f64; N] {
    let mut out = [0f64; N];
    for ((p, _, _), a) in day.into_iter().flatten() {
        let Some(i) = pid(p) else { continue };
        if enabled[i] {
            out[i] += a.cost;
        }
    }
    out
}

pub fn period(days: &Days, from: Option<NaiveDate>, enabled: &[bool; N], trend: Trend) -> Period {
    let mut p = Period { trend, ..Default::default() };
    let mut cached = 0u64;
    let mut models: HashMap<(String, usize), Agg> = HashMap::new();
    let mut projects: HashMap<String, Agg> = HashMap::new();
    for (d, day) in days {
        if from.is_some_and(|f| date(d).map_or(true, |x| x < f)) {
            continue;
        }
        for ((prov, m, j), a) in day {
            let Some(i) = pid(prov) else { continue };
            if !enabled[i] {
                continue;
            }
            p.cost += a.cost;
            p.tokens += a.tokens();
            cached += a.cache_read;
            p.by[i] += a.cost;
            models.entry((m.clone(), i)).or_default().add(a);
            if !j.is_empty() {
                projects.entry(j.clone()).or_default().add(a);
            }
        }
    }
    p.cache_pct = if p.tokens > 0 { cached as f64 / p.tokens as f64 * 100.0 } else { 0.0 };
    let top = |mut v: Vec<(Row, Agg)>| -> Vec<Row> {
        v.sort_by(|a, b| b.1.cost.total_cmp(&a.1.cost).then(b.1.tokens().cmp(&a.1.tokens())));
        v.into_iter().take(10).map(|(mut r, a)| {
            r.cost = a.cost;
            r
        }).collect()
    };
    p.models = top(models.into_iter().map(|((m, i), a)| (Row { name: m, provider: Some(i as u8), cost: 0.0 }, a)).collect());
    p.projects = top(projects.into_iter().map(|(j, a)| (Row { name: j, provider: None, cost: 0.0 }, a)).collect());
    p
}

const WD: [&str; 7] = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];
const MON: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];

pub fn hourly_trend(hours: [[f64; N]; 24], enabled: &[bool; N]) -> Trend {
    let bars = hours.iter().map(|h| std::array::from_fn(|i| if enabled[i] { h[i] } else { 0.0 })).collect();
    Trend { bars, labels: (0..24).map(|h| format!("{h:02}:00")).collect() }
}

pub fn daily_trend(days: &Days, n: i64, enabled: &[bool; N]) -> Trend {
    let today = Local::now().date_naive();
    let mut t = Trend::default();
    for k in (0..n).rev() {
        let d = today - chrono::Duration::days(k);
        t.bars.push(day_cost(days.get(&d.to_string()), enabled));
        t.labels.push(if n <= 7 {
            format!("{} {}", WD[d.weekday().num_days_from_monday() as usize], d.format("%b %-d"))
        } else {
            d.format("%b %-d").to_string()
        });
    }
    t
}

pub fn monthly_trend(days: &Days, enabled: &[bool; N]) -> Trend {
    let today = Local::now().date_naive();
    let first = days.keys().find_map(|d| date(d)).unwrap_or(today);
    // at least 6 months, so a short history still reads as a chart
    let start = first.min(today - chrono::Duration::days(150));
    let (mut y, mut m) = (start.year(), start.month());
    let mut t = Trend::default();
    while (y, m) <= (today.year(), today.month()) {
        let prefix = format!("{y:04}-{m:02}");
        let mut sum = [0f64; N];
        for (_, day) in days.range(prefix.clone()..format!("{prefix}~")) {
            let c = day_cost(Some(day), enabled);
            for i in 0..N {
                sum[i] += c[i];
            }
        }
        t.bars.push(sum);
        t.labels.push(format!("{} {:02}", MON[m as usize - 1], y % 100));
        m += 1;
        if m > 12 {
            m = 1;
            y += 1;
        }
    }
    t
}

pub fn activity(days: &Days, enabled: &[bool; N]) -> Activity {
    let today = Local::now().date_naive();
    let n = crate::usage::HISTORY_DAYS;
    let first = today - chrono::Duration::days(n - 1);
    let grid: Vec<f64> = (0..n).map(|k| day_cost(days.get(&(first + chrono::Duration::days(k)).to_string()), enabled).iter().sum()).collect();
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
    Activity {
        total: grid.iter().sum(),
        active_days: grid.iter().filter(|c| **c > 0.0).count(),
        busiest_day: first + chrono::Duration::days(bi as i64),
        busiest_cost: bc,
        streak,
        all_total: days.values().map(|d| day_cost(Some(d), enabled).iter().sum::<f64>()).sum(),
        since: days.iter().find(|(_, d)| day_cost(Some(d), enabled).iter().sum::<f64>() > 0.0).and_then(|(k, _)| date(k)),
        days: grid,
        first_day: first,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unknown_provider_id_does_not_leak_into_claude() {
        let mut day = Day::new();
        day.insert(("unknown-future".into(), "foo".into(), "proj".into()), Agg { input: 100, output: 50, cache_read: 0, cache_write: 0, cost: 9.99 });
        let enabled = [true; N];
        let costs = day_cost(Some(&day), &enabled);
        assert_eq!(costs, [0.0; N]);
    }
}
