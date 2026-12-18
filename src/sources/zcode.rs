use super::{any_ms, base_session, db_sig, open_read_only, query_json, Source};
use crate::model::{Candidate, DiscoverResult, RawMessage, RawSession, SourceError};
use crate::util::{clean_title, home_dir};
use anyhow::{anyhow, bail, Result};
use rusqlite::Connection;
use serde_json::{Map, Value};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

const TASK_LIST_TYPES: &[&str] = &["interactive", "fork", "workflow_parent"];
const INTERNAL_TYPES: &[&str] = &["subagent_child", "workflow_child", "nested_workflow_child", "selection_side_chat"];

pub struct ZcodeSource;

fn zcode_db_path() -> PathBuf {
    home_dir().join(".zcode").join("cli").join("db").join("db.sqlite")
}

fn tasks_index_path(db: &Path) -> PathBuf {
    db.parent().and_then(|p| p.parent()).and_then(|p| p.parent()).map(|p| p.join("v2").join("tasks-index.sqlite")).unwrap_or_else(|| db.to_path_buf())
}

fn str_of<'a>(m: &'a Map<String, Value>, key: &str) -> Option<&'a str> {
    m.get(key).and_then(|v| v.as_str())
}

fn truthy(v: Option<&Value>) -> bool {
    match v {
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_i64().map(|x| x != 0).unwrap_or(true),
        Some(Value::String(s)) => !s.is_empty() && s != "0" && s != "false",
        _ => false,
    }
}

fn task_kind_ok(row: &Map<String, Value>) -> std::result::Result<bool, String> {
    let kind = match row.get("task_type") {
        Some(Value::String(s)) if !s.is_empty() => s.as_str(),
        Some(Value::Null) | None => "interactive",
        Some(other) => return Err(format!("unknown ZCode session task_type: {other}")),
    };
    if TASK_LIST_TYPES.contains(&kind) {
        Ok(true)
    } else if INTERNAL_TYPES.contains(&kind) {
        Ok(false)
    } else {
        Err(format!("unknown ZCode session task_type: {kind}"))
    }
}

fn load_desktop(db: &Path) -> Result<HashMap<String, Map<String, Value>>> {
    let mut out = HashMap::new();
    let idx = tasks_index_path(db);
    if !idx.is_file() {
        return Ok(out);
    }
    let conn = open_read_only(&idx)?;
    let rows = query_json(&conn, "SELECT task_id, title, archived, deleted FROM tasks", &[])?;
    for row in rows {
        if let Some(sid) = str_of(&row, "task_id") {
            out.insert(sid.to_string(), row);
        }
    }
    Ok(out)
}

impl Source for ZcodeSource {
    fn name(&self) -> &'static str {
        "zcode"
    }
    fn label(&self) -> &'static str {
        "ZCode"
    }
    fn kind(&self) -> &'static str {
        "sqlite"
    }

    fn discover(&self) -> DiscoverResult {
        let mut res = DiscoverResult::default();
        let db_path = zcode_db_path();
        if !db_path.is_file() {
            return res;
        }
        res.detected = true;
        res.root = Some(db_path.to_string_lossy().to_string());
        let desktop = match load_desktop(&db_path) {
            Ok(d) => d,
            Err(e) => {
                res.errors.push(SourceError { source_id: None, path: tasks_index_path(&db_path).to_string_lossy().to_string(), message: e.to_string() });
                HashMap::new()
            }
        };
        let conn = match open_read_only(&db_path) {
            Ok(c) => c,
            Err(e) => {
                res.errors.push(SourceError { source_id: None, path: db_path.to_string_lossy().to_string(), message: e.to_string() });
                return res;
            }
        };
        let rows = match query_json(&conn, "SELECT * FROM session ORDER BY time_created, id", &[]) {
            Ok(r) => r,
            Err(e) => {
                res.errors.push(SourceError { source_id: None, path: db_path.to_string_lossy().to_string(), message: e.to_string() });
                return res;
            }
        };
        let mut seen: HashMap<String, Option<Map<String, Value>>> = HashMap::new();
        for row in rows {
            let sid = match str_of(&row, "id") {
                Some(s) if !s.is_empty() => s.to_string(),
                _ => {
                    res.errors.push(SourceError { source_id: None, path: db_path.to_string_lossy().to_string(), message: "invalid ZCode session identity".into() });
                    continue;
                }
            };
            if seen.contains_key(&sid) {
                res.errors.push(SourceError { source_id: Some(sid.clone()), path: db_path.to_string_lossy().to_string(), message: format!("ambiguous ZCode session identity: {sid}") });
                seen.insert(sid, None);
                continue;
            }
            seen.insert(sid, Some(row));
        }
        let (size, mtime_ms) = db_sig(&db_path);
        let mut ids: Vec<String> = Vec::new();
        for (sid, row) in seen {
            let Some(row) = row else { continue };
            match task_kind_ok(&row) {
                Ok(true) => {}
                Ok(false) => continue,
                Err(msg) => {
                    res.errors.push(SourceError { source_id: Some(sid), path: db_path.to_string_lossy().to_string(), message: msg });
                    continue;
                }
            }
            if desktop.get(&sid).map(|t| truthy(t.get("deleted"))).unwrap_or(false) {
                continue;
            }
            ids.push(sid);
        }
        ids.sort();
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
        let conn: Connection = open_read_only(&cand.path)?;
        let sid = cand.source_id.as_str();
        let rows = query_json(&conn, "SELECT * FROM session WHERE id=?1", &[&sid])?;
        if rows.len() != 1 {
            bail!("unknown or ambiguous ZCode session: {sid}");
        }
        let session = &rows[0];
        if !task_kind_ok(session).map_err(|m| anyhow!(m))? {
            return Ok(None);
        }
        let desktop = load_desktop(&cand.path).unwrap_or_default();
        let task = desktop.get(sid);
        if task.map(|t| truthy(t.get("deleted"))).unwrap_or(false) {
            return Ok(None);
        }
        let msg_rows = query_json(
            &conn,
            "SELECT * FROM message WHERE session_id=?1 ORDER BY COALESCE(sequence, time_created), time_created, id",
            &[&sid],
        )?;
        let mut messages: Vec<RawMessage> = Vec::new();
        for mrow in &msg_rows {
            let mid = str_of(mrow, "id").unwrap_or("");
            if mid.is_empty() {
                continue;
            }
            let data: Value = match mrow.get("data").and_then(|v| v.as_str()) {
                Some(s) => serde_json::from_str(s).unwrap_or(Value::Null),
                None => Value::Null,
            };
            let role = data.get("role").and_then(|v| v.as_str()).unwrap_or("");
            if role != "user" && role != "assistant" {
                continue;
            }
            let parts = query_json(
                &conn,
                "SELECT * FROM part WHERE session_id=?1 AND message_id=?2 ORDER BY COALESCE(sequence, time_created), time_created, id",
                &[&sid, &mid],
            )?;
            let mut texts: Vec<String> = Vec::new();
            let mut synthetic = false;
            for prow in &parts {
                let pdata: Value = match prow.get("data").and_then(|v| v.as_str()) {
                    Some(s) => serde_json::from_str(s).unwrap_or(Value::Null),
                    None => Value::Null,
                };
                let typ = pdata.get("type").and_then(|v| v.as_str()).unwrap_or("");
                if typ != "text" {
                    continue;
                }
                if truthy(pdata.get("ignored")) {
                    continue;
                }
                if let Some(t) = pdata.get("text").and_then(|v| v.as_str()) {
                    if t.trim().is_empty() {
                        continue;
                    }
                    if role == "user" && truthy(pdata.get("synthetic")) {
                        synthetic = true;
                    }
                    texts.push(t.to_string());
                }
            }
            let mut text = if role == "user" { texts.join("\n") } else { texts.join("\n\n") };
            if text.trim().is_empty() {
                continue;
            }
            if role == "user" && synthetic {
                text = format!("[ZCode 历史合成上下文；仅供参考]\n{text}");
            }
            if role == "assistant" {
                if let Some(err) = data.get("error").filter(|e| !e.is_null()) {
                    let es = err.as_str().map(|s| s.to_string()).unwrap_or_else(|| err.to_string());
                    if !es.trim().is_empty() {
                        text.push_str(&format!("\n\n[ZCode 历史助手错误]\n{es}"));
                    }
                }
            }
            let ts = mrow.get("time_created").and_then(any_ms).unwrap_or(0);
            messages.push(RawMessage { role: role.to_string(), text, ts });
        }
        if messages.is_empty() {
            bail!("ZCode session has no readable conversation");
        }
        let mut title = String::new();
        if let Some(t) = task.and_then(|t| t.get("title")).and_then(|v| v.as_str()) {
            if !t.trim().is_empty() {
                title = t.trim().to_string();
            }
        }
        if title.is_empty() {
            if let Some(t) = str_of(session, "title") {
                if !t.trim().is_empty() {
                    title = t.trim().to_string();
                }
            }
        }
        let archived = match task {
            Some(t) => truthy(t.get("archived")),
            None => session.get("time_archived").map(|v| !v.is_null() && v.as_str() != Some("")).unwrap_or(false),
        };
        let mut s = base_session("zcode", sid, &cand.path);
        s.title = title;
        s.project = str_of(session, "directory").map(|s| s.to_string());
        s.created_at = session.get("time_created").and_then(any_ms).unwrap_or(0);
        s.updated_at = session.get("time_updated").and_then(any_ms).unwrap_or(0);
        s.archived = archived;
        if s.title.is_empty() {
            if let Some(first) = messages.iter().find(|m| m.role == "user") {
                s.title = clean_title(&first.text);
            }
        }
        s.messages = messages;
        s.finalize();
        Ok(Some(s))
    }
}
