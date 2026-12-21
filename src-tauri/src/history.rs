//! Daily totals, saved to `history-<device>.json` so usage stays counted after
//! the agents delete their own logs (Claude Code keeps about 30 days).
//!
//! Each device writes only its own file. Files of other devices in the same
//! folder (for example a cloud folder) are read and added to the totals.
//! There is no sync: the files are only read.

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize)]
pub struct Agg {
    #[serde(rename = "i")]
    pub input: u64,
    #[serde(rename = "o")]
    pub output: u64,
    #[serde(rename = "cr")]
    pub cache_read: u64,
    #[serde(rename = "cw")]
    pub cache_write: u64,
    #[serde(rename = "c")]
    pub cost: f64,
}

impl Agg {
    pub fn tokens(&self) -> u64 {
        self.input + self.output + self.cache_read + self.cache_write
    }
    pub fn add(&mut self, o: &Agg) {
        self.input += o.input;
        self.output += o.output;
        self.cache_read += o.cache_read;
        self.cache_write += o.cache_write;
        self.cost += o.cost;
    }
}

/// (provider id, model name, project) -> totals
pub type Day = HashMap<(String, String, String), Agg>;
/// "YYYY-MM-DD" -> day
pub type Days = BTreeMap<String, Day>;

#[derive(Serialize, Deserialize)]
struct Row {
    p: String,
    m: String,
    j: String,
    #[serde(flatten)]
    a: Agg,
}

#[derive(Serialize, Deserialize)]
struct File {
    version: u32,
    device: String,
    saved: String,
    days: BTreeMap<String, Vec<Row>>,
}

pub fn device() -> String {
    std::env::var("COMPUTERNAME").unwrap_or_else(|_| "this-pc".into())
}

fn own_name() -> String {
    format!("history-{}.json", device())
}

fn read(path: &Path) -> Option<Days> {
    let f: File = serde_json::from_str(&std::fs::read_to_string(path).ok()?).ok()?;
    Some(
        f.days
            .into_iter()
            .map(|(d, rows)| (d, rows.into_iter().map(|r| ((r.p, r.m, r.j), r.a)).collect()))
            .collect(),
    )
}

pub fn day_tokens(d: &Day) -> u64 {
    d.values().map(|a| a.tokens()).sum()
}

/// Own saved history and the summed histories of other devices.
pub fn load(dir: &str) -> (Days, Days, Vec<String>) {
    let dir = PathBuf::from(dir);
    let own = read(&dir.join(own_name())).unwrap_or_default();
    let mut others = Days::new();
    let mut devices = vec![];
    if let Ok(rd) = std::fs::read_dir(&dir) {
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            if name.starts_with("history-") && name.ends_with(".json") && name != own_name() {
                if let Some(days) = read(&e.path()) {
                    devices.push(name.trim_start_matches("history-").trim_end_matches(".json").to_string());
                    for (d, day) in days {
                        let target = others.entry(d).or_default();
                        for (k, a) in day {
                            target.entry(k).or_default().add(&a);
                        }
                    }
                }
            }
        }
    }
    (own, others, devices)
}

/// Per day, the logs win while they hold at least as much as the saved copy;
/// once the agent deleted logs, the saved copy stays.
pub fn merge(saved: &Days, fresh: &Days) -> Days {
    let mut out = saved.clone();
    for (d, day) in fresh {
        let keep_saved = saved.get(d).is_some_and(|s| day_tokens(s) > day_tokens(day));
        if !keep_saved {
            out.insert(d.clone(), day.clone());
        }
    }
    out
}

pub fn save(dir: &str, days: &Days) -> Result<String, String> {
    let dir = PathBuf::from(dir);
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let f = File {
        version: 1,
        device: device(),
        saved: chrono::Local::now().to_rfc3339(),
        days: days
            .iter()
            .map(|(d, day)| {
                let mut rows: Vec<Row> = day
                    .iter()
                    .map(|((p, m, j), a)| Row { p: p.clone(), m: m.clone(), j: j.clone(), a: *a })
                    .collect();
                rows.sort_by(|a, b| (&a.p, &a.m, &a.j).cmp(&(&b.p, &b.m, &b.j)));
                (d.clone(), rows)
            })
            .collect(),
    };
    let path = dir.join(own_name());
    let tmp = dir.join(format!("{}.tmp", own_name()));
    std::fs::write(&tmp, serde_json::to_string(&f).map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
    std::fs::rename(&tmp, &path).map_err(|e| e.to_string())?;
    Ok(path.to_string_lossy().into_owned())
}
