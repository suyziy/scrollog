use super::{any_ms, base_session, candidate_for};
use crate::model::{Candidate, DiscoverResult, RawMessage, RawSession, SourceError};
use crate::util::{clean_title, iso_to_ms, truncate_chars};
use anyhow::{anyhow, bail, Result};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

#[derive(Clone, Copy)]
pub struct V3Options {
    pub source: &'static str,
    pub label: &'static str,
    /// OMP allows a leading {"type":"title","v":1,...} slot.
    pub title_slot: bool,
    /// OMP excludes subagent transcripts carrying session_init.
    pub exclude_subagent_init: bool,
    pub prefix: &'static str,
}

pub fn discover_v3(root: &Path, opts: V3Options) -> DiscoverResult {
    let mut res = DiscoverResult::default();
    res.detected = true;
    res.root = Some(root.to_string_lossy().to_string());
    let mut files: Vec<PathBuf> = Vec::new();
    let read_dir = match std::fs::read_dir(root) {
        Ok(rd) => rd,
        Err(e) => {
            res.errors.push(SourceError { source_id: None, path: root.to_string_lossy().to_string(), message: e.to_string() });
            return res;
        }
    };
    let mut dirs: Vec<PathBuf> = vec![root.to_path_buf()];
    let mut entries: Vec<PathBuf> = read_dir.flatten().map(|e| e.path()).collect();
    entries.sort();
    for p in entries {
        let Ok(m) = std::fs::symlink_metadata(&p) else { continue };
        if m.file_type().is_symlink() {
            continue;
        }
        if m.is_dir() {
            dirs.push(p);
        } else if m.is_file() && p.extension().map(|e| e.eq_ignore_ascii_case("jsonl")).unwrap_or(false) {
            files.push(p);
        }
    }
    for dir in dirs.iter().skip(1) {
        if let Ok(rd) = std::fs::read_dir(dir) {
            for e in rd.flatten() {
                let p = e.path();
                let Ok(m) = std::fs::symlink_metadata(&p) else { continue };
                if m.is_file() && !m.file_type().is_symlink() && p.extension().map(|x| x.eq_ignore_ascii_case("jsonl")).unwrap_or(false) {
                    files.push(p);
                }
            }
        }
    }
    files.sort();
    let mut seen: HashSet<String> = HashSet::new();
    let mut ambiguous: HashSet<String> = HashSet::new();
    let mut ordered: Vec<(String, PathBuf)> = Vec::new();
    for path in files {
        match read_v3_header(&path, opts) {
            Ok((header, _slot)) => {
                let sid = header.get("id").and_then(|v| v.as_str()).unwrap_or("").to_string();
                if !seen.insert(sid.clone()) {
                    ambiguous.insert(sid.clone());
                    ordered.retain(|(id, _)| id != &sid);
                    res.errors.push(SourceError { source_id: Some(sid), path: path.to_string_lossy().to_string(), message: format!("ambiguous {} session ID", opts.label) });
                    continue;
                }
                ordered.push((sid, path));
            }
            Err(e) => {
                res.errors.push(SourceError { source_id: None, path: path.to_string_lossy().to_string(), message: e.to_string() });
            }
        }
    }
    ordered.retain(|(id, _)| !ambiguous.contains(id));
    ordered.sort_by(|a, b| a.0.cmp(&b.0));
    for (sid, path) in ordered {
        if let Some(c) = candidate_for(&sid, &path) {
            res.candidates.push(c);
        }
    }
    res
}

fn read_v3_header(path: &Path, opts: V3Options) -> Result<(Value, Option<Value>)> {
    let text = std::fs::read_to_string(path)?;
    let text = super::strip_bom(&text);
    let mut lines = text.lines().filter(|l| !l.trim().is_empty());
    let Some(first) = lines.next() else {
        bail!("{} session file is empty", opts.label);
    };
    let first_v: Value = serde_json::from_str(first)?;
    let title_slot = if first_v.get("type").and_then(|v| v.as_str()) == Some("title") {
        if !opts.title_slot {
            bail!("unsupported {} session format; V3 required", opts.label);
        }
        Some(first_v.clone())
    } else {
        None
    };
    let header = if title_slot.is_some() {
        let Some(second) = lines.next() else {
            bail!("{} session file lacks its header", opts.label);
        };
        serde_json::from_str::<Value>(second)?
    } else {
        first_v
    };
    if header.get("type").and_then(|v| v.as_str()) != Some("session") || header.get("version").and_then(|v| v.as_i64()) != Some(3) {
        bail!("unsupported {} session format; V3 required", opts.label);
    }
    let id = header.get("id").and_then(|v| v.as_str()).unwrap_or("");
    let cwd = header.get("cwd").and_then(|v| v.as_str()).unwrap_or("");
    if id.is_empty() || cwd.is_empty() {
        bail!("{} session lacks identity/workspace", opts.label);
    }
    if header.get("timestamp").and_then(any_ms).is_none() {
        bail!("invalid {} timestamp", opts.label);
    }
    Ok((header, title_slot))
}

fn row_ts(v: &Value) -> i64 {
    v.get("timestamp").and_then(any_ms).unwrap_or(0)
}

fn blocks_text(content: Option<&Value>, label: &str) -> String {
    match content {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Array(items)) => {
            let mut out: Vec<String> = Vec::new();
            for b in items {
                match b.get("type").and_then(|v| v.as_str()) {
                    Some("text") => {
                        if let Some(t) = b.get("text").and_then(|v| v.as_str()) {
                            if !t.trim().is_empty() {
                                out.push(t.to_string());
                            }
                        }
                    }
                    Some("image") => {
                        out.push(format!("[{label} 历史图片；图片内容未迁入]"));
                    }
                    _ => {}
                }
            }
            out.join("\n")
        }
        _ => String::new(),
    }
}

fn assistant_text(content: Option<&Value>, label: &str, err: Option<&str>) -> String {
    let mut out: Vec<String> = Vec::new();
    if let Some(Value::Array(items)) = content {
        for b in items {
            match b.get("type").and_then(|v| v.as_str()) {
                Some("text") => {
                    if let Some(t) = b.get("text").and_then(|v| v.as_str()) {
                        if !t.trim().is_empty() {
                            out.push(t.to_string());
                        }
                    }
                }
                Some("image") => out.push(format!("[{label} 历史图片；图片内容未迁入]")),
                _ => {}
            }
        }
    } else if let Some(Value::String(s)) = content {
        out.push(s.clone());
    }
    let mut text = out.join("\n\n");
    if let Some(e) = err {
        if !e.trim().is_empty() {
            if !text.is_empty() {
                text.push_str("\n\n");
            }
            text.push_str(&format!("[{label} 历史助手错误]\n{e}"));
        }
    }
    text
}

pub fn load_v3(cand: &Candidate, opts: V3Options) -> Result<Option<RawSession>> {
    let text = std::fs::read_to_string(&cand.path)?;
    let text = super::strip_bom(&text);
    let mut rows: Vec<Value> = Vec::new();
    for (i, line) in text.lines().enumerate() {
        if line.trim().is_empty() {
            continue;
        }
        let v: Value = serde_json::from_str(line).map_err(|e| anyhow!("invalid {} entry at line {}: {e}", opts.label, i + 1))?;
        if !v.is_object() {
            bail!("invalid {} entry at line {}", opts.label, i + 1);
        }
        rows.push(v);
    }
    let mut title_slot: Option<Value> = None;
    if rows.first().and_then(|r| r.get("type")).and_then(|v| v.as_str()) == Some("title") {
        if opts.title_slot {
            title_slot = Some(rows.remove(0));
        }
    }
    let Some(header) = rows.first().cloned() else {
        bail!("{} session file is empty", opts.label);
    };
    if header.get("type").and_then(|v| v.as_str()) != Some("session") || header.get("version").and_then(|v| v.as_i64()) != Some(3) {
        bail!("unsupported {} session format; V3 required", opts.label);
    }
    let sid = header.get("id").and_then(|v| v.as_str()).unwrap_or("").to_string();
    let cwd = header.get("cwd").and_then(|v| v.as_str()).unwrap_or("").to_string();
    if sid.is_empty() || cwd.is_empty() {
        bail!("{} session lacks identity/workspace", opts.label);
    }
    let created_at = row_ts(&header);
    let entries: Vec<Value> = rows[1..].to_vec();
    if opts.exclude_subagent_init && entries.iter().any(|r| r.get("type").and_then(|v| v.as_str()) == Some("session_init")) {
        return Ok(None);
    }

    // Build parent chain (last row is the leaf). Fall back to file order on a broken chain.
    let mut nodes: HashMap<String, usize> = HashMap::new();
    for (i, r) in entries.iter().enumerate() {
        if let Some(id) = r.get("id").and_then(|v| v.as_str()) {
            nodes.insert(id.to_string(), i);
        }
    }
    let path: Vec<usize>;
    let chain_ok = (|| -> Option<Vec<usize>> {
        let last = entries.last()?;
        let mut uid = last.get("id").and_then(|v| v.as_str())?.to_string();
        let mut seen: HashSet<String> = HashSet::new();
        let mut rev: Vec<usize> = Vec::new();
        loop {
            if !seen.insert(uid.clone()) {
                return None;
            }
            let &idx = nodes.get(&uid)?;
            rev.push(idx);
            let row = &entries[idx];
            let parent = row.get("parentId")?;
            if parent.is_null() {
                break;
            }
            uid = parent.as_str()?.to_string();
        }
        rev.reverse();
        Some(rev)
    })();
    path = match chain_ok {
        Some(p) if !p.is_empty() => p,
        _ => (0..entries.len()).collect(),
    };

    let mut messages: Vec<RawMessage> = Vec::new();
    let mut max_ts = created_at;
    let mut title: Option<String> = title_slot
        .as_ref()
        .and_then(|s| s.get("title").and_then(|v| v.as_str()))
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .or_else(|| header.get("title").and_then(|v| v.as_str()).map(|s| s.trim().to_string()).filter(|s| !s.is_empty()));
    for r in &entries {
        if r.get("type").and_then(|v| v.as_str()) == Some("session_info") {
            if let Some(name) = r.get("name").and_then(|v| v.as_str()) {
                if !name.trim().is_empty() {
                    title = Some(name.trim().to_string());
                }
            }
        }
    }
    let _ = &mut title;

    for idx in path {
        let r = &entries[idx];
        let typ = r.get("type").and_then(|v| v.as_str()).unwrap_or("");
        let ts = row_ts(r);
        if ts > max_ts {
            max_ts = ts;
        }
        match typ {
            "compaction" | "branch_summary" => {
                let summary = r.get("summary").and_then(|v| v.as_str()).unwrap_or("");
                if summary.trim().is_empty() {
                    continue;
                }
                let kind = if typ == "compaction" { "压缩" } else { "分支" };
                messages.push(RawMessage {
                    role: "summary".into(),
                    text: format!("[{} 历史{kind}摘要]\n{summary}", opts.prefix),
                    ts,
                });
            }
            "message" | "custom_message" => {
                let is_custom_row = typ == "custom_message";
                let msg: Value = if is_custom_row {
                    let mut m = r.clone();
                    if let Some(obj) = m.as_object_mut() {
                        obj.insert("role".into(), Value::String("custom".into()));
                    }
                    m
                } else {
                    r.get("message").cloned().unwrap_or(Value::Null)
                };
                let role = msg.get("role").and_then(|v| v.as_str()).unwrap_or("");
                match role {
                    "user" | "custom" | "hookMessage" => {
                        let mut text = blocks_text(msg.get("content"), opts.label);
                        if role != "user" {
                            text = format!("[{} 历史扩展消息；仅供参考]\n{text}", opts.prefix);
                        }
                        if text.trim().is_empty() {
                            continue;
                        }
                        if title.is_none() && role == "user" {
                            let t0 = clean_title(&text);
                            if !t0.is_empty() {
                                title = Some(t0);
                            }
                        }
                        messages.push(RawMessage { role: "user".into(), text, ts });
                    }
                    "assistant" => {
                        let err = msg.get("errorMessage").and_then(|v| v.as_str());
                        let text = assistant_text(msg.get("content"), opts.label, err);
                        if text.trim().is_empty() {
                            continue;
                        }
                        messages.push(RawMessage { role: "assistant".into(), text, ts });
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }
    if messages.is_empty() {
        bail!("{} session has no readable active history", opts.label);
    }
    if let Some(t) = title.as_mut() {
        if t.chars().count() > 200 {
            *t = truncate_chars(t, 200);
        }
    }
    let mut s = base_session(opts.source, &sid, &cand.path);
    s.title = title.unwrap_or_default();
    s.project = Some(cwd);
    s.created_at = created_at;
    s.updated_at = max_ts;
    s.messages = messages;
    s.finalize();
    Ok(Some(s))
}

pub fn pick_arg_or_env(key: &str) -> Option<String> {
    std::env::var(key).ok().filter(|s| !s.trim().is_empty())
}

pub fn parse_iso(s: &str) -> Option<i64> {
    iso_to_ms(s)
}
