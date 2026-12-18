use crate::db::{get_meta, open_db};
use crate::sources;
use anyhow::Result;
use rusqlite::{params, Connection, OptionalExtension};
use serde::Serialize;
use std::path::Path;

#[derive(Serialize, Clone, Debug)]
pub struct SourceStat {
    pub source: String,
    pub label: String,
    pub kind: String,
    pub experimental: bool,
    pub detected: bool,
    pub root: Option<String>,
    pub session_count: i64,
    pub message_count: i64,
    pub error_count: i64,
    pub legacy_count: i64,
    pub last_sync_at: i64,
    pub last_active_at: i64,
    pub db_size_bytes: i64,
    pub last_error: Option<String>,
}

#[derive(Serialize, Clone, Debug)]
pub struct ProjectStat {
    pub project: String,
    pub session_count: i64,
    pub updated_at: i64,
}

#[derive(Serialize, Clone, Debug)]
pub struct ErrorInfo {
    pub source: String,
    pub path: String,
    pub message: String,
    pub at: i64,
}

#[derive(Serialize, Clone, Debug)]
pub struct ArchiveStats {
    pub total_sessions: i64,
    pub total_messages: i64,
    pub db_path: String,
    pub db_size_bytes: i64,
    pub last_sync_at: i64,
    pub last_sync_duration_ms: i64,
    pub sources: Vec<SourceStat>,
    pub projects: Vec<ProjectStat>,
    pub recent_errors: Vec<ErrorInfo>,
}

pub fn stats(conn: &Connection, db_path: &Path) -> Result<ArchiveStats> {
    let last_sync_at = get_meta(conn, "last_sync_at")?.and_then(|s| s.parse::<i64>().ok()).unwrap_or(0);
    let last_sync_duration_ms = get_meta(conn, "last_sync_duration_ms")?.and_then(|s| s.parse::<i64>().ok()).unwrap_or(0);
    let selected: Vec<String> = crate::config::load_config().selected_sources();
    let in_list = if selected.is_empty() { String::new() } else { vec!["?"; selected.len()].join(",") };
    let (total_sessions, total_messages): (i64, i64) = if selected.is_empty() {
        (0, 0)
    } else {
        let ts: i64 = conn.query_row(
            &format!("SELECT COUNT(*) FROM sessions WHERE missing=0 AND source IN ({in_list})"),
            rusqlite::params_from_iter(selected.iter()),
            |r| r.get(0),
        )?;
        let tm: i64 = conn.query_row(
            &format!("SELECT COUNT(*) FROM messages m JOIN sessions s ON s.id=m.session_id WHERE s.missing=0 AND s.source IN ({in_list})"),
            rusqlite::params_from_iter(selected.iter()),
            |r| r.get(0),
        )?;
        (ts, tm)
    };
    let mut out_sources: Vec<SourceStat> = Vec::new();
    for src in sources::all() {
        let name = src.name();
        if !selected.iter().any(|s| s == name) {
            continue;
        }
        let st = conn
            .query_row(
                "SELECT detected, root, error_count, legacy_count, last_sync_at FROM source_status WHERE source=?1",
                params![name],
                |r| Ok((r.get::<_, i64>(0)?, r.get::<_, Option<String>>(1)?, r.get::<_, i64>(2)?, r.get::<_, i64>(3)?, r.get::<_, i64>(4)?)),
            )
            .optional()?;
        let (detected, root, error_count, legacy_count, last_sync_at) = match st {
            Some((d, r, e, l, t)) => (d != 0, r, e, l, t),
            None => (src.discover().detected, None, 0, 0, 0),
        };
        let session_count: i64 = conn.query_row(
            "SELECT COUNT(*) FROM sessions WHERE source=?1 AND missing=0",
            params![name],
            |r| r.get(0),
        )?;
        let message_count: i64 = conn.query_row(
            "SELECT COUNT(*) FROM messages m JOIN sessions s ON s.id=m.session_id WHERE s.source=?1 AND s.missing=0",
            params![name],
            |r| r.get(0),
        )?;
        let last_active_at: i64 = conn.query_row(
            "SELECT COALESCE(MAX(updated_at),0) FROM sessions WHERE source=?1 AND missing=0",
            params![name],
            |r| r.get(0),
        )?;
        let last_error: Option<String> = conn
            .query_row(
                "SELECT message FROM sync_errors WHERE source=?1 ORDER BY id DESC LIMIT 1",
                params![name],
                |r| r.get(0),
            )
            .optional()?;
        out_sources.push(SourceStat {
            source: name.to_string(),
            label: src.label().to_string(),
            kind: src.kind().to_string(),
            experimental: src.experimental(),
            detected,
            root,
            session_count,
            message_count,
            error_count,
            legacy_count,
            last_sync_at,
            last_active_at,
            db_size_bytes: 0,
            last_error,
        });
    }
    let projects: Vec<ProjectStat> = if selected.is_empty() {
        Vec::new()
    } else {
        let q = format!(
            "SELECT project, COUNT(*) AS c, MAX(updated_at) FROM sessions WHERE missing=0 AND project IS NOT NULL AND project != '' AND source IN ({in_list}) GROUP BY project ORDER BY c DESC, project LIMIT 60"
        );
        let mut stmt = conn.prepare(&q)?;
        let rows = stmt.query_map(rusqlite::params_from_iter(selected.iter()), |r| {
            Ok(ProjectStat { project: r.get(0)?, session_count: r.get(1)?, updated_at: r.get(2)? })
        })?;
        let mut v = Vec::new();
        for r in rows {
            if let Ok(p) = r {
                v.push(p);
            }
        }
        v
    };
    let mut estmt = conn.prepare("SELECT source, COALESCE(path,''), message, at FROM sync_errors ORDER BY id DESC LIMIT 60")?;
    let recent_errors: Vec<ErrorInfo> = estmt
        .query_map([], |r| Ok(ErrorInfo { source: r.get(0)?, path: r.get(1)?, message: r.get(2)?, at: r.get(3)? }))?
        .filter_map(|r| r.ok())
        .collect();
    let mut db_size_bytes = std::fs::metadata(db_path).map(|m| m.len() as i64).unwrap_or(0);
    let wal_path = format!("{}-wal", db_path.to_string_lossy());
    let wal = Path::new(&wal_path);
    db_size_bytes += std::fs::metadata(wal).map(|m| m.len() as i64).unwrap_or(0);
    Ok(ArchiveStats {
        total_sessions,
        total_messages,
        db_path: db_path.to_string_lossy().to_string(),
        db_size_bytes,
        last_sync_at,
        last_sync_duration_ms,
        sources: out_sources,
        projects,
        recent_errors,
    })
}

/// Root directory recorded for a source in its last status row, if any.
pub fn source_root(conn: &Connection, source: &str) -> Result<Option<String>> {
    let root = conn
        .query_row("SELECT root FROM source_status WHERE source=?1", params![source], |r| {
            r.get::<_, Option<String>>(0)
        })
        .optional()?
        .flatten();
    Ok(root)
}

/// Convenience wrapper used by the GUI: open (or create) the archive at `db_path`.
pub fn stats_at(db_path: &Path) -> Result<ArchiveStats> {
    let conn = open_db(db_path)?;
    stats(&conn, db_path)
}
