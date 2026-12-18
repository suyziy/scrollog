use super::{any_ms, base_session, db_sig, open_read_only, sqlite_tables, Source};
use crate::model::{Candidate, DiscoverResult, RawMessage, RawSession, SourceError};
use crate::util::{env_path, home_dir};
use anyhow::{anyhow, bail, Result};
use rusqlite::{params, OptionalExtension, Row};
use serde_json::Value;
use std::path::PathBuf;

pub struct OpencodeSource;

pub fn opencode_db_path() -> Option<PathBuf> {
    if let Some(p) = env_path("OPENCODE_DB") {
        let p = if p.is_dir() { p.join("opencode.db") } else { p };
        return p.is_file().then_some(p);
    }
    let data = env_path("XDG_DATA_HOME").unwrap_or_else(|| home_dir().join(".local").join("share"));
    let p = data.join("opencode").join("opencode.db");
    p.is_file().then_some(p)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Layout {
    Legacy,
    V2,
}

fn detect_layout(conn: &rusqlite::Connection) -> Result<Layout> {
    let tables = sqlite_tables(conn);
    if tables.iter().any(|t| t == "session_v2") {
        Ok(Layout::V2)
    } else if tables.iter().any(|t| t == "session") {
        Ok(Layout::Legacy)
    } else {
        bail!("no OpenCode session table found")
    }
}

fn text_or(v: Option<&Value>, key: &str) -> String {
    v.and_then(|x| x.get(key)).and_then(|x| x.as_str()).unwrap_or("").to_string()
}

fn join_text_blocks(content: Option<&Value>) -> String {
    match content {
        Some(Value::Array(items)) => {
            let mut out: Vec<String> = Vec::new();
            for b in items {
                if b.get("type").and_then(|v| v.as_str()) == Some("text") {
                    if let Some(t) = b.get("text").and_then(|v| v.as_str()) {
                        if !t.is_empty() {
                            out.push(t.to_string());
                        }
                    }
                }
            }
            out.join("\n\n")
        }
        Some(Value::String(s)) => s.clone(),
        _ => String::new(),
    }
}

impl Source for OpencodeSource {
    fn name(&self) -> &'static str {
        "opencode"
    }
    fn label(&self) -> &'static str {
        "OpenCode"
    }
    fn kind(&self) -> &'static str {
        "sqlite"
    }

    fn discover(&self) -> DiscoverResult {
        let mut res = DiscoverResult::default();
        let Some(db_path) = opencode_db_path() else { return res };
        res.detected = true;
        res.root = Some(db_path.to_string_lossy().to_string());
        let conn = match open_read_only(&db_path) {
            Ok(c) => c,
            Err(e) => {
                res.errors.push(SourceError { source_id: None, path: db_path.to_string_lossy().to_string(), message: e.to_string() });
                return res;
            }
        };
        let layout = match detect_layout(&conn) {
            Ok(l) => l,
            Err(e) => {
                res.errors.push(SourceError { source_id: None, path: db_path.to_string_lossy().to_string(), message: e.to_string() });
                return res;
            }
        };
        let table = match layout { Layout::Legacy => "session", Layout::V2 => "session_v2" };
        let sql = format!("SELECT id FROM {table} ORDER BY time_created, id");
        let mut stmt = match conn.prepare(&sql) {
            Ok(s) => s,
            Err(e) => {
                res.errors.push(SourceError { source_id: None, path: db_path.to_string_lossy().to_string(), message: e.to_string() });
                return res;
            }
        };
        let ids: Vec<String> = match stmt.query_map([], |r| r.get::<_, String>(0)) {
            Ok(rows) => rows.flatten().collect(),
            Err(e) => {
                res.errors.push(SourceError { source_id: None, path: db_path.to_string_lossy().to_string(), message: e.to_string() });
                return res;
            }
        };
        let (size, mtime_ms) = db_sig(&db_path);
        for sid in ids {
            res.candidates.push(Candidate {
                source_id: sid,
                path: db_path.clone(),
                size,
                mtime_ms,
                skip_reason: None,
            });
        }
        res
    }

    fn load(&self, cand: &Candidate) -> Result<Option<RawSession>> {
        let conn = open_read_only(&cand.path)?;
        let layout = detect_layout(&conn)?;
        let s = match layout {
            Layout::Legacy => load_legacy(&conn, cand)?,
            Layout::V2 => load_v2(&conn, cand)?,
        };
        Ok(Some(s))
    }
}

fn load_legacy(conn: &rusqlite::Connection, cand: &Candidate) -> Result<RawSession> {
    let sid = cand.source_id.as_str();
    let (version, title, directory, time_created, time_updated, time_archived): (String, Option<String>, Option<String>, Option<i64>, Option<i64>, Option<i64>) = conn
        .query_row(
            "SELECT version, title, directory, time_created, time_updated, time_archived FROM session WHERE id=?1",
            params![sid],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?)),
        )
        .optional()?
        .ok_or_else(|| anyhow!("unknown OpenCode session: {sid}"))?;
    if !version.starts_with("1.") {
        // Some legacy builds omit/blank the version; accept only when clearly 1.x or empty.
        if !version.is_empty() {
            bail!("unsupported OpenCode legacy version: {version}");
        }
    }
    let mut mstmt = conn.prepare("SELECT id, time_created, data FROM message WHERE session_id=?1 ORDER BY time_created, id")?;
    let msg_rows: Vec<(String, Option<i64>, String)> = mstmt
        .query_map(params![sid], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
        .collect::<std::result::Result<Vec<_>, _>>()?;
    let mut pstmt = conn.prepare("SELECT id, message_id, session_id, data FROM part WHERE session_id=?1 OR message_id IN (SELECT id FROM message WHERE session_id=?1) ORDER BY id")?;
    let mut parts: std::collections::HashMap<String, Vec<Value>> = std::collections::HashMap::new();
    let prow = pstmt.query_map(params![sid], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?, r.get::<_, String>(3)?)))?;
    for row in prow {
        let (_pid, mid, psid, data) = row?;
        if psid != sid {
            continue;
        }
        if let Ok(v) = serde_json::from_str::<Value>(&data) {
            parts.entry(mid).or_default().push(v);
        }
    }

    let mut messages: Vec<RawMessage> = Vec::new();
    let mut markers: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut parent_of: std::collections::HashMap<String, String> = std::collections::HashMap::new();
    let mut info_of: std::collections::HashMap<String, Value> = std::collections::HashMap::new();
    for (mid, _tc, data) in &msg_rows {
        if let Ok(v) = serde_json::from_str::<Value>(data) {
            if let Some(p) = v.get("parentID").and_then(|x| x.as_str()) {
                parent_of.insert(mid.clone(), p.to_string());
            }
            info_of.insert(mid.clone(), v);
        }
    }
    // First pass: mark compaction markers.
    for (mid, _tc, _data) in &msg_rows {
        if let Some(ps) = parts.get(mid) {
            for p in ps {
                if p.get("type").and_then(|v| v.as_str()) == Some("compaction") {
                    markers.insert(mid.clone());
                }
            }
        }
    }
    for (mid, tc, _data) in &msg_rows {
        let info = info_of.get(mid).cloned().unwrap_or(Value::Null);
        let role = info.get("role").and_then(|v| v.as_str()).unwrap_or("");
        if role != "user" && role != "assistant" {
            continue;
        }
        let ts = tc.and_then(|t| any_ms(&Value::from(t))).unwrap_or(0);
        let mut texts: Vec<String> = Vec::new();
        let mut synthetic = false;
        let mut has_compaction_marker = false;
        for p in parts.get(mid).map(|v| v.as_slice()).unwrap_or(&[]) {
            let typ = p.get("type").and_then(|v| v.as_str()).unwrap_or("");
            match typ {
                "compaction" => {
                    has_compaction_marker = true;
                }
                "text" | "reasoning" => {
                    if p.get("ignored").and_then(|v| v.as_bool()) == Some(true) {
                        continue;
                    }
                    if role == "assistant" {
                        if typ == "text" {
                            if let Some(t) = p.get("text").and_then(|v| v.as_str()) {
                                if !t.trim().is_empty() {
                                    texts.push(t.to_string());
                                }
                            }
                        }
                    } else if typ == "text" {
                        if let Some(t) = p.get("text").and_then(|v| v.as_str()) {
                            if p.get("synthetic").and_then(|v| v.as_bool()) == Some(true) {
                                synthetic = true;
                            }
                            if !t.is_empty() {
                                texts.push(t.to_string());
                            }
                        }
                    }
                }
                "file" if role == "user" => {
                    let name = p.get("filename").and_then(|v| v.as_str()).unwrap_or("attachment");
                    texts.push(format!("[OpenCode 历史附件引用：{name}；内容未迁入]"));
                }
                "subtask" if role == "user" => {
                    if let Some(prompt) = p.get("prompt").and_then(|v| v.as_str()) {
                        texts.push(format!("[OpenCode 历史子任务；仅供参考]\n{prompt}"));
                    }
                    synthetic = true;
                }
                "step-start" | "step-finish" | "snapshot" | "patch" | "agent" | "retry" | "tool" | "file" | "subtask" => {}
                _ => {}
            }
        }
        if role == "user" {
            if markers.contains(mid) || has_compaction_marker {
                continue;
            }
            let mut text = texts.join("\n");
            if synthetic {
                text = format!("[OpenCode 历史合成上下文；仅供参考]\n{text}");
            }
            if text.trim().is_empty() {
                continue;
            }
            messages.push(RawMessage { role: "user".into(), text, ts });
        } else {
            // Assistant summary produced by a compaction request becomes a summary record.
            let is_summary = info.get("summary").is_some() && !info.get("summary").map(|v| v.is_null()).unwrap_or(true);
            let failed = info.get("error").is_some_and(|v| !v.is_null());
            if is_summary {
                if failed {
                    continue;
                }
                let parent_ok = parent_of.get(mid).map(|p| markers.contains(p)).unwrap_or(false);
                if !parent_ok {
                    continue;
                }
                let text = texts.join("\n");
                if text.trim().is_empty() {
                    continue;
                }
                messages.push(RawMessage { role: "summary".into(), text: format!("[OpenCode 历史压缩摘要]\n{text}"), ts });
                continue;
            }
            let mut text = texts.join("\n\n");
            if let Some(err) = info.get("error").filter(|v| !v.is_null()) {
                let es = err.as_str().map(|s| s.to_string()).unwrap_or_else(|| err.to_string());
                if !es.trim().is_empty() {
                    if !text.is_empty() {
                        text.push_str("\n\n");
                    }
                    text.push_str("[OpenCode 历史助手错误]\n");
                    text.push_str(&es);
                }
            }
            if text.trim().is_empty() {
                continue;
            }
            messages.push(RawMessage { role: "assistant".into(), text, ts });
        }
    }
    if messages.is_empty() {
        bail!("OpenCode session has no readable conversation");
    }
    let mut s = base_session("opencode", sid, &cand.path);
    s.title = title.unwrap_or_default();
    s.project = directory;
    s.created_at = time_created.and_then(|t| any_ms(&Value::from(t))).unwrap_or(0);
    s.updated_at = time_updated.and_then(|t| any_ms(&Value::from(t))).unwrap_or(0);
    s.archived = time_archived.is_some();
    s.messages = messages;
    s.finalize();
    Ok(s)
}

fn load_v2(conn: &rusqlite::Connection, cand: &Candidate) -> Result<RawSession> {
    let sid = cand.source_id.as_str();
    let (title, directory, version, time_created, time_updated, time_archived): (Option<String>, Option<String>, Option<String>, Option<i64>, Option<i64>, Option<i64>) = conn
        .query_row(
            "SELECT title, directory, version, time_created, time_updated, time_archived FROM session_v2 WHERE id=?1",
            params![sid],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?)),
        )
        .optional()?
        .ok_or_else(|| anyhow!("unknown OpenCode session: {sid}"))?;
    if let Some(v) = version.as_deref() {
        if !v.is_empty() && !v.starts_with("2.") {
            bail!("unsupported OpenCode session version: {v}");
        }
    }
    let mut stmt = conn.prepare("SELECT type, seq, time_created, data FROM session_message WHERE session_id=?1 ORDER BY seq, id")?;
    let rows: Vec<(String, Option<i64>, Option<i64>, String)> = stmt
        .query_map(params![sid], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?
        .collect::<std::result::Result<Vec<_>, _>>()?;
    let mut messages: Vec<RawMessage> = Vec::new();
    for (typ, _seq, tc, data_str) in rows {
        let Ok(data) = serde_json::from_str::<Value>(&data_str) else { continue };
        let ts = tc.and_then(|t| any_ms(&Value::from(t))).unwrap_or(0);
        match typ.as_str() {
            "user" => {
                let mut text = text_or(Some(&data), "text");
                if text.trim().is_empty() {
                    continue;
                }
                if let Some(files) = data.get("files").and_then(|v| v.as_array()) {
                    for f in files {
                        let name = f.get("name").and_then(|v| v.as_str()).unwrap_or("attachment");
                        text.push_str(&format!("\n[OpenCode 历史附件引用：{name}；内容未迁入]"));
                    }
                }
                messages.push(RawMessage { role: "user".into(), text, ts });
            }
            "synthetic" => {
                let text = text_or(Some(&data), "text");
                if text.trim().is_empty() {
                    continue;
                }
                messages.push(RawMessage { role: "user".into(), text: format!("[OpenCode 历史上下文；仅供参考]\n{text}"), ts });
            }
            "assistant" => {
                let mut text = join_text_blocks(data.get("content"));
                if let Some(err) = data.get("error").filter(|v| !v.is_null()) {
                    let es = err.as_str().map(|s| s.to_string()).unwrap_or_else(|| err.to_string());
                    if !es.trim().is_empty() {
                        if !text.is_empty() {
                            text.push_str("\n\n");
                        }
                        text.push_str("[OpenCode 历史助手错误]\n");
                        text.push_str(&es);
                    }
                }
                if text.trim().is_empty() {
                    continue;
                }
                messages.push(RawMessage { role: "assistant".into(), text, ts });
            }
            "compaction" => {
                let status = data.get("status").and_then(|v| v.as_str()).unwrap_or("");
                if status == "failed" {
                    continue;
                }
                if status != "completed" {
                    continue;
                }
                let summary = text_or(Some(&data), "summary");
                if summary.trim().is_empty() {
                    continue;
                }
                let recent = text_or(Some(&data), "recent");
                let mut text = format!("[OpenCode 历史压缩摘要]\n{summary}");
                if !recent.trim().is_empty() {
                    text.push_str(&format!("\n[保留的近期上下文]\n{recent}"));
                }
                messages.push(RawMessage { role: "summary".into(), text, ts });
            }
            _ => {}
        }
    }
    if messages.is_empty() {
        bail!("OpenCode session has no readable conversation");
    }
    let mut s = base_session("opencode", sid, &cand.path);
    s.title = title.unwrap_or_default();
    s.project = directory;
    s.created_at = time_created.and_then(|t| any_ms(&Value::from(t))).unwrap_or(0);
    s.updated_at = time_updated.and_then(|t| any_ms(&Value::from(t))).unwrap_or(0);
    s.archived = time_archived.is_some();
    s.messages = messages;
    s.finalize();
    Ok(s)
}

#[allow(dead_code)]
fn _unused(_: &Row) {}
