use crate::model::{Candidate, RawSession};
use std::path::{Path, PathBuf};

pub mod aider;
pub mod claude;
pub mod cline;
pub mod codex;
pub mod cursor;
pub mod dsh;
pub mod gemini;
pub mod minimax;
pub mod opencode;
pub mod pi;
pub mod v3;
pub mod zcode;

/// A read-only session source (one local AI coding tool).
pub trait Source: Send + Sync {
    /// Stable machine name, e.g. "claude-code".
    fn name(&self) -> &'static str;
    /// Human label shown in the UI.
    fn label(&self) -> &'static str;
    /// "file" (one file per session) or "sqlite" (database).
    fn kind(&self) -> &'static str {
        "file"
    }
    fn experimental(&self) -> bool {
        false
    }
    fn discover(&self) -> crate::model::DiscoverResult;

    /// Load one session. Ok(None) means the candidate is intentionally excluded
    /// (subagent transcript, deleted desktop task, ...).
    fn load(&self, cand: &Candidate) -> anyhow::Result<Option<RawSession>>;
}

pub fn all() -> Vec<Box<dyn Source>> {
    vec![
        Box::new(dsh::DshSource),
        Box::new(codex::CodexSource::new()),
        Box::new(claude::ClaudeSource),
        Box::new(opencode::OpencodeSource),
        Box::new(minimax::MinimaxSource),
        Box::new(pi::PiSource),
        Box::new(pi::OmpSource),
        Box::new(zcode::ZcodeSource),
        Box::new(gemini::GeminiSource),
        Box::new(gemini::QwenSource),
        Box::new(cline::ClineSource),
        Box::new(cline::RooSource),
        Box::new(cline::KiloSource),
        Box::new(aider::AiderSource),
        Box::new(cursor::CursorSource),
    ]
}

pub fn base_session(source: &str, source_id: &str, path: &Path) -> RawSession {
    RawSession {
        source: source.to_string(),
        source_id: source_id.to_string(),
        source_path: path.to_string_lossy().to_string(),
        ..Default::default()
    }
}

/// Recursively collect files under `dir` whose name ends with `suffix`
/// (case-insensitive). Never follows symlinks. Depth-limited to avoid loops.
pub fn collect_files(dir: &Path, suffix: &str, out: &mut Vec<std::path::PathBuf>, max_depth: usize) {
    if max_depth == 0 {
        return;
    }
    let rd = match std::fs::read_dir(dir) {
        Ok(r) => r,
        Err(_) => return,
    };
    for entry in rd.flatten() {
        let path = entry.path();
        let meta = match std::fs::symlink_metadata(&path) {
            Ok(m) => m,
            Err(_) => continue,
        };
        if meta.file_type().is_symlink() {
            continue;
        }
        if meta.is_dir() {
            collect_files(&path, suffix, out, max_depth - 1);
        } else if meta.is_file() {
            let name = entry.file_name().to_string_lossy().to_string();
            if suffix.is_empty() || name.to_ascii_lowercase().ends_with(&suffix.to_ascii_lowercase()) {
                out.push(path);
            }
        }
    }
}

/// Build a candidate for a file-based session, returning None if metadata is unavailable.
pub fn candidate_for(source_id: &str, path: &Path) -> Option<Candidate> {
    let meta = std::fs::symlink_metadata(path).ok()?;
    if !meta.is_file() {
        return None;
    }
    let mtime_ms = meta
        .modified()
        .map(crate::util::sys_time_ms)
        .unwrap_or(0);
    Some(Candidate {
        source_id: source_id.to_string(),
        path: path.to_path_buf(),
        size: meta.len(),
        mtime_ms,
        skip_reason: None,
    })
}

/// Convert a JSON value (number in seconds/millis, or ISO string) to unix millis.
pub fn any_ms(v: &serde_json::Value) -> Option<i64> {
    use serde_json::Value;
    match v {
        Value::Number(n) => {
            let f = n.as_f64()?;
            let i = f as i64;
            if i <= 0 {
                return None;
            }
            Some(if i > 10_000_000_000 { i } else { i * 1000 })
        }
        Value::String(s) => crate::util::iso_to_ms(s),
        _ => None,
    }
}

/// Strip UTF-8 BOM from the start of a string.
pub fn strip_bom(s: &str) -> &str {
    s.strip_prefix('\u{feff}').unwrap_or(s)
}

/// Open a SQLite database strictly read-only without creating it.
pub fn open_read_only(path: &Path) -> anyhow::Result<rusqlite::Connection> {
    use rusqlite::OpenFlags;
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let conn = rusqlite::Connection::open_with_flags(path, flags)?;
    let _ = conn.busy_timeout(std::time::Duration::from_millis(1500));
    Ok(conn)
}

/// Database file signature (size + mtime), including the -wal sidecar if present.
pub fn db_sig(path: &Path) -> (u64, i64) {
    let (mut size, mut mtime) = crate::db::file_sig(path);
    let wal = PathBuf::from(format!("{}-wal", path.to_string_lossy()));
    if let Ok(m) = std::fs::metadata(&wal) {
        size = size.saturating_add(m.len());
        let wm = m.modified().map(crate::util::sys_time_ms).unwrap_or(0);
        if wm > mtime {
            mtime = wm;
        }
    }
    (size, mtime)
}

/// Run a query and materialise every row as a JSON object keyed by column name.
pub fn query_json(
    conn: &rusqlite::Connection,
    sql: &str,
    params: &[&dyn rusqlite::ToSql],
) -> anyhow::Result<Vec<serde_json::Map<String, serde_json::Value>>> {
    use rusqlite::types::ValueRef;
    use serde_json::Value;
    let mut stmt = conn.prepare(sql)?;
    let names: Vec<String> = stmt.column_names().into_iter().map(|s| s.to_string()).collect();
    let mut rows = stmt.query(rusqlite::params_from_iter(params.iter()))?;
    let mut out = Vec::new();
    while let Some(row) = rows.next()? {
        let mut m = serde_json::Map::new();
        for (i, name) in names.iter().enumerate() {
            let v = match row.get_ref(i)? {
                ValueRef::Null => Value::Null,
                ValueRef::Integer(n) => Value::from(n),
                ValueRef::Real(f) => serde_json::Number::from_f64(f).map(Value::Number).unwrap_or(Value::Null),
                ValueRef::Text(t) => Value::String(String::from_utf8_lossy(t).to_string()),
                ValueRef::Blob(_) => Value::Null,
            };
            m.insert(name.clone(), v);
        }
        out.push(m);
    }
    Ok(out)
}

pub fn sqlite_tables(conn: &rusqlite::Connection) -> Vec<String> {
    let mut out = Vec::new();
    if let Ok(mut stmt) = conn.prepare("SELECT name FROM sqlite_master WHERE type='table'") {
        if let Ok(rows) = stmt.query_map([], |r| r.get::<_, String>(0)) {
            for r in rows.flatten() {
                out.push(r);
            }
        }
    }
    out
}


/// Simple case-insensitive substring check used by lightweight new readers.
pub fn contains_ci(hay: &str, needle: &str) -> bool {
    hay.to_lowercase().contains(&needle.to_lowercase())
}
