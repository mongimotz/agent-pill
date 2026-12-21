//! Reads the Antigravity CLI (`agy`) conversations in
//! `~/.gemini/antigravity-cli/conversations/<id>.db`.
//!
//! Each conversation is a SQLite file whose rows hold protobuf messages. The
//! format is not documented; the field numbers below were read from real files:
//! - `steps.metadata`: 1 = created {1 s, 2 ns}, 8 = finished, 9 = usage of a
//!   model step {1 model enum, 2 input, 3 output (incl. thinking), 5 cache read, 7 response id}
//! - `steps.step_type`: 14 = user input, 15 = model response, 132 = tool call; `status` 3 = done
//! - `gen_metadata.data`: 1 = {3 model enum, 19 model id}
//! - `trajectory_metadata_blob.data`: 1 = {1 workspace URI}

use crate::usage::Tokens;
use std::collections::HashMap;
use std::path::Path;

const USER_INPUT: i64 = 14;
const TOOL_CALL: i64 = 132;
const DONE: i64 = 3;

pub struct Gen {
    pub id: String,
    pub ts: i64,
    pub model: String,
    pub tok: Tokens,
}

#[derive(Default)]
pub struct Conv {
    pub project: String,
    pub gens: Vec<Gen>,
    /// start of the last user input
    pub user_ts: i64,
    /// newest step time
    pub last_ts: i64,
    /// the newest step says the agent still works
    pub working: bool,
}

enum V<'a> {
    Int(u64),
    Bytes(&'a [u8]),
}

fn varint(b: &[u8], i: &mut usize) -> Option<u64> {
    let mut r = 0u64;
    for s in (0..64).step_by(7) {
        let x = *b.get(*i)?;
        *i += 1;
        r |= ((x & 0x7f) as u64) << s;
        if x < 0x80 {
            return Some(r);
        }
    }
    None
}

/// Top-level fields of a protobuf message. Stops at the first malformed byte.
fn fields(b: &[u8]) -> Vec<(u64, V<'_>)> {
    let mut out = vec![];
    let mut i = 0;
    while i < b.len() {
        let Some(key) = varint(b, &mut i) else { break };
        let v = match key & 7 {
            0 => match varint(b, &mut i) {
                Some(v) => V::Int(v),
                None => break,
            },
            2 => {
                let Some(len) = varint(b, &mut i) else { break };
                let end = i.saturating_add(len as usize);
                if end > b.len() {
                    break;
                }
                let s = &b[i..end];
                i = end;
                V::Bytes(s)
            }
            1 => {
                i += 8;
                continue;
            }
            5 => {
                i += 4;
                continue;
            }
            _ => break,
        };
        out.push((key >> 3, v));
    }
    out
}

fn int(b: &[u8], f: u64) -> Option<u64> {
    fields(b).into_iter().find_map(|(k, v)| match v {
        V::Int(x) if k == f => Some(x),
        _ => None,
    })
}

fn msg(b: &[u8], f: u64) -> Option<&[u8]> {
    fields(b).into_iter().find_map(|(k, v)| match v {
        V::Bytes(x) if k == f => Some(x),
        _ => None,
    })
}

fn text(b: &[u8], f: u64) -> Option<String> {
    msg(b, f).and_then(|x| std::str::from_utf8(x).ok()).map(str::to_string)
}

/// Timestamp message {1 seconds, 2 nanos} in ms.
fn time(b: &[u8], f: u64) -> Option<i64> {
    let t = msg(b, f)?;
    Some(int(t, 1)? as i64 * 1000 + int(t, 2).unwrap_or(0) as i64 / 1_000_000)
}

/// file:///C:/Users/x/My%20Project -> My Project
fn folder(uri: &str) -> String {
    let path = uri.strip_prefix("file:///").unwrap_or(uri);
    let mut bytes = vec![];
    let b = path.as_bytes();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            if let Ok(x) = u8::from_str_radix(&path[i + 1..i + 3], 16) {
                bytes.push(x);
                i += 3;
                continue;
            }
        }
        bytes.push(b[i]);
        i += 1;
    }
    let p = String::from_utf8_lossy(&bytes).into_owned();
    let p = p.trim_end_matches(['/', '\\']);
    p.rsplit(['/', '\\']).next().unwrap_or(p).to_string()
}

pub fn read(path: &Path) -> rusqlite::Result<Conv> {
    let con = rusqlite::Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    con.busy_timeout(std::time::Duration::from_secs(1))?;
    let mut conv = Conv::default();

    let meta: Option<Vec<u8>> = con.query_row("select data from trajectory_metadata_blob limit 1", [], |r| r.get(0)).ok();
    if let Some(uri) = meta.as_deref().and_then(|m| msg(m, 1)).and_then(|w| text(w, 1)) {
        conv.project = folder(&uri);
    }

    // model enum -> model id
    let mut models: HashMap<u64, String> = HashMap::new();
    let mut st = con.prepare("select data from gen_metadata")?;
    for d in st.query_map([], |r| r.get::<_, Vec<u8>>(0))?.flatten() {
        if let Some(g) = msg(&d, 1) {
            if let (Some(e), Some(name)) = (int(g, 3), text(g, 19)) {
                models.insert(e, name);
            }
        }
    }

    let mut st = con.prepare("select step_type, status, metadata from steps order by idx")?;
    let rows = st.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?, r.get::<_, Option<Vec<u8>>>(2)?)))?;
    let mut last: Option<(i64, i64)> = None;
    for (kind, status, md) in rows.flatten() {
        let md = md.unwrap_or_default();
        let created = time(&md, 1).unwrap_or(0);
        let finished = time(&md, 8).unwrap_or(created);
        conv.last_ts = conv.last_ts.max(created).max(finished);
        if kind == USER_INPUT {
            conv.user_ts = created;
        }
        if let Some(u) = msg(&md, 9) {
            let tok = Tokens {
                input: int(u, 2).unwrap_or(0),
                output: int(u, 3).unwrap_or(0),
                cache_read: int(u, 5).unwrap_or(0),
                cache_write: 0,
                cache_write_long: 0,
            };
            if tok.total() > 0 {
                let model = int(u, 1).and_then(|e| models.get(&e).cloned()).unwrap_or_else(|| "gemini".into());
                conv.gens.push(Gen { id: text(u, 7).unwrap_or_default(), ts: finished, model, tok });
            }
        }
        last = Some((kind, status));
    }
    // after user input or a tool call the model answers next; a done model step ends the turn
    conv.working = last.is_some_and(|(kind, status)| status != DONE || kind == USER_INPUT || kind == TOOL_CALL);
    Ok(conv)
}
