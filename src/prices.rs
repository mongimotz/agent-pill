//! API list prices (USD per million tokens) from OpenRouter's public model list.
//! Downloaded at most once a day and cached; a copy ships with the app
//! (`resources/prices.json`, made by `scripts/update_prices.py`).

use serde_json::{json, Value};
use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::path::PathBuf;
use std::time::{Duration, SystemTime};

const URL: &str = "https://openrouter.ai/api/v1/models";

#[derive(Clone, Copy, Debug, Default)]
pub struct Rates {
    pub input: f64,
    pub output: f64,
    pub cache_read: f64,
    pub cache_write: f64,      // 5 min
    pub cache_write_long: f64, // 1 h
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Price {
    pub base: Rates,
    /// Higher rates from this many prompt tokens on (long context).
    pub long: Option<(u64, Rates)>,
}

impl Price {
    pub fn rates(&self, prompt_tokens: u64) -> &Rates {
        match &self.long {
            Some((from, r)) if prompt_tokens >= *from => r,
            _ => &self.base,
        }
    }
}

#[derive(Default)]
pub struct Prices {
    by_id: Vec<(String, Price)>,
    cache: HashMap<String, Option<Price>>,
    /// Day of the download.
    pub updated: String,
    /// Changes when any rate changes.
    pub fingerprint: u64,
}

fn dir() -> PathBuf {
    let base = std::env::var("LOCALAPPDATA").unwrap_or_else(|_| ".".into());
    PathBuf::from(base).join("agent-pill")
}

/// Model id in a comparable form: no vendor, no variant, dashes for dots.
/// anthropic/claude-opus-5.5 -> claude-opus-5-5, claude-opus-4-6[1m] -> claude-opus-4-6
fn norm(id: &str) -> String {
    let id = id.to_lowercase();
    let id = id.rsplit('/').next().unwrap_or(&id);
    let id = id.split([':', '[']).next().unwrap_or(id);
    id.trim().replace('.', "-")
}

/// Keeps what the app needs from OpenRouter's list.
pub fn trim(v: &Value, updated: &str) -> Value {
    let models: Vec<Value> = v["data"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|m| {
            let id = m["id"].as_str()?;
            if id.contains(':') || id.starts_with('~') {
                return None; // batch and other variants, aliases
            }
            Some(json!({ "id": id, "slug": m["canonical_slug"], "pricing": m["pricing"] }))
        })
        .collect();
    json!({ "source": URL, "updated": updated, "models": models })
}

fn atomic_write(path: &std::path::Path, content: &str) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, content)?;
    std::fs::rename(&tmp, path)
}

impl Prices {
    /// Instant local load (cached copy, else shipped copy). Never hits the network.
    pub fn load_local() -> Prices {
        let path = dir().join("prices.json");
        let _ = std::fs::remove_file(dir().join("agent-prices.json"));
        let text = std::fs::read_to_string(&path).unwrap_or_default();
        let p = Prices::parse(&text);
        if p.is_empty() {
            return Prices::parse(include_str!("../resources/prices.json"));
        }
        p
    }

    /// Cached copy, refreshed from OpenRouter when older than a day.
    pub fn load(download: bool) -> Prices {
        let path = dir().join("prices.json");
        let fresh = std::fs::metadata(&path)
            .and_then(|m| m.modified())
            .map(|t| SystemTime::now().duration_since(t).unwrap_or_default() < Duration::from_secs(86_400))
            .unwrap_or(false);
        if download && !fresh {
            match ureq::get(URL).timeout(Duration::from_secs(20)).call() {
                Ok(resp) => match resp
                    .into_string()
                    .map_err(|e| e.to_string())
                    .and_then(|t| serde_json::from_str::<Value>(&t).map_err(|e| e.to_string()))
                {
                    Ok(v) if v["data"].as_array().is_some_and(|a| !a.is_empty()) => {
                        let today = chrono::Local::now().date_naive().to_string();
                        let _ = atomic_write(&path, &trim(&v, &today).to_string());
                    }
                    Ok(_) => eprintln!("price list: no models in the answer"),
                    Err(e) => eprintln!("price list: {e}"),
                },
                Err(e) => eprintln!("price list download failed: {e}"),
            }
        }
        Prices::load_local()
    }

    fn parse(text: &str) -> Prices {
        let mut p = Prices::default();
        let Ok(v) = serde_json::from_str::<Value>(text) else { return p };
        p.updated = v["updated"].as_str().unwrap_or("").to_string();
        let per_m = |x: &Value| x.as_str().and_then(|s| s.parse::<f64>().ok()).or_else(|| x.as_f64()).map(|f| f * 1e6);
        let rates = |x: &Value, base: Option<&Rates>| -> Option<Rates> {
            let input = per_m(&x["prompt"]).or(base.map(|b| b.input))?;
            let output = per_m(&x["completion"]).or(base.map(|b| b.output)).unwrap_or(0.0);
            // a missing cache rate means the model does not cache: tokens cost as input
            let cache_read = per_m(&x["input_cache_read"]).or(base.map(|b| b.cache_read)).unwrap_or(input);
            let cache_write = per_m(&x["input_cache_write"]).or(base.map(|b| b.cache_write)).unwrap_or(input);
            let cache_write_long = per_m(&x["input_cache_write_1h"]).or(base.map(|b| b.cache_write_long)).unwrap_or(cache_write);
            Some(Rates { input, output, cache_read, cache_write, cache_write_long })
        };
        for m in v["models"].as_array().into_iter().flatten() {
            let pr = &m["pricing"];
            let Some(base) = rates(pr, None) else { continue };
            if base.input < 0.0 {
                continue; // "-1": variable price
            }
            let long = pr["overrides"].as_array().and_then(|o| {
                o.iter().find_map(|x| Some((x["min_prompt_tokens"].as_u64()?, rates(x, Some(&base))?)))
            });
            let price = Price { base, long };
            for id in [m["id"].as_str(), m["slug"].as_str()].into_iter().flatten() {
                let key = norm(id);
                if !key.is_empty() && !p.by_id.iter().any(|(k, _)| *k == key) {
                    p.by_id.push((key, price));
                }
            }
        }
        let mut h = std::collections::hash_map::DefaultHasher::new();
        v["models"].to_string().hash(&mut h);
        p.fingerprint = h.finish();
        p
    }

    pub fn is_empty(&self) -> bool {
        self.by_id.is_empty()
    }

    /// Exact id, else the longest listed id the model name starts with, up to a dash
    /// (covers date suffixes such as claude-haiku-5-5-20260101).
    pub fn find(&mut self, model: &str) -> Option<Price> {
        if let Some(hit) = self.cache.get(model) {
            return *hit;
        }
        let m = norm(model);
        let hit = self
            .by_id
            .iter()
            .find(|(id, _)| *id == m)
            .or_else(|| {
                self.by_id
                    .iter()
                    .filter(|(id, _)| m.strip_prefix(id.as_str()).is_some_and(|rest| rest.starts_with('-')))
                    .max_by_key(|(id, _)| id.len())
            })
            .map(|(_, p)| *p);
        self.cache.insert(model.to_string(), hit);
        hit
    }
}
