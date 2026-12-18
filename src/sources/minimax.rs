use super::{base_session, candidate_for, Source};
use crate::model::{Candidate, DiscoverResult, RawMessage, RawSession, SourceError};
use crate::util::home_dir;
use anyhow::Result;
use serde_json::Value;
use std::collections::HashSet;
use std::path::{Path, PathBuf};

pub struct MinimaxSource;

fn minimax_root() -> Option<PathBuf> {
    let base = home_dir().join(".minimax").join("v2").join("sessions");
    if base.is_dir() { Some(base) } else { None }
}

fn remove_tag_blocks(s: &str, tag: &str) -> String {
    let open = format!("<{tag}>");
    let close = format!("</{tag}>");
    let mut out = s.to_string();
    while let Some(a) = out.find(&open) {
        if let Some(rel) = out[a + open.len()..].find(&close) {
            let end = a + open.len() + rel + close.len();
            out.replace_range(a..end, "");
        } else {
            out.truncate(a);
            break;
        }
    }
    out
}

/// Remove MiniMax Code host scaffolding from a user message:
/// leading "PTC is enabled for this turn." paragraph, embedded
/// <system-reminder> blocks and <session-reference> metadata blocks.
pub fn strip_host_scaffolding(text: &str) -> String {
    let mut s = text.to_string();
    for _ in 0..8 {
        let before = s.len();
        for tag in ["system-reminder", "session-reference"] {
            s = remove_tag_blocks(&s, tag);
        }
        let t = s.trim_start().to_string();
        if t.starts_with("PTC is enabled for this turn.") {
            if let Some(pos) = t.find("\n\n") {
                s = t[pos + 2..].to_string();
            } else if let Some(pos) = t.find('\n') {
                s = t[pos + 1..].to_string();
            } else {
                s = String::new();
            }
        } else {
            s = t;
        }
        if s.len() == before {
            break;
        }
    }
    let mut out = String::with_capacity(s.len());
    let mut newlines = 0usize;
    for ch in s.trim().chars() {
        if ch == '\n' {
            newlines += 1;
            if newlines > 2 {
                continue;
            }
        } else {
            newlines = 0;
        }
        out.push(ch);
    }
    out.trim().to_string()
}

fn manifest_value(dir: &Path) -> Option<Value> {
    let text = std::fs::read_to_string(dir.join("manifest.json")).ok()?;
    serde_json::from_str(super::strip_bom(&text)).ok()
}

fn collect_messages_files(dir: &Path, depth: usize, out: &mut Vec<PathBuf>) {
    if depth == 0 {
        return;
    }
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        let p = e.path();
        let Ok(meta) = std::fs::symlink_metadata(&p) else { continue };
        if meta.file_type().is_symlink() {
            continue;
        }
        if meta.is_dir() {
            collect_messages_files(&p, depth - 1, out);
        } else if meta.is_file() && e.file_name().to_string_lossy() == "messages.jsonl" {
            out.push(p);
        }
    }
}

impl Source for MinimaxSource {
    fn name(&self) -> &'static str {
        "minimax"
    }

    fn label(&self) -> &'static str {
        "MiniMax Code"
    }

    fn discover(&self) -> DiscoverResult {
        let mut res = DiscoverResult::default();
        let Some(root) = minimax_root() else { return res };
        res.detected = true;
        res.root = Some(root.to_string_lossy().to_string());
        let mut files: Vec<PathBuf> = Vec::new();
        collect_messages_files(&root, 6, &mut files);
        files.sort();
        let mut seen: HashSet<String> = HashSet::new();
        for file in files {
            let dir = file.parent().unwrap_or(&root);
            let sid = manifest_value(dir)
                .and_then(|m| m.get("sessionId").and_then(|v| v.as_str()).map(|s| s.to_string()))
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| dir.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default());
            if sid.is_empty() {
                continue;
            }
            if !seen.insert(sid.clone()) {
                res.notes.push(format!("跳过重复的 MiniMax Code 会话 id: {sid}"));
                continue;
            }
            match candidate_for(&sid, &file) {
                Some(c) => {
                    if c.size > 0 {
                        res.candidates.push(c);
                    }
                }
                None => res.errors.push(SourceError {
                    source_id: Some(sid),
                    path: file.to_string_lossy().to_string(),
                    message: "无法读取会话文件元数据".into(),
                }),
            }
        }
        res
    }

    fn load(&self, cand: &Candidate) -> Result<Option<RawSession>> {
        let raw = std::fs::read(&cand.path)?;
        let text = std::str::from_utf8(&raw).map_err(|_| anyhow::anyhow!("MiniMax Code 会话文件不是 UTF-8"))?;
        let text = super::strip_bom(text);
        let mut messages: Vec<RawMessage> = Vec::new();
        for line in text.lines() {
            let line = line.trim();
            if line.is_empty() {
                continue;
            }
            // Tolerate a torn tail line while the session is still being written.
            let Ok(v) = serde_json::from_str::<Value>(line) else { continue };
            let Some(m) = v.get("message") else { continue };
            let role = m.get("role").and_then(|r| r.as_str()).unwrap_or("");
            let ts = m.get("timestamp").and_then(|t| t.as_i64()).unwrap_or(0);
            let content = m.get("content").cloned().unwrap_or(Value::Null);
            match role {
                "user" => {
                    let raw_text = crate::util::content_text(&content);
                    let clean = strip_host_scaffolding(&raw_text);
                    if clean.is_empty() {
                        continue;
                    }
                    messages.push(RawMessage { role: "user".into(), text: clean, ts });
                }
                "assistant" => {
                    let t = crate::util::content_text(&content);
                    let t = t.trim().to_string();
                    if t.is_empty() {
                        continue;
                    }
                    messages.push(RawMessage { role: "assistant".into(), text: t, ts });
                }
                "compactionSummary" => {
                    let Some(sum) = m.get("summary").and_then(|s| s.as_str()) else { continue };
                    let t = sum.trim();
                    if t.is_empty() {
                        continue;
                    }
                    messages.push(RawMessage {
                        role: "summary".into(),
                        text: format!("[MiniMax Code 历史压缩摘要]\n{t}"),
                        ts,
                    });
                }
                _ => {}
            }
        }
        if messages.is_empty() {
            return Ok(None);
        }
        let dir = cand.path.parent().unwrap_or(Path::new(""));
        let manifest = manifest_value(dir);
        let m = manifest.as_ref();
        let sid = m
            .and_then(|x| x.get("sessionId"))
            .and_then(|x| x.as_str())
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(&cand.source_id)
            .to_string();
        let created_manifest = m.and_then(|x| x.get("createdAtMs")).and_then(|x| x.as_i64()).unwrap_or(0);
        let updated_manifest = m.and_then(|x| x.get("updatedAtMs")).and_then(|x| x.as_i64()).unwrap_or(0);
        let first_ts = messages.iter().map(|x| x.ts).filter(|t| *t > 0).min().unwrap_or(0);
        let last_ts = messages.iter().map(|x| x.ts).filter(|t| *t > 0).max().unwrap_or(0);
        let created = if created_manifest > 0 { created_manifest } else { first_ts };
        let updated = last_ts.max(updated_manifest).max(created);
        let mut s = base_session("minimax", &sid, &cand.path);
        s.messages = messages;
        s.created_at = created;
        s.updated_at = updated;
        s.finalize();
        Ok(Some(s))
    }
}
