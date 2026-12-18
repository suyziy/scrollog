use crate::db::{fingerprint, session_row, touch_source_status, update_session_sig, upsert_session};
use crate::sources::Source;
use anyhow::Result;
use rusqlite::{params, Connection};
use serde::Serialize;
use std::collections::HashSet;
use std::time::Instant;

#[derive(Serialize, Clone, Debug, Default)]
pub struct SourceSyncReport {
    pub source: String,
    pub label: String,
    pub detected: bool,
    pub experimental: bool,
    pub root: Option<String>,
    pub scanned: usize,
    pub added: usize,
    pub updated: usize,
    pub unchanged: usize,
    pub removed: usize,
    pub errors: usize,
    pub legacy: usize,
    pub notes: Vec<String>,
    pub duration_ms: i64,
}

#[derive(Serialize, Clone, Debug, Default)]
pub struct SyncReport {
    pub started_at: i64,
    pub duration_ms: i64,
    pub sources: Vec<SourceSyncReport>,
    pub added: usize,
    pub updated: usize,
    pub unchanged: usize,
    pub removed: usize,
    pub errors: usize,
    pub total_sessions: i64,
}

/// Bump when reader semantics change so existing archives are re-parsed once.
pub const PARSER_VERSION: &str = "2026-12-17.3";

pub fn sync_all(conn: &mut Connection) -> Result<SyncReport> {
    if crate::config::load_config().selected_sources.is_none() {
        return Ok(SyncReport::default());
    }
    let stored = crate::db::get_meta(conn, "parser_version")?.unwrap_or_default();
    let force = stored != PARSER_VERSION;
    let report = sync_all_with(conn, force)?;
    if force {
        crate::db::set_meta(conn, "parser_version", PARSER_VERSION)?;
    }
    Ok(report)
}

pub fn sync_all_with(conn: &mut Connection, force: bool) -> Result<SyncReport> {
    sync_all_with_progress(conn, force, |_| {})
}

/// Same as sync_all_with, calling on_source after each source finishes.
pub fn sync_all_with_progress<F: FnMut(&SourceSyncReport)>(
    conn: &mut Connection,
    force: bool,
    mut on_source: F,
) -> Result<SyncReport> {
    let started = crate::util::now_ms();
    let t0 = Instant::now();
    let mut report = SyncReport { started_at: started, ..Default::default() };
    let Some(selected) = crate::config::load_config().selected_sources else {
        return Ok(report);
    };
    for src in crate::sources::all() {
        if !selected.iter().any(|s| s == src.name()) {
            continue;
        }
        let sr = sync_one_with(conn, src.as_ref(), force)?;
        report.added += sr.added;
        report.updated += sr.updated;
        report.unchanged += sr.unchanged;
        report.removed += sr.removed;
        report.errors += sr.errors;
        on_source(&sr);
        report.sources.push(sr);
    }
    report.duration_ms = t0.elapsed().as_millis() as i64;
    report.total_sessions = conn.query_row("SELECT COUNT(*) FROM sessions WHERE missing=0", [], |r| r.get(0))?;
    crate::db::set_meta(conn, "last_sync_at", &started.to_string())?;
    crate::db::set_meta(conn, "last_sync_duration_ms", &report.duration_ms.to_string())?;
    Ok(report)
}

pub fn sync_one(conn: &mut Connection, src: &dyn Source) -> Result<SourceSyncReport> {
    sync_one_with(conn, src, false)
}

pub fn sync_one_with(conn: &mut Connection, src: &dyn Source, force: bool) -> Result<SourceSyncReport> {
    let t0 = Instant::now();
    let name = src.name();
    let mut rep = SourceSyncReport {
        source: name.to_string(),
        label: src.label().to_string(),
        experimental: src.experimental(),
        ..Default::default()
    };
    let res = src.discover();
    rep.detected = res.detected;
    rep.root = res.root.clone();
    rep.legacy = res.legacy_count;
    rep.notes = res.notes.clone();
    let now = crate::util::now_ms();
    if !res.detected {
        touch_source_status(conn, name, false, None, 0, 0, 0, now)?;
        rep.duration_ms = t0.elapsed().as_millis() as i64;
        return Ok(rep);
    }
    rep.errors = res.errors.len();
    let tx = conn.transaction()?;
    tx.execute("DELETE FROM sync_errors WHERE source=?1", params![name])?;
    let mut err_msgs: Vec<(String, String)> = Vec::new();
    for e in &res.errors {
        err_msgs.push((e.path.clone(), e.message.clone()));
    }
    let mut kept: HashSet<String> = HashSet::new();
    for cand in &res.candidates {
        if cand.skip_reason.is_some() {
            continue;
        }
        rep.scanned += 1;
        let existing = session_row(&tx, name, &cand.source_id)?;
        if !force {
            if let Some((_, _, size, mtime, missing)) = &existing {
                if *missing == 0 && *size == cand.size as i64 && *mtime == cand.mtime_ms {
                    rep.unchanged += 1;
                    kept.insert(cand.source_id.clone());
                    continue;
                }
            }
        }
        match src.load(cand) {
            Ok(Some(mut raw)) => {
                raw.finalize();
                if raw.source_id.is_empty() {
                    raw.source_id = cand.source_id.clone();
                }
                let fp = fingerprint(&raw);
                let existed = existing.is_some();
                let (row_id, changed) = upsert_session(&tx, &raw, &fp, cand.size, cand.mtime_ms)?;
                if !existed {
                    rep.added += 1;
                } else if changed {
                    rep.updated += 1;
                } else {
                    update_session_sig(&tx, row_id, cand.size, cand.mtime_ms)?;
                    rep.unchanged += 1;
                }
                kept.insert(cand.source_id.clone());
            }
            Ok(None) => {
                // Intentionally excluded (subagent transcript, deleted desktop task, ...).
            }
            Err(e) => {
                rep.errors += 1;
                err_msgs.push((cand.path.to_string_lossy().to_string(), format!("{}: {e}", cand.source_id)));
                if existing.is_some() {
                    kept.insert(cand.source_id.clone());
                }
            }
        }
    }
    for (path, message) in &err_msgs {
        tx.execute(
            "INSERT INTO sync_errors(source, path, message, at) VALUES (?1, ?2, ?3, ?4)",
            params![name, path, message, now],
        )?;
    }
    // Sessions previously stored for this source that are no longer discovered become missing.
    let mut removed = 0usize;
    {
        let mut stmt = tx.prepare("SELECT id, source_id FROM sessions WHERE source=?1 AND missing=0")?;
        let rows: Vec<(i64, String)> = stmt
            .query_map(params![name], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        drop(stmt);
        for (id, sid) in rows {
            if !kept.contains(&sid) {
                tx.execute("UPDATE sessions SET missing=1 WHERE id=?1", params![id])?;
                removed += 1;
            }
        }
    }
    rep.removed = removed;
    let session_count: i64 = tx.query_row(
        "SELECT COUNT(*) FROM sessions WHERE source=?1 AND missing=0",
        params![name],
        |r| r.get(0),
    )?;
    touch_source_status(&tx, name, true, res.root.as_deref(), session_count, rep.errors as i64, res.legacy_count as i64, now)?;
    tx.commit()?;
    rep.duration_ms = t0.elapsed().as_millis() as i64;
    Ok(rep)
}
