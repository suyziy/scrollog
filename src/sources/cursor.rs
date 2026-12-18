use super::{any_ms, base_session, db_sig, open_read_only, query_json, sqlite_tables, Source};
use crate::model::{Candidate, DiscoverResult, RawMessage, RawSession};
use crate::util::{clean_title, env_path, home_dir};
use anyhow::{bail, Result};
use rusqlite::types::ValueRef;
use rusqlite::{params, OptionalExtension};
use serde_json::Value;
use std::collections::HashSet;
use std::path::PathBuf;

/// Cursor support is EXPERIMENTAL: it reads the VS Code-style state.vscdb
/// (cursorDiskKV composer/bubble records or the legacy aichat chatdata blob).
pub struct CursorSource;

fn db_path() -> Option<PathBuf> {
    if let Some(p) = env_path("CURSOR_STATE_DB") {
        return p.is_file().then_some(p);
    }
    let home = home_dir();
    let candidates: Vec<PathBuf> = if cfg!(windows) {
        let appdata = env_path("APPDATA").unwrap_or_else(|| home.join("AppData").join("Roaming"));
        vec![appdata.join("Cursor").join("User").join("globalStorage").join("state.vscdb")]
    } else if cfg!(target_os = "macos") {
        vec![home.join("Library").join("Application Support").join("Cursor").join("User").join("globalStorage").join("state.vscdb")]
    } else {
        let config = env_path("XDG_CONFIG_HOME").unwrap_or_else(|| home.join(".config"));
        vec![config.join("Cursor").join("User").join("globalStorage").join("state.vscdb")]
    };
    candidates.into_iter().find(|p| p.is_file())
}

fn value_text(v: &Value) -> Option<String> {
    match v {
        Value::String(s) => Some(s.clone()),
        Value::Null => None,
        other => Some(other.to_string()),
    }
}

fn cell_text(conn: &rusqlite::Connection, sql: &str, params: &[&dyn rusqlite::ToSql]) -> Result<Option<String>> {
    let text = conn
        .query_row(sql, rusqlite::params_from_iter(params.iter()), |row| {
            Ok(match row.get_ref(0)? {
                ValueRef::Null => None,
                ValueRef::Text(t) => Some(String::from_utf8_lossy(t).to_string()),
                ValueRef::Blob(b) => Some(String::from_utf8_lossy(b).to_string()),
                ValueRef::Integer(n) => Some(n.to_string()),
                ValueRef::Real(f) => Some(f.to_string()),
            })
        })
        .optional()?
        .flatten();
    Ok(text)
}

fn parse_messages_from_value_array(arr: &[Value]) -> Vec<RawMessage> {
    let mut out = Vec::new();
    for item in arr {
        let typ = item.get("type").and_then(|v| v.as_i64()).or_else(|| item.get("type").and_then(|v| v.as_str()).and_then(|s| s.parse().ok()));
        let role = match typ {
            Some(1) => "user",
            Some(2) => "assistant",
            _ => match item.get("role").and_then(|v| v.as_str()) {
                Some("user") => "user",
                Some("assistant") => "assistant",
                _ => continue,
            },
        };
        let text = item
            .get("text")
            .and_then(value_text)
            .or_else(|| item.get("rawText").and_then(value_text))
            .or_else(|| item.get("content").and_then(value_text))
            .unwrap_or_default();
        if text.trim().is_empty() {
            continue;
        }
        let ts = item.get("createdAt").and_then(any_ms).unwrap_or(0);
        out.push(RawMessage { role: role.to_string(), text, ts });
    }
    out
}

fn legacy_chatdata_ids(conn: &rusqlite::Connection) -> Vec<String> {
    let mut ids = Vec::new();
    let Ok(Some(txt)) = cell_text(conn, "SELECT value FROM ItemTable WHERE key='workbench.panel.aichat.view.aichat.chatdata'", &[]) else {
        return ids;
    };
    let Ok(v) = serde_json::from_str::<Value>(&txt) else { return ids };
    if let Some(tabs) = v.get("tabs").and_then(|t| t.as_array()) {
        for (i, t) in tabs.iter().enumerate() {
            let id = t.get("id").and_then(value_text).filter(|s| !s.is_empty()).unwrap_or_else(|| format!("tab-{i}"));
            ids.push(id);
        }
    }
    ids
}

impl Source for CursorSource {
    fn name(&self) -> &'static str {
        "cursor"
    }
    fn label(&self) -> &'static str {
        "Cursor"
    }
    fn kind(&self) -> &'static str {
        "sqlite"
    }
    fn experimental(&self) -> bool {
        true
    }

    fn discover(&self) -> DiscoverResult {
        let mut res = DiscoverResult::default();
        let Some(path) = db_path() else { return res };
        res.detected = true;
        res.root = Some(path.to_string_lossy().to_string());
        let conn = match open_read_only(&path) {
            Ok(c) => c,
            Err(e) => {
                res.errors.push(crate::model::SourceError { source_id: None, path: path.to_string_lossy().to_string(), message: e.to_string() });
                return res;
            }
        };
        let tables = sqlite_tables(&conn);
        let mut ids: Vec<String> = Vec::new();
        let mut seen: HashSet<String> = HashSet::new();
        if tables.iter().any(|t| t == "cursorDiskKV") {
            if let Ok(rows) = query_json(&conn, "SELECT key FROM cursorDiskKV WHERE key LIKE 'composerData:%'", &[]) {
                for row in rows {
                    if let Some(key) = row.get("key").and_then(|v| v.as_str()) {
                        if let Some(cid) = key.strip_prefix("composerData:") {
                            if !cid.is_empty() && seen.insert(cid.to_string()) {
                                ids.push(cid.to_string());
                            }
                        }
                    }
                }
            }
        }
        if ids.is_empty() && tables.iter().any(|t| t == "ItemTable") {
            for cid in legacy_chatdata_ids(&conn) {
                if seen.insert(cid.clone()) {
                    ids.push(cid);
                }
            }
        }
        let (size, mtime_ms) = db_sig(&path);
        for sid in ids {
            res.candidates.push(Candidate { source_id: sid, path: path.clone(), size, mtime_ms, skip_reason: None });
        }
        res
    }

    fn load(&self, cand: &Candidate) -> Result<Option<RawSession>> {
        let conn = open_read_only(&cand.path)?;
        let tables = sqlite_tables(&conn);
        let sid = cand.source_id.as_str();
        let mut messages: Vec<RawMessage> = Vec::new();
        let mut title = String::new();
        let mut created_at = 0i64;
        let mut updated_at = 0i64;
        let mut found = false;
        if tables.iter().any(|t| t == "cursorDiskKV") {
            let key = format!("composerData:{sid}");
            if let Some(txt) = cell_text(&conn, "SELECT value FROM cursorDiskKV WHERE key=?1", &[&key])? {
                if let Ok(composer) = serde_json::from_str::<Value>(&txt) {
                    found = true;
                    if let Some(n) = composer.get("name").and_then(value_text).filter(|s| !s.trim().is_empty()) {
                        title = n.trim().to_string();
                    }
                    created_at = composer.get("createdAt").and_then(any_ms).unwrap_or(0);
                    updated_at = composer.get("lastUpdatedAt").and_then(any_ms).unwrap_or(0);
                    if let Some(conv) = composer.get("conversation").and_then(|c| c.as_array()) {
                        messages = parse_messages_from_value_array(conv);
                    }
                    if messages.is_empty() {
                        // Load bubble records for this composer.
                        let pattern = format!("bubbleId:{sid}:%");
                        let mut stmt = conn.prepare("SELECT value FROM cursorDiskKV WHERE key LIKE ?1 ORDER BY rowid")?;
                        let rows = stmt.query_map(params![pattern], |r| {
                            Ok(match r.get_ref(0)? {
                                ValueRef::Text(t) => Some(String::from_utf8_lossy(t).to_string()),
                                ValueRef::Blob(b) => Some(String::from_utf8_lossy(b).to_string()),
                                _ => None,
                            })
                        })?;
                        for row in rows.flatten().flatten() {
                            if let Ok(bubble) = serde_json::from_str::<Value>(&row) {
                                let typ = bubble.get("type").and_then(|v| v.as_i64());
                                let role = match typ {
                                    Some(1) => Some("user"),
                                    Some(2) => Some("assistant"),
                                    _ => match bubble.get("role").and_then(|v| v.as_str()) {
                                        Some("user") => Some("user"),
                                        Some("assistant") => Some("assistant"),
                                        _ => None,
                                    },
                                };
                                let Some(role) = role else { continue };
                                let text = bubble
                                    .get("text")
                                    .and_then(value_text)
                                    .or_else(|| bubble.get("rawText").and_then(value_text))
                                    .unwrap_or_default();
                                if text.trim().is_empty() {
                                    continue;
                                }
                                let ts = bubble.get("createdAt").and_then(any_ms).unwrap_or(0);
                                messages.push(RawMessage { role: role.to_string(), text, ts });
                            }
                        }
                    }
                }
            }
        }
        if !found && tables.iter().any(|t| t == "ItemTable") {
            if let Some(txt) = cell_text(&conn, "SELECT value FROM ItemTable WHERE key='workbench.panel.aichat.view.aichat.chatdata'", &[])? {
                if let Ok(v) = serde_json::from_str::<Value>(&txt) {
                    if let Some(tabs) = v.get("tabs").and_then(|t| t.as_array()) {
                        for (i, t) in tabs.iter().enumerate() {
                            let id = t.get("id").and_then(value_text).filter(|s| !s.is_empty()).unwrap_or_else(|| format!("tab-{i}"));
                            if id != sid {
                                continue;
                            }
                            found = true;
                            if let Some(n) = t.get("chatTitle").and_then(value_text) {
                                title = n.trim().to_string();
                            }
                            if let Some(conv) = t.get("conversation").and_then(|c| c.as_array()) {
                                messages = parse_messages_from_value_array(conv);
                            }
                            break;
                        }
                    }
                }
            }
        }
        if messages.is_empty() {
            if found {
                return Ok(None);
            }
            bail!("Cursor session has no readable conversation: {sid}");
        }
        let mut s = base_session("cursor", sid, &cand.path);
        s.title = title;
        if s.title.is_empty() {
            if let Some(first) = messages.iter().find(|m| m.role == "user") {
                s.title = clean_title(&first.text);
            }
        }
        let min_ts = messages.iter().filter(|m| m.ts > 0).map(|m| m.ts).min().unwrap_or(0);
        let max_ts = messages.iter().map(|m| m.ts).max().unwrap_or(0);
        s.created_at = if created_at > 0 { created_at } else { min_ts };
        s.updated_at = if updated_at > 0 { updated_at } else if max_ts > 0 { max_ts } else { cand.mtime_ms };
        s.messages = messages;
        s.finalize();
        Ok(Some(s))
    }
}

#[allow(dead_code)]
fn _anyhow(_: anyhow::Error) {}
