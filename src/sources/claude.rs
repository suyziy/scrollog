use super::{base_session, candidate_for, Source};
use crate::model::{Candidate, DiscoverResult, RawMessage, RawSession, SourceError};
use crate::util::{clean_title, env_path, home_dir, iso_to_ms};
use anyhow::{bail, Result};
use serde_json::Value;
use std::collections::HashSet;
use std::path::PathBuf;

const HOST_TAGS: &[&str] = &["ide_opened_file", "ide_selection", "system-reminder"];

pub struct ClaudeSource;

fn claude_root() -> Option<PathBuf> {
    let base = env_path("CLAUDE_CONFIG_DIR").unwrap_or_else(|| home_dir().join(".claude"));
    if !base.is_dir() {
        return None;
    }
    let projects = base.join("projects");
    if projects.is_dir() { Some(projects) } else { Some(base) }
}

fn is_uuid(s: &str) -> bool {
    let b = s.as_bytes();
    if b.len() != 36 {
        return false;
    }
    for (i, c) in b.iter().enumerate() {
        if matches!(i, 8 | 13 | 18 | 23) {
            if *c != b'-' {
                return false;
            }
        } else if !c.is_ascii_hexdigit() {
            return false;
        }
    }
    true
}

/// Remove leading Claude host scaffolding blocks (<system-reminder>, ...).
pub fn strip_host_blocks(text: &str) -> String {
    let mut rest = text;
    loop {
        let trimmed = rest.trim_start();
        if !trimmed.starts_with('<') {
            break;
        }
        let inner = &trimmed[1..];
        let Some(end) = inner.find(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == '-')) else { break };
        let tag = &inner[..end];
        if !HOST_TAGS.contains(&tag) {
            break;
        }
        if !inner[end..].starts_with('>') {
            break;
        }
        let after_open = &inner[end + 1..];
        let close = format!("</{tag}>");
        let Some(close_pos) = after_open.find(&close) else { break };
        rest = &after_open[close_pos + close.len()..];
    }
    rest.trim().to_string()
}

fn row_ts(row: &Value) -> i64 {
    row.get("timestamp").and_then(|v| v.as_str()).and_then(iso_to_ms).unwrap_or(0)
}

fn join_blocks_text(content: &Value) -> String {
    match content {
        Value::String(s) => s.clone(),
        Value::Array(items) => {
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
            out.join("\n")
        }
        _ => String::new(),
    }
}

impl Source for ClaudeSource {
    fn name(&self) -> &'static str {
        "claude-code"
    }
    fn label(&self) -> &'static str {
        "Claude Code"
    }

    fn discover(&self) -> DiscoverResult {
        let mut res = DiscoverResult::default();
        let Some(root) = claude_root() else { return res };
        res.detected = true;
        res.root = Some(root.to_string_lossy().to_string());
        let mut projects: Vec<PathBuf> = match std::fs::read_dir(&root) {
            Ok(rd) => rd.flatten().map(|e| e.path()).collect(),
            Err(e) => {
                res.errors.push(SourceError { source_id: None, path: root.to_string_lossy().to_string(), message: e.to_string() });
                return res;
            }
        };
        projects.sort();
        let mut seen: HashSet<String> = HashSet::new();
        let mut ordered: Vec<(String, PathBuf)> = Vec::new();
        for project in projects {
            let Ok(meta) = std::fs::symlink_metadata(&project) else { continue };
            if !meta.is_dir() || meta.file_type().is_symlink() {
                continue;
            }
            let Ok(rd) = std::fs::read_dir(&project) else { continue };
            for entry in rd.flatten() {
                let path = entry.path();
                let name = entry.file_name().to_string_lossy().to_string();
                let Some(stem) = name.strip_suffix(".jsonl") else { continue };
                if !is_uuid(stem) {
                    continue;
                }
                let Ok(sm) = std::fs::symlink_metadata(&path) else { continue };
                if !sm.is_file() || sm.file_type().is_symlink() {
                    continue;
                }
                if !seen.insert(stem.to_string()) {
                    res.errors.push(SourceError { source_id: Some(stem.to_string()), path: path.to_string_lossy().to_string(), message: "ambiguous Claude session ID (duplicate UUID across projects)".into() });
                    ordered.retain(|(id, _)| id != stem);
                    continue;
                }
                ordered.push((stem.to_string(), path));
            }
        }
        ordered.sort_by(|a, b| a.0.cmp(&b.0));
        for (sid, path) in ordered {
            if let Some(c) = candidate_for(&sid, &path) {
                res.candidates.push(c);
            }
        }
        res
    }

    fn load(&self, cand: &Candidate) -> Result<Option<RawSession>> {
        let text = std::fs::read_to_string(&cand.path)?;
        let text = super::strip_bom(&text);
        let sid = cand.source_id.as_str();
        let mut rows: Vec<Value> = Vec::new();
        let mut warnings: Vec<String> = Vec::new();
        for (lineno, line) in text.lines().enumerate() {
            let line = line.trim();
            if line.is_empty() {
                continue;
            }
            match serde_json::from_str::<Value>(line) {
                Ok(v) if v.is_object() => {
                    if let Some(any_sid) = v.get("sessionId").and_then(|x| x.as_str()) {
                        if any_sid != sid && matches!(v.get("type").and_then(|x| x.as_str()), Some("user") | Some("assistant")) {
                            warnings.push(format!("line {}: session identity mismatch ignored", lineno + 1));
                            continue;
                        }
                    }
                    rows.push(v);
                }
                Ok(_) => warnings.push(format!("line {}: non-object record ignored", lineno + 1)),
                Err(_) => warnings.push(format!("line {}: unparseable record ignored", lineno + 1)),
            }
        }
        if rows.is_empty() {
            bail!("Claude transcript is empty");
        }
        let mut title: Option<String> = None;
        for row in rows.iter().rev() {
            if let Some(t) = row.get("customTitle").and_then(|v| v.as_str()) {
                if !t.trim().is_empty() {
                    title = Some(t.trim().to_string());
                    break;
                }
            }
        }
        if title.is_none() {
            for row in rows.iter().rev() {
                if let Some(t) = row.get("aiTitle").and_then(|v| v.as_str()) {
                    if !t.trim().is_empty() {
                        title = Some(t.trim().to_string());
                        break;
                    }
                }
            }
        }
        let mut cwd: Option<String> = None;
        for row in rows.iter().rev() {
            if let Some(c) = row.get("cwd").and_then(|v| v.as_str()) {
                if !c.is_empty() {
                    cwd = Some(c.to_string());
                    break;
                }
            }
        }
        let mut min_ts = i64::MAX;
        let mut max_ts = 0i64;
        for row in &rows {
            if row.get("uuid").and_then(|v| v.as_str()).is_some() {
                let ts = row_ts(row);
                if ts > 0 {
                    if ts < min_ts { min_ts = ts; }
                    if ts > max_ts { max_ts = ts; }
                }
            }
        }
        let mut messages: Vec<RawMessage> = Vec::new();
        for row in &rows {
            let typ = row.get("type").and_then(|v| v.as_str()).unwrap_or("");
            if typ != "user" && typ != "assistant" {
                continue;
            }
            if row.get("isSidechain").and_then(|v| v.as_bool()) == Some(true) {
                continue;
            }
            if row.get("teamName").and_then(|v| v.as_str()).is_some_and(|s| !s.is_empty()) {
                continue;
            }
            let is_meta = row.get("isMeta").and_then(|v| v.as_bool()) == Some(true);
            let is_summary = row.get("isCompactSummary").and_then(|v| v.as_bool()) == Some(true);
            if is_meta && !is_summary {
                continue;
            }
            let Some(msg) = row.get("message") else { continue };
            let Some(content) = msg.get("content") else { continue };
            let ts = row_ts(row);
            if typ == "user" {
                if is_summary {
                    let text = join_blocks_text(content);
                    if !text.trim().is_empty() {
                        messages.push(RawMessage { role: "summary".into(), text: format!("[Claude Code 历史压缩摘要]\n{text}"), ts });
                    }
                    continue;
                }
                let mut text = join_blocks_text(content);
                text = strip_host_blocks(&text);
                if text.trim().is_empty() {
                    continue;
                }
                for b in content.as_array().map(|a| a.as_slice()).unwrap_or(&[]) {
                    if b.get("type").and_then(|v| v.as_str()) == Some("image") {
                        warnings.push("Claude non-text payload omitted".into());
                        break;
                    }
                }
                if title.is_none() {
                    let t0 = clean_title(&text);
                    if !t0.is_empty() {
                        title = Some(t0);
                    }
                }
                messages.push(RawMessage { role: "user".into(), text, ts });
            } else {
                let text = join_blocks_text(content);
                if text.trim().is_empty() {
                    continue;
                }
                messages.push(RawMessage { role: "assistant".into(), text, ts });
            }
        }
        if messages.is_empty() {
            bail!("Claude session has no readable conversation");
        }
        if messages.iter().all(|m| m.role != "user") {
            // Still archive assistant-only transcripts; title falls back to id.
        }
        let mut s = base_session("claude-code", sid, &cand.path);
        s.title = title.unwrap_or_default();
        s.project = cwd;
        s.created_at = if min_ts != i64::MAX { min_ts } else { 0 };
        s.updated_at = max_ts;
        s.messages = messages;
        s.warnings = warnings;
        s.finalize();
        Ok(Some(s))
    }
}
