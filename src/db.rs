use crate::model::{RawMessage, RawSession};
use crate::util::{now_ms, sys_time_ms};
use anyhow::Result;
use rusqlite::{params, Connection, OptionalExtension};
use std::path::Path;

pub fn open_db(path: &Path) -> Result<Connection> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let conn = Connection::open(path)?;
    conn.pragma_update(None, "journal_mode", "WAL")?;
    conn.pragma_update(None, "synchronous", "NORMAL")?;
    conn.pragma_update(None, "foreign_keys", "ON")?;
    conn.busy_timeout(std::time::Duration::from_millis(5000))?;
    init_schema(&conn)?;
    Ok(conn)
}

pub fn init_schema(conn: &Connection) -> Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS sessions (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            source TEXT NOT NULL,
            source_id TEXT NOT NULL,
            title TEXT NOT NULL DEFAULT '',
            project TEXT,
            source_path TEXT NOT NULL DEFAULT '',
            created_at INTEGER NOT NULL DEFAULT 0,
            updated_at INTEGER NOT NULL DEFAULT 0,
            archived INTEGER NOT NULL DEFAULT 0,
            message_count INTEGER NOT NULL DEFAULT 0,
            fingerprint TEXT NOT NULL DEFAULT '',
            source_size INTEGER NOT NULL DEFAULT 0,
            source_mtime INTEGER NOT NULL DEFAULT 0,
            synced_at INTEGER NOT NULL DEFAULT 0,
            missing INTEGER NOT NULL DEFAULT 0,
            UNIQUE(source, source_id)
        );
        CREATE INDEX IF NOT EXISTS idx_sessions_updated ON sessions(updated_at DESC);
        CREATE INDEX IF NOT EXISTS idx_sessions_source ON sessions(source);
        CREATE TABLE IF NOT EXISTS messages (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            session_id INTEGER NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
            idx INTEGER NOT NULL,
            role TEXT NOT NULL,
            text TEXT NOT NULL,
            ts INTEGER NOT NULL DEFAULT 0
        );
        CREATE INDEX IF NOT EXISTS idx_messages_session ON messages(session_id, idx);
        CREATE VIRTUAL TABLE IF NOT EXISTS messages_fts USING fts5(text, tokenize='trigram');
        CREATE TABLE IF NOT EXISTS source_status (
            source TEXT PRIMARY KEY,
            detected INTEGER NOT NULL DEFAULT 0,
            root TEXT,
            session_count INTEGER NOT NULL DEFAULT 0,
            error_count INTEGER NOT NULL DEFAULT 0,
            legacy_count INTEGER NOT NULL DEFAULT 0,
            last_sync_at INTEGER NOT NULL DEFAULT 0
        );
        CREATE TABLE IF NOT EXISTS sync_errors (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            source TEXT NOT NULL,
            path TEXT,
            message TEXT NOT NULL,
            at INTEGER NOT NULL
        );
        CREATE TABLE IF NOT EXISTS chunks (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            session_id INTEGER NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
            message_id INTEGER NOT NULL,
            text TEXT NOT NULL,
            vec BLOB,
            dim INTEGER
        );
        CREATE INDEX IF NOT EXISTS idx_chunks_session ON chunks(session_id);
        CREATE TABLE IF NOT EXISTS meta (key TEXT PRIMARY KEY, value TEXT);
        ",
    )?;
    Ok(())
}

pub fn set_meta(conn: &Connection, key: &str, value: &str) -> Result<()> {
    conn.execute(
        "INSERT INTO meta(key, value) VALUES (?1, ?2) ON CONFLICT(key) DO UPDATE SET value=excluded.value",
        params![key, value],
    )?;
    Ok(())
}

pub fn get_meta(conn: &Connection, key: &str) -> Result<Option<String>> {
    let v = conn
        .query_row("SELECT value FROM meta WHERE key=?1", params![key], |r| r.get::<_, String>(0))
        .optional()?;
    Ok(v)
}

pub fn file_sig(path: &Path) -> (u64, i64) {
    match std::fs::metadata(path) {
        Ok(m) => {
            let mtime = m
                .modified()
                .map(sys_time_ms)
                .unwrap_or(0);
            (m.len(), mtime)
        }
        Err(_) => (0, 0),
    }
}

pub fn fingerprint(s: &RawSession) -> String {
    use sha2::{Digest, Sha256};
    let mut h = Sha256::new();
    h.update(b"v1\0");
    h.update(s.source.as_bytes());
    h.update(b"\0");
    h.update(s.source_id.as_bytes());
    h.update(b"\0");
    h.update(s.title.as_bytes());
    h.update(b"\0");
    h.update(s.project.clone().unwrap_or_default().as_bytes());
    h.update(b"\0");
    h.update(s.created_at.to_le_bytes());
    h.update(s.updated_at.to_le_bytes());
    h.update([s.archived as u8]);
    for m in &s.messages {
        h.update(b"\x1e");
        h.update(m.role.as_bytes());
        h.update(b"\x1f");
        h.update(m.ts.to_le_bytes());
        h.update(b"\x1f");
        h.update(m.text.as_bytes());
    }
    let out = h.finalize();
    let mut s = String::with_capacity(64);
    for b in out {
        s.push_str(&format!("{:02x}", b));
    }
    s
}

/// (id, fingerprint, source_size, source_mtime, missing)
pub fn session_row(conn: &Connection, source: &str, source_id: &str) -> Result<Option<(i64, String, i64, i64, i64)>> {
    let row = conn
        .query_row(
            "SELECT id, fingerprint, source_size, source_mtime, missing FROM sessions WHERE source=?1 AND source_id=?2",
            params![source, source_id],
            |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?, r.get::<_, i64>(2)?, r.get::<_, i64>(3)?, r.get::<_, i64>(4)?)),
        )
        .optional()?;
    Ok(row)
}

pub fn update_session_sig(conn: &Connection, id: i64, size: u64, mtime: i64) -> Result<()> {
    conn.execute(
        "UPDATE sessions SET source_size=?2, source_mtime=?3, synced_at=?4, missing=0 WHERE id=?1",
        params![id, size as i64, mtime, now_ms()],
    )?;
    Ok(())
}

/// Insert or update a session. Returns (session_id, fingerprint_changed).
pub fn upsert_session(conn: &Connection, s: &RawSession, fp: &str, size: u64, mtime: i64) -> Result<(i64, bool)> {
    let now = now_ms();
    let existing = session_row(conn, &s.source, &s.source_id)?;
    let mut changed = true;
    let sid = if let Some((id, old_fp, _, _, _)) = existing {
        if old_fp != fp {
            // Replace messages: remove FTS rows first.
            let ids: Vec<i64> = {
                let mut stmt = conn.prepare("SELECT id FROM messages WHERE session_id=?1")?;
                let it = stmt.query_map(params![id], |r| r.get::<_, i64>(0))?;
                let mut v = Vec::new();
                for x in it {
                    v.push(x?);
                }
                v
            };
            {
                let mut stmt = conn.prepare("DELETE FROM messages_fts WHERE rowid=?1")?;
                for mid in &ids {
                    stmt.execute(params![mid])?;
                }
            }
            conn.execute("DELETE FROM chunks WHERE session_id=?1", params![id])?;
            conn.execute("DELETE FROM messages WHERE session_id=?1", params![id])?;
            conn.execute(
                "UPDATE sessions SET title=?2, project=?3, source_path=?4, created_at=?5, updated_at=?6, archived=?7, message_count=?8, fingerprint=?9, source_size=?10, source_mtime=?11, synced_at=?12, missing=0 WHERE id=?1",
                params![id, s.title, s.project, s.source_path, s.created_at, s.updated_at, s.archived as i64, s.messages.len() as i64, fp, size as i64, mtime, now],
            )?;
            insert_messages(conn, id, &s.messages)?;
        } else {
            changed = false;
            conn.execute(
                "UPDATE sessions SET source_size=?2, source_mtime=?3, synced_at=?4, missing=0 WHERE id=?1",
                params![id, size as i64, mtime, now],
            )?;
        }
        id
    } else {
        conn.execute(
            "INSERT INTO sessions(source, source_id, title, project, source_path, created_at, updated_at, archived, message_count, fingerprint, source_size, source_mtime, synced_at, missing) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,0)",
            params![s.source, s.source_id, s.title, s.project, s.source_path, s.created_at, s.updated_at, s.archived as i64, s.messages.len() as i64, fp, size as i64, mtime, now],
        )?;
        let id = conn.last_insert_rowid();
        insert_messages(conn, id, &s.messages)?;
        id
    };
    Ok((sid, changed))
}

fn insert_messages(conn: &Connection, sid: i64, msgs: &[RawMessage]) -> Result<()> {
    // Cap stored text so pathological blobs do not blow up the archive.
    const MAX_TEXT: usize = 400_000;
    let mut insert = conn.prepare("INSERT INTO messages(session_id, idx, role, text, ts) VALUES (?1, ?2, ?3, ?4, ?5)")?;
    let mut fts = conn.prepare("INSERT INTO messages_fts(rowid, text) VALUES (?1, ?2)")?;
    for (i, m) in msgs.iter().enumerate() {
        let mut text = m.text.clone();
        if text.chars().count() > MAX_TEXT {
            text = crate::util::truncate_chars(&text, MAX_TEXT);
        }
        insert.execute(params![sid, i as i64, m.role, text, m.ts])?;
        let mid = conn.last_insert_rowid();
        fts.execute(params![mid, text])?;
    }
    Ok(())
}

pub fn touch_source_status(
    conn: &Connection,
    source: &str,
    detected: bool,
    root: Option<&str>,
    session_count: i64,
    error_count: i64,
    legacy_count: i64,
    last_sync_at: i64,
) -> Result<()> {
    conn.execute(
        "INSERT INTO source_status(source, detected, root, session_count, error_count, legacy_count, last_sync_at) VALUES (?1,?2,?3,?4,?5,?6,?7)
         ON CONFLICT(source) DO UPDATE SET detected=excluded.detected, root=excluded.root, session_count=excluded.session_count, error_count=excluded.error_count, legacy_count=excluded.legacy_count, last_sync_at=excluded.last_sync_at",
        params![source, detected as i64, root, session_count, error_count, legacy_count, last_sync_at],
    )?;
    Ok(())
}

/// Remove all archived data for one source (used when the user turns its reading off).
/// Native session files are never touched.
pub fn purge_source(conn: &Connection, source: &str) -> Result<usize> {
    conn.execute(
        "DELETE FROM messages_fts WHERE rowid IN (SELECT m.id FROM messages m JOIN sessions s ON s.id = m.session_id WHERE s.source=?1)",
        params![source],
    )?;
    conn.execute("DELETE FROM chunks WHERE session_id IN (SELECT id FROM sessions WHERE source=?1)", params![source])?;
    conn.execute("DELETE FROM messages WHERE session_id IN (SELECT id FROM sessions WHERE source=?1)", params![source])?;
    let removed = conn.execute("DELETE FROM sessions WHERE source=?1", params![source])?;
    conn.execute("DELETE FROM source_status WHERE source=?1", params![source])?;
    conn.execute("DELETE FROM sync_errors WHERE source=?1", params![source])?;
    Ok(removed)
}

/// Purge archived data for every source not present in keep.
pub fn purge_except(conn: &Connection, keep: &[String]) -> Result<Vec<String>> {
    let mut stmt = conn.prepare(
        "SELECT source FROM sessions UNION SELECT source FROM source_status UNION SELECT source FROM sync_errors",
    )?;
    let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
    let mut all: Vec<String> = Vec::new();
    for r in rows {
        let s = r?;
        if !all.contains(&s) {
            all.push(s);
        }
    }
    drop(stmt);
    let mut purged = Vec::new();
    for src in all {
        if !keep.iter().any(|k| k == &src) {
            purge_source(conn, &src)?;
            purged.push(src);
        }
    }
    Ok(purged)
}
