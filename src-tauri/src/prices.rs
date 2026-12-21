//! API list prices (USD per million tokens). Uses the public price list that
//! Vorssaint keeps on GitHub, downloaded at most once a day and cached.

use serde_json::Value;
use std::collections::HashMap;
use std::path::PathBuf;
use std::time::{Duration, SystemTime};

const URL: &str = "https://raw.githubusercontent.com/vorssaint/vorssaint-utils/main/Resources/agent-prices.json";

#[derive(Clone, Copy, Debug, Default)]
pub struct Price {
    pub input: f64,
    pub output: f64,
    pub cache_read: f64,
    pub cache_write: f64,
    pub cache_write_long: f64,
}

#[derive(Default)]
pub struct Prices {
    by_id: Vec<(String, Price)>,
    cache: HashMap<String, Option<Price>>,
    pub updated: String,
}

fn cache_path() -> PathBuf {
    let base = std::env::var("LOCALAPPDATA").unwrap_or_else(|_| ".".into());
    PathBuf::from(base).join("agent-island").join("agent-prices.json")
}

impl Prices {
    /// Cached copy, refreshed from GitHub when older than a day.
    pub fn load(download: bool) -> Prices {
        let path = cache_path();
        let fresh = std::fs::metadata(&path)
            .and_then(|m| m.modified())
            .map(|t| SystemTime::now().duration_since(t).unwrap_or_default() < Duration::from_secs(86_400))
            .unwrap_or(false);
        if download && !fresh {
            match ureq::get(URL).timeout(Duration::from_secs(15)).call() {
                Ok(resp) => {
                    if let Ok(text) = resp.into_string() {
                        if serde_json::from_str::<Value>(&text).is_ok() {
                            let _ = std::fs::create_dir_all(path.parent().unwrap());
                            let _ = std::fs::write(&path, text);
                        }
                    }
                }
                Err(e) => eprintln!("price list download failed: {e}"),
            }
        }
        let text = std::fs::read_to_string(&path).unwrap_or_default();
        let p = Prices::parse(&text);
        if p.is_empty() {
            // copy shipped with the app, from the day it was built
            return Prices::parse(include_str!("../resources/agent-prices.json"));
        }
        p
    }

    fn parse(text: &str) -> Prices {
        let mut p = Prices::default();
        let Ok(v) = serde_json::from_str::<Value>(text) else { return p };
        p.updated = v["updated"].as_str().unwrap_or("").to_string();
        for section in ["claude", "codex"] {
            for list in ["models", "tieredModels"] {
                if let Some(arr) = v[section][list].as_array() {
                    for m in arr {
                        let f = |k: &str| m[k].as_f64().unwrap_or(0.0);
                        if let Some(id) = m["id"].as_str() {
                            let input = f("input");
                            let cw = if m["cacheWrite"].is_number() { f("cacheWrite") } else { input };
                            let cwl = if m["cacheWriteLong"].is_number() { f("cacheWriteLong") } else { cw };
                            p.by_id.push((id.to_lowercase(), Price {
                                input,
                                output: f("output"),
                                cache_read: f("cacheRead"),
                                cache_write: cw,
                                cache_write_long: cwl,
                            }));
                        }
                    }
                }
            }
        }
        p
    }

    pub fn is_empty(&self) -> bool {
        self.by_id.is_empty()
    }

    /// Exact id, else the longest listed id the model name starts with
    /// (covers date suffixes such as claude-haiku-5-5-20260101).
    pub fn find(&mut self, model: &str) -> Option<Price> {
        if let Some(hit) = self.cache.get(model) {
            return *hit;
        }
        let m = model.to_lowercase();
        let m = m.rsplit('/').next().unwrap_or(&m).to_string();
        let hit = self
            .by_id
            .iter()
            .find(|(id, _)| *id == m)
            .or_else(|| {
                self.by_id
                    .iter()
                    .filter(|(id, _)| m.starts_with(id.as_str()))
                    .max_by_key(|(id, _)| id.len())
            })
            .map(|(_, p)| *p);
        self.cache.insert(model.to_string(), hit);
        hit
    }
}
