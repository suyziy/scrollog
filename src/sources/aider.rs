use super::{base_session, candidate_for, Source};
use crate::model::{Candidate, DiscoverResult, RawMessage, RawSession, SourceError};
use crate::util::{clean_title, env_path, home_dir};
use anyhow::{anyhow, bail, Result};
use std::path::PathBuf;

pub struct AiderSource;

const HEADER_PREFIX: &str = "# aider chat started at ";

fn history_path() -> Option<PathBuf> {
    if let Some(p) = env_path("AIDER_CHAT_HISTORY_FILE") {
        return p.is_file().then_some(p);
    }
    let p = home_dir().join(".aider.chat.history.md");
    p.is_file().then_some(p)
}

struct Block {
    start_line: usize,
    header: String,
}

fn split_blocks(text: &str) -> Vec<Block> {
    let mut out = Vec::new();
    for (i, line) in text.lines().enumerate() {
        if line.starts_with(HEADER_PREFIX) {
            out.push(Block { start_line: i, header: line[HEADER_PREFIX.len()..].trim().to_string() });
        }
    }
    out
}

fn parse_ts(header: &str) -> i64 {
    if let Ok(dt) = chrono::NaiveDateTime::parse_from_str(header, "%Y-%m-%d %H:%M:%S") {
        return dt.and_utc().timestamp_millis();
    }
    if let Ok(dt) = chrono::DateTime::parse_from_rfc3339(header) {
        return dt.timestamp_millis();
    }
    0
}

fn sid_for(index: usize) -> String {
    format!("aider-{:04}", index + 1)
}

fn parse_block(lines: &[&str], header: &str) -> Vec<RawMessage> {
    let ts = parse_ts(header);
    let mut messages: Vec<RawMessage> = Vec::new();
    let mut current_role: Option<&'static str> = None;
    let mut current: Vec<String> = Vec::new();
    let flush = |messages: &mut Vec<RawMessage>, role: Option<&'static str>, buf: &mut Vec<String>| {
        if let Some(r) = role {
            let text = buf.join("\n").trim().to_string();
            if !text.is_empty() {
                messages.push(RawMessage { role: r.to_string(), text, ts });
            }
        }
        buf.clear();
    };
    for &line in lines {
        if let Some(rest) = line.strip_prefix("#### ") {
            // A new "#### " line after assistant text starts a new user turn;
            // consecutive "#### " lines belong to the same multiline user prompt.
            if current_role == Some("assistant") {
                flush(&mut messages, current_role, &mut current);
            }
            current_role = Some("user");
            current.push(rest.to_string());
        } else if line.starts_with("> ") || line == ">" {
            // Aider system / tool output line: ignored for the archive transcript.
            continue;
        } else if line.trim().is_empty() {
            if current_role == Some("assistant") {
                current.push(String::new());
            }
        } else {
            if current_role == Some("user") {
                flush(&mut messages, current_role, &mut current);
            }
            current_role = Some("assistant");
            current.push(line.to_string());
        }
    }
    flush(&mut messages, current_role, &mut current);
    messages
}

impl Source for AiderSource {
    fn name(&self) -> &'static str {
        "aider"
    }
    fn label(&self) -> &'static str {
        "Aider"
    }

    fn discover(&self) -> DiscoverResult {
        let mut res = DiscoverResult::default();
        let Some(path) = history_path() else { return res };
        res.detected = true;
        res.root = Some(path.to_string_lossy().to_string());
        let text = match std::fs::read_to_string(&path) {
            Ok(t) => t,
            Err(e) => {
                res.errors.push(SourceError { source_id: None, path: path.to_string_lossy().to_string(), message: e.to_string() });
                return res;
            }
        };
        let lines: Vec<&str> = text.lines().collect();
        let blocks = split_blocks(&text);
        for (i, block) in blocks.iter().enumerate() {
            let end = blocks.get(i + 1).map(|b| b.start_line).unwrap_or(lines.len());
            let body = &lines[block.start_line + 1..end];
            if !body.iter().any(|l| l.starts_with("#### ")) {
                continue;
            }
            let sid = sid_for(i);
            if let Some(c) = candidate_for(&sid, &path) {
                res.candidates.push(c);
            }
        }
        res
    }

    fn load(&self, cand: &Candidate) -> Result<Option<RawSession>> {
        let Some(path) = history_path() else {
            bail!("aider history file is no longer available");
        };
        let text = std::fs::read_to_string(&path)?;
        let text = super::strip_bom(&text);
        let lines: Vec<&str> = text.lines().collect();
        let blocks = split_blocks(text);
        let index: usize = cand
            .source_id
            .rsplit('-')
            .next()
            .and_then(|s| s.parse::<usize>().ok())
            .and_then(|n| n.checked_sub(1))
            .ok_or_else(|| anyhow!("invalid aider session id: {}", cand.source_id))?;
        let block = blocks.get(index).ok_or_else(|| anyhow!("aider session block not found: {}", cand.source_id))?;
        let end = blocks.get(index + 1).map(|b| b.start_line).unwrap_or(lines.len());
        let body = &lines[block.start_line + 1..end];
        let messages = parse_block(body, &block.header);
        if messages.is_empty() {
            bail!("aider session has no readable conversation");
        }
        let ts = parse_ts(&block.header);
        let mut s = base_session("aider", &cand.source_id, &path);
        s.created_at = ts;
        s.updated_at = ts;
        s.messages = messages;
        if let Some(first) = s.messages.iter().find(|m| m.role == "user") {
            s.title = clean_title(&first.text);
        }
        s.finalize();
        Ok(Some(s))
    }
}
