use super::{any_ms, base_session, candidate_for, collect_files, Source};
use crate::model::{Candidate, DiscoverResult, RawMessage, RawSession, SourceError};
use crate::util::{env_path, home_dir};
use anyhow::{anyhow, bail, Result};
use serde_json::Value;
use std::collections::HashMap;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

const TEXT_ITEM_TYPES: &[&str] = &["input_text", "output_text", "text", "summary_text"];
const HOST_TAGS: &[&str] = &[
    "environment_context", "app-context", "recommended_plugins", "skill",
    "skills_instructions", "user_instructions", "permissions", "collaboration_mode",
];

#[derive(Debug, Clone, Default)]
struct CatalogMeta {
    title: Option<String>,
    cwd: Option<String>,
    archived: Option<bool>,
    updated_at: Option<i64>,
}

pub struct CodexSource {
    catalog: OnceLock<HashMap<String, CatalogMeta>>,
    index_titles: OnceLock<HashMap<String, String>>,
}

impl CodexSource {
    pub fn new() -> Self {
        Self { catalog: OnceLock::new(), index_titles: OnceLock::new() }
    }

    fn catalog(&self, root: &Path) -> &HashMap<String, CatalogMeta> {
        self.catalog.get_or_init(|| read_catalog(root))
    }

    fn index_titles(&self, root: &Path) -> &HashMap<String, String> {
        self.index_titles.get_or_init(|| read_titles(root))
    }
}

/// Read the read-only Codex threads catalog (state_<N>.sqlite) for titles/archived/updated.
fn read_catalog(root: &Path) -> HashMap<String, CatalogMeta> {
    let mut out = HashMap::new();
    let mut best: Option<(u64, PathBuf)> = None;
    let Ok(rd) = std::fs::read_dir(root) else { return out };
    for entry in rd.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        let Some(num) = name.strip_prefix("state_").and_then(|s| s.strip_suffix(".sqlite")) else { continue };
        if num.is_empty() || !num.bytes().all(|b| b.is_ascii_digit()) {
            continue;
        }
        let Ok(n) = num.parse::<u64>() else { continue };
        let path = entry.path();
        let Ok(sm) = std::fs::symlink_metadata(&path) else { continue };
        if !sm.is_file() || sm.file_type().is_symlink() {
            continue;
        }
        if best.as_ref().map_or(true, |(prev, _)| n > *prev) {
            best = Some((n, path));
        }
    }
    let Some((_, db_path)) = best else { return out };
    let Ok(conn) = super::open_read_only(&db_path) else { return out };
    let mut cols: Vec<String> = Vec::new();
    if let Ok(mut stmt) = conn.prepare("PRAGMA table_info(threads)") {
        if let Ok(rows) = stmt.query_map([], |r| r.get::<_, String>(1)) {
            for r in rows.flatten() {
                cols.push(r);
            }
        }
    }
    let has = |c: &str| cols.iter().any(|x| x == c);
    if !has("id") || !has("rollout_path") {
        return out;
    }
    let optional = ["title", "cwd", "archived", "updated_at_ms", "updated_at"];
    let mut select: Vec<&str> = vec!["id"];
    for c in optional {
        if has(c) {
            select.push(c);
        }
    }
    let sql = format!("SELECT {} FROM threads", select.join(","));
    let Ok(mut stmt) = conn.prepare(&sql) else { return out };
    let idx = |name: &str| select.iter().position(|c| *c == name);
    let Ok(mut rows) = stmt.query([]) else { return out };
    loop {
        match rows.next() {
            Ok(Some(row)) => {
                let Ok(id) = row.get::<_, String>(0) else { continue };
                let mut meta = CatalogMeta::default();
                if let Some(i) = idx("title") {
                    meta.title = row.get::<_, Option<String>>(i).ok().flatten();
                }
                if let Some(i) = idx("cwd") {
                    meta.cwd = row.get::<_, Option<String>>(i).ok().flatten().filter(|s| !s.is_empty());
                }
                if let Some(i) = idx("archived") {
                    meta.archived = row.get::<_, Option<i64>>(i).ok().flatten().map(|n| n != 0);
                }
                if let Some(i) = idx("updated_at_ms") {
                    meta.updated_at = row.get::<_, Option<i64>>(i).ok().flatten();
                }
                if meta.updated_at.is_none() {
                    if let Some(i) = idx("updated_at") {
                        if let Ok(Some(n)) = row.get::<_, Option<i64>>(i) {
                            meta.updated_at = super::any_ms(&Value::from(n));
                        }
                    }
                }
                out.insert(id, meta);
            }
            Ok(None) => break,
            Err(_) => break,
        }
    }
    out
}

fn take_chars(s: &str, n: usize) -> String {
    if s.chars().count() <= n {
        s.to_string()
    } else {
        s.chars().take(n).collect()
    }
}

/// A user-visible title from catalog/session index, or None when it is host scaffolding.
fn valid_title(name: &str) -> Option<String> {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return None;
    }
    if user_text(name).trim().is_empty() {
        return None;
    }
    if trimmed.starts_with("# Files mentioned by the user:") {
        return None;
    }
    let tidy: String = trimmed.split_whitespace().collect::<Vec<_>>().join(" ");
    Some(take_chars(&tidy, 200))
}

fn codex_root() -> Option<PathBuf> {
    let root = env_path("CODEX_HOME").unwrap_or_else(|| home_dir().join(".codex"));
    if !root.is_dir() {
        return None;
    }
    if root.join("sessions").is_dir() || root.join("archived_sessions").is_dir() {
        Some(root)
    } else {
        None
    }
}

fn read_header(path: &Path) -> Result<Value> {
    let file = std::fs::File::open(path)?;
    let mut reader = BufReader::new(file);
    let mut line = String::new();
    reader.read_line(&mut line)?;
    let line = super::strip_bom(line.trim());
    if line.is_empty() {
        bail!("empty rollout file");
    }
    let row: Value = serde_json::from_str(line)?;
    if row.get("type").and_then(|v| v.as_str()) == Some("session_meta") {
        if let Some(payload) = row.get("payload") {
            if payload.is_object() {
                return Ok(payload.clone());
            }
        }
    }
    Ok(Value::Null)
}

fn header_session_id(meta: &Value, path: &Path) -> Option<String> {
    if let Some(s) = meta.get("id").and_then(|v| v.as_str()).filter(|s| !s.is_empty()) {
        return Some(s.to_string());
    }
    if let Some(s) = meta.get("session_id").and_then(|v| v.as_str()).filter(|s| !s.is_empty()) {
        return Some(s.to_string());
    }
    let stem = path.file_stem()?.to_string_lossy().to_string();
    // Find the last UUID-looking token in rollout-<ts>-<uuid>.jsonl
    let bytes: Vec<char> = stem.chars().collect();
    let mut last: Option<String> = None;
    let mut i = 0;
    while i + 36 <= bytes.len() {
        let cand: String = bytes[i..i + 36].iter().collect();
        if is_uuid(&cand) {
            last = Some(cand);
            i += 36;
        } else {
            i += 1;
        }
    }
    last
}

fn is_archived_path(path: &Path) -> bool {
    path.components().any(|c| c.as_os_str().eq_ignore_ascii_case("archived_sessions"))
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

fn read_titles(root: &Path) -> HashMap<String, String> {
    let mut map = HashMap::new();
    let path = root.join("session_index.jsonl");
    let Ok(text) = std::fs::read_to_string(&path) else { return map };
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let Ok(row) = serde_json::from_str::<Value>(line) else { continue };
        if let (Some(id), Some(name)) = (row.get("id").and_then(|v| v.as_str()), row.get("thread_name").and_then(|v| v.as_str())) {
            map.insert(id.to_string(), name.to_string());
        }
    }
    map
}

fn ms_value(v: Option<&Value>) -> Option<i64> {
    v.and_then(any_ms)
}

impl Source for CodexSource {
    fn name(&self) -> &'static str {
        "codex"
    }
    fn label(&self) -> &'static str {
        "Codex"
    }

    fn discover(&self) -> DiscoverResult {
        let mut res = DiscoverResult::default();
        let Some(root) = codex_root() else { return res };
        res.detected = true;
        res.root = Some(root.to_string_lossy().to_string());
        let _ = self.catalog(&root);
        let _ = self.index_titles(&root);
        let mut files: Vec<PathBuf> = Vec::new();
        for folder in ["sessions", "archived_sessions"] {
            let base = root.join(folder);
            if base.is_dir() {
                let mut found = Vec::new();
                collect_files(&base, ".jsonl", &mut found, 8);
                for p in found {
                    let name = p.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
                    if name.starts_with("rollout-") {
                        files.push(p);
                    }
                }
            }
        }
        files.sort();
        // Some(path) = chosen rollout, None = ambiguous identity (excluded).
        let mut chosen: HashMap<String, Option<PathBuf>> = HashMap::new();
        for path in files {
            let archived = is_archived_path(&path);
            let meta = match read_header(&path) {
                Ok(m) => m,
                Err(e) => {
                    res.errors.push(SourceError { source_id: None, path: path.to_string_lossy().to_string(), message: format!("cannot read rollout header: {e}") });
                    continue;
                }
            };
            let Some(sid) = header_session_id(&meta, &path) else {
                res.errors.push(SourceError { source_id: None, path: path.to_string_lossy().to_string(), message: "missing Codex session identity".into() });
                continue;
            };
            match chosen.get(&sid) {
                None => {
                    chosen.insert(sid, Some(path));
                }
                Some(Some(prev)) => {
                    let prev_archived = is_archived_path(prev);
                    if prev_archived && !archived {
                        // Prefer the live copy over the archived copy.
                        chosen.insert(sid, Some(path));
                    } else if !prev_archived && archived {
                        // Keep the live copy.
                    } else {
                        res.errors.push(SourceError { source_id: Some(sid.clone()), path: path.to_string_lossy().to_string(), message: "ambiguous Codex rollout identity (duplicate session id)".into() });
                        chosen.insert(sid, None);
                    }
                }
                Some(None) => {}
            }
        }
        let mut ordered: Vec<(String, PathBuf)> = chosen
            .into_iter()
            .filter_map(|(sid, p)| p.map(|p| (sid, p)))
            .collect();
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
        let mut meta = Value::Null;
        let mut messages: Vec<RawMessage> = Vec::new();
        let mut min_ts = i64::MAX;
        let mut max_ts = 0i64;
        let mut meta_ts = 0i64;
        for (lineno, line) in text.lines().enumerate() {
            let line = line.trim();
            if line.is_empty() {
                continue;
            }
            let row: Value = serde_json::from_str(line).map_err(|e| anyhow!("unparseable Codex rollout record at line {}: {e}", lineno + 1))?;
            let kind = row.get("type").and_then(|v| v.as_str()).unwrap_or("");
            let ts = ms_value(row.get("timestamp")).unwrap_or(0);
            match kind {
                "session_meta" if meta.is_null() => {
                    if let Some(p) = row.get("payload") {
                        if p.is_object() {
                            meta = p.clone();
                            meta_ts = ts.max(ms_value(p.get("timestamp")).unwrap_or(0));
                        }
                    }
                }
                "response_item" => {
                    let Some(payload) = row.get("payload") else { continue };
                    if payload.get("type").and_then(|v| v.as_str()) != Some("message") {
                        continue;
                    }
                    let role = payload.get("role").and_then(|v| v.as_str()).unwrap_or("");
                    if role != "user" && role != "assistant" {
                        continue;
                    }
                    let raw = join_texts(payload.get("content"));
                    let text_out = if role == "user" {
                        let cleaned = user_text(&raw);
                        if cleaned.trim().is_empty() {
                            // Host scaffolding (environment context, AGENTS.md, ...) — skip.
                            continue;
                        }
                        cleaned
                    } else {
                        raw
                    };
                    let text_out = scrub(&text_out);
                    if text_out.trim().is_empty() {
                        continue;
                    }
                    if ts > 0 {
                        if ts < min_ts { min_ts = ts; }
                        if ts > max_ts { max_ts = ts; }
                    }
                    messages.push(RawMessage { role: role.to_string(), text: text_out, ts });
                }
                _ => {}
            }
        }
        if messages.is_empty() {
            bail!("Codex session has no readable conversation");
        }
        let sid = header_session_id(&meta, &cand.path).unwrap_or_else(|| cand.source_id.clone());
        let root = codex_root();
        let catalog = root.as_deref().map(|r| self.catalog(r));
        let index_titles = root.as_deref().map(|r| self.index_titles(r));
        let stored = catalog.and_then(|m| m.get(&sid));
        // Title priority matches the reference: threads catalog title, then
        // session_index thread name, then the first real user message.
        let mut title = stored.and_then(|m| m.title.as_deref()).and_then(valid_title).unwrap_or_default();
        if title.is_empty() {
            if let Some(t) = index_titles.and_then(|m| m.get(&sid).map(|s| s.as_str())) {
                title = valid_title(t).unwrap_or_default();
            }
        }
        if title.is_empty() {
            for first in messages.iter().filter(|m| m.role == "user") {
                let mut t = first.text.trim();
                if t.starts_with("# Files mentioned by the user:") {
                    if let Some(idx) = t.find("## My request:") {
                        t = t[idx + "## My request:".len()..].trim();
                    }
                }
                let line = t.lines().next().unwrap_or("").trim();
                if !line.is_empty() {
                    title = take_chars(line, 80);
                    break;
                }
            }
        }
        if title.is_empty() {
            title = format!("Codex session {}", sid.chars().take(8).collect::<String>());
        }
        let mut s = base_session("codex", &sid, &cand.path);
        s.title = title;
        s.project = meta
            .get("cwd")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .map(|s| s.to_string())
            .or_else(|| stored.and_then(|m| m.cwd.clone()));
        s.archived = stored
            .and_then(|m| m.archived)
            .unwrap_or_else(|| cand.path.components().any(|c| c.as_os_str().eq_ignore_ascii_case("archived_sessions")));
        s.created_at = if meta_ts > 0 { meta_ts } else if min_ts != i64::MAX { min_ts } else { 0 };
        s.updated_at = max_ts.max(meta_ts).max(stored.and_then(|m| m.updated_at).unwrap_or(0));
        s.messages = messages;
        s.finalize();
        Ok(Some(s))
    }
}

fn join_texts(content: Option<&Value>) -> String {
    match content {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Array(items)) => {
            let mut out = Vec::new();
            for item in items {
                if let Some(typ) = item.get("type").and_then(|v| v.as_str()) {
                    if TEXT_ITEM_TYPES.contains(&typ) {
                        if let Some(t) = item.get("text").and_then(|v| v.as_str()) {
                            out.push(t.to_string());
                        }
                    }
                }
            }
            out.join("\n\n")
        }
        _ => String::new(),
    }
}

/// Remove recognized Codex host scaffolding blocks from a user record.
pub fn user_text(text: &str) -> String {
    let mut rest = text;
    loop {
        let trimmed = rest.trim_start();
        if !trimmed.starts_with('<') {
            break;
        }
        let inner = &trimmed[1..];
        let tag_end = inner.find(|c: char| c == '>' || c.is_whitespace());
        let Some(pos) = tag_end else { break };
        let tag = &inner[..pos];
        if !HOST_TAGS.contains(&tag) {
            break;
        }
        // Find the end of the opening tag, then the matching closing tag.
        let Some(open_close) = inner.find('>') else { break };
        let after_open = &inner[open_close + 1..];
        let close = format!("</{tag}>");
        let Some(close_pos) = after_open.find(&close) else { break };
        rest = &after_open[close_pos + close.len()..];
    }
    // Codex packages AGENTS.md as host context, either
    // `# AGENTS.md instructions for <name>\n<INSTRUCTIONS>...` or the newer
    // header without a path (`# AGENTS.md instructions\n\n<INSTRUCTIONS>...`).
    let lstripped = rest.trim_start();
    let inst_after_header: Option<&str> = if lstripped.starts_with("# AGENTS.md instructions for ") {
        // "# AGENTS.md instructions for <name>\n+<INSTRUCTIONS>..."
        lstripped.find('\n').map(|i| &lstripped[i + 1..])
    } else if lstripped.starts_with("# AGENTS.md instructions") {
        let after = &lstripped["# AGENTS.md instructions".len()..];
        if after.starts_with('\n') || after.starts_with("\r\n") {
            Some(after)
        } else {
            None
        }
    } else {
        None
    };
    if let Some(after_header) = inst_after_header {
        let inst = after_header.trim_start_matches(['\n', '\r']);
        if inst.starts_with("<INSTRUCTIONS>") {
            if let Some(close) = inst.find("</INSTRUCTIONS>") {
                let after = &inst[close + "</INSTRUCTIONS>".len()..];
                return user_text(after);
            }
        }
    }
    rest.to_string()
}

/// Strip Fernet-style encrypted payloads and cap pathological text length.
pub fn scrub(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    let mut changed = false;
    while i < bytes.len() {
        if text.is_char_boundary(i) && text[i..].starts_with("gAAAAAB") {
            let mut j = i + 7;
            while j < bytes.len() {
                let c = bytes[j] as char;
                if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                    j += 1;
                } else {
                    break;
                }
            }
            if j - i >= 7 + 64 {
                out.push_str("[encrypted payload removed]");
                i = j;
                changed = true;
                continue;
            }
        }
        if i < bytes.len() && text.is_char_boundary(i) {
            let ch = text[i..].chars().next().unwrap();
            out.push(ch);
            i += ch.len_utf8();
        } else {
            break;
        }
    }
    let _ = changed;
    const MAX_TEXT: usize = 1024 * 1024;
    if out.chars().count() > MAX_TEXT {
        let mut cut: String = out.chars().take(MAX_TEXT).collect();
        cut.push_str("\n[truncated]");
        return cut;
    }
    out
}
