use super::{base_session, candidate_for, Source};
use crate::model::{Candidate, DiscoverResult, RawMessage, RawSession, SourceError};
use crate::util::{clean_title, env_path, home_dir};
use anyhow::{anyhow, bail, Result};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

const RUNTIME_KINDS: &[&str] = &[
    "runtime-context", "skill-catalog", "time-context", "tmux-context", "ptc-mode",
    "tool-registry", "working-directory", "model-selection", "plan-mode",
    "dsh-session-title-llm", "cordis-host-runner", "user-approval",
];
const RUNTIME_FORMS: &[&str] = &["snapshot", "catalog", "instructions"];
const SURFACE: &[&str] = &["system/message", "developer/message", "user/message", "assistant/message", "tool/result"];

pub struct DshSource;

fn home_root() -> PathBuf {
    if let Some(p) = env_path("DSH_HOME") {
        return p;
    }
    home_dir().join(".dsh")
}

fn sessions_root() -> Option<PathBuf> {
    let root = home_root();
    if !root.is_dir() {
        return None;
    }
    let sessions = root.join("sessions");
    if sessions.is_dir() {
        Some(sessions)
    } else {
        Some(root)
    }
}

fn is_session_dir_name(name: &str) -> bool {
    let Some(rest) = name.strip_prefix("session-") else {
        return false;
    };
    let mut chars = rest.chars();
    match chars.next() {
        Some(c) if c.is_ascii_alphanumeric() => {}
        _ => return false,
    }
    chars.all(|c| c.is_ascii_alphanumeric() || c == '-')
}

/// session.jsonl -> (0, false), session.v4.jsonl -> (4, false), session.v4.jsonl.zstd -> (4, true)
fn parse_log_name(name: &str) -> Option<(u32, bool)> {
    let rest = name.strip_prefix("session")?;
    let (rest, zst) = match rest.strip_suffix(".zstd") {
        Some(r) => (r, true),
        None => (rest, false),
    };
    let rest = rest.strip_suffix(".jsonl")?;
    if rest.is_empty() {
        return Some((0, zst));
    }
    let v = rest.strip_prefix(".v")?;
    if v.is_empty() || v.starts_with('0') || !v.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    v.parse::<u32>().ok().map(|n| (n, zst))
}

enum LogPick {
    Found(PathBuf),
    Older,
    Error(String),
}

fn log_file(dir: &Path) -> LogPick {
    let rd = match std::fs::read_dir(dir) {
        Ok(r) => r,
        Err(e) => return LogPick::Error(format!("cannot read session directory: {e}")),
    };
    let mut found: HashMap<u32, Vec<PathBuf>> = HashMap::new();
    for entry in rd.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        let Some((ver, _zst)) = parse_log_name(&name) else {
            continue;
        };
        let path = entry.path();
        match std::fs::symlink_metadata(&path) {
            Ok(m) if m.file_type().is_file() => found.entry(ver).or_default().push(path),
            Ok(_) => return LogPick::Error(format!("linked/non-regular dsh session log: {name}")),
            Err(e) => return LogPick::Error(format!("cannot stat {name}: {e}")),
        }
    }
    let Some(&version) = found.keys().max() else {
        return LogPick::Error("dsh session directory has no session log".into());
    };
    let files = found.remove(&version).unwrap_or_default();
    if files.len() > 1 {
        return LogPick::Error(format!("ambiguous dsh session log (multiple copies of v{version})"));
    }
    if version < 4 {
        return LogPick::Older;
    }
    if version > 4 {
        return LogPick::Error(format!("unsupported newer dsh session format v{version}"));
    }
    LogPick::Found(files.into_iter().next().unwrap())
}

struct WorkspaceIndex {
    paths: HashMap<String, String>,
    archived: HashSet<String>,
}

fn workspace_index(sessions_root: &Path) -> WorkspaceIndex {
    let mut idx = WorkspaceIndex { paths: HashMap::new(), archived: HashSet::new() };
    let Some(parent) = sessions_root.parent() else {
        return idx;
    };
    let path = parent.join("storages").join("workspace.json");
    let Ok(text) = std::fs::read_to_string(&path) else {
        return idx;
    };
    let Ok(data) = serde_json::from_str::<Value>(&text) else {
        return idx;
    };
    if let Some(ids) = data.pointer("/global/archivedSessionIds").and_then(|v| v.as_array()) {
        for s in ids {
            if let Some(s) = s.as_str() {
                idx.archived.insert(s.to_string());
            }
        }
    }
    if let Some(tables) = data.pointer("/tables/workspaces").and_then(|v| v.as_object()) {
        for row in tables.values() {
            let Some(p) = row.get("path").and_then(|v| v.as_str()) else {
                continue;
            };
            if let Some(ids) = row.get("sessionIds").and_then(|v| v.as_array()) {
                for s in ids {
                    if let Some(s) = s.as_str() {
                        idx.paths.entry(s.to_string()).or_insert_with(|| p.to_string());
                    }
                }
            }
        }
    }
    idx
}

impl Source for DshSource {
    fn name(&self) -> &'static str {
        "dsh"
    }
    fn label(&self) -> &'static str {
        "DeepSeek Harness"
    }

    fn discover(&self) -> DiscoverResult {
        let mut res = DiscoverResult::default();
        let Some(root) = sessions_root() else {
            return res;
        };
        res.detected = true;
        res.root = Some(root.to_string_lossy().to_string());
        let idx = workspace_index(&root);
        let mut groups: Vec<PathBuf> = match std::fs::read_dir(&root) {
            Ok(rd) => rd.flatten().map(|e| e.path()).collect(),
            Err(e) => {
                res.errors.push(SourceError { source_id: None, path: root.to_string_lossy().to_string(), message: e.to_string() });
                return res;
            }
        };
        groups.sort();
        for group in groups {
            let Ok(meta) = std::fs::symlink_metadata(&group) else { continue };
            if !meta.is_dir() || meta.file_type().is_symlink() {
                continue;
            }
            let mut dirs: Vec<PathBuf> = match std::fs::read_dir(&group) {
                Ok(rd) => rd.flatten().map(|e| e.path()).collect(),
                Err(_) => continue,
            };
            dirs.sort();
            for dir in dirs {
                let name = dir.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
                if !is_session_dir_name(&name) {
                    continue;
                }
                let Ok(dm) = std::fs::symlink_metadata(&dir) else { continue };
                if !dm.is_dir() || dm.file_type().is_symlink() {
                    continue;
                }
                match log_file(&dir) {
                    LogPick::Found(path) => {
                        if let Some(c) = candidate_for(&name, &path) {
                            res.candidates.push(c);
                        }
                    }
                    LogPick::Older => {
                        res.legacy_count += 1;
                    }
                    LogPick::Error(message) => {
                        res.errors.push(SourceError { source_id: Some(name), path: dir.to_string_lossy().to_string(), message });
                    }
                }
            }
        }
        if res.legacy_count > 0 {
            res.notes.push(format!("{} 个旧格式会话（v0–v3）需在原工具升级后才能读取", res.legacy_count));
        }
        let _ = &idx;
        res
    }

    fn load(&self, cand: &Candidate) -> Result<Option<RawSession>> {
        let raw_bytes = std::fs::read(&cand.path)?;
        let is_zstd = cand.path.file_name().map(|n| n.to_string_lossy().to_ascii_lowercase().ends_with(".zstd")).unwrap_or(false);
        let bytes = if is_zstd {
            zstd::stream::decode_all(std::io::Cursor::new(&raw_bytes))
                .map_err(|e| anyhow!("dsh session log is incomplete or corrupt: {e}"))?
        } else {
            raw_bytes
        };
        let text = std::str::from_utf8(&bytes).map_err(|_| anyhow!("dsh session log is not UTF-8"))?;
        let text = super::strip_bom(text);
        if !text.is_empty() && !text.ends_with('\n') {
            // Tolerate a single complete trailing record without newline; only reject torn JSON.
        }
        let mut rows: Vec<Value> = Vec::new();
        for (i, line) in text.lines().enumerate() {
            if line.trim().is_empty() {
                continue;
            }
            let v: Value = serde_json::from_str(line).map_err(|e| anyhow!("invalid dsh record at line {}: {e}", i + 1))?;
            if !v.is_object() {
                bail!("invalid dsh record at line {}", i + 1);
            }
            rows.push(v);
        }
        let Some(header) = rows.first() else {
            bail!("dsh session log is empty");
        };
        if header.get("type").and_then(|v| v.as_str()) != Some("session") {
            bail!("dsh session log lacks its header");
        }
        if header.get("version").and_then(|v| v.as_i64()) != Some(4) {
            bail!("unsupported dsh session header version");
        }
        let sid = header.get("id").and_then(|v| v.as_str()).unwrap_or("");
        if sid != cand.source_id {
            bail!("dsh session ID does not match its directory");
        }
        let origin = header.get("origin").and_then(|v| v.as_str()).unwrap_or("");
        let depth = header.get("delegationDepth").and_then(|v| v.as_i64()).unwrap_or(0);
        if origin == "subagent" || depth > 0 {
            return Ok(None);
        }
        let created_at = header.get("createdAt").and_then(|v| v.as_i64()).unwrap_or(0);
        let events = &rows[1..];

        // Replay surface fold to get appended-origin and active sets.
        let mut nodes: Vec<i64> = Vec::new();
        let mut appended: HashSet<i64> = HashSet::new();
        let mut active: HashSet<i64> = HashSet::new();
        let seq_of = |e: &Value, i: usize| e.get("seq").and_then(|v| v.as_i64()).unwrap_or(i as i64);
        for (i, e) in events.iter().enumerate() {
            let typ = e.get("type").and_then(|v| v.as_str()).unwrap_or("");
            if !SURFACE.contains(&typ) {
                continue;
            }
            let seq = seq_of(e, i);
            match e.get("surfaceOp") {
                Some(Value::String(s)) if s == "append" => {
                    nodes.push(seq);
                    appended.insert(seq);
                }
                Some(Value::Object(o)) if o.get("op").and_then(|v| v.as_str()) == Some("replace") => {
                    let start_seq = o.get("startSeq").and_then(|v| v.as_i64());
                    let end_seq = o.get("endSeq").and_then(|v| v.as_i64());
                    let pos = |s: i64| nodes.iter().position(|x| *x == s);
                    if let (Some(a), Some(b)) = (start_seq.and_then(pos), end_seq.and_then(pos)) {
                        if a <= b {
                            nodes.splice(a..=b, [seq]);
                        } else {
                            nodes.push(seq);
                            appended.insert(seq);
                        }
                    } else {
                        nodes.push(seq);
                        appended.insert(seq);
                    }
                }
                _ => {
                    nodes.push(seq);
                    appended.insert(seq);
                }
            }
        }
        active.extend(nodes.iter().copied());

        let mut title: Option<String> = None;
        let mut workspace: Option<String> = None;
        for e in events {
            match e.get("type").and_then(|v| v.as_str()) {
                Some("session/title") => {
                    if let Some(t) = e.pointer("/data/title").and_then(|v| v.as_str()) {
                        let t = t.trim();
                        if !t.is_empty() {
                            title = Some(t.to_string());
                        }
                    }
                }
                Some("working-directory/change") => {
                    if let Some(c) = e.pointer("/data/cwd").and_then(|v| v.as_str()) {
                        if !c.is_empty() {
                            workspace = Some(c.to_string());
                        }
                    }
                }
                _ => {}
            }
        }
        let header_cwd = header.get("cwd").and_then(|v| v.as_str()).filter(|s| !s.is_empty()).map(|s| s.to_string());
        let project = header_cwd.or(workspace);

        let mut messages: Vec<RawMessage> = Vec::new();
        let mut max_time = created_at;
        for (i, e) in events.iter().enumerate() {
            let typ = e.get("type").and_then(|v| v.as_str()).unwrap_or("");
            let t = e.get("time").and_then(|v| v.as_i64()).unwrap_or(0);
            if t > max_time {
                max_time = t;
            }
            let seq = seq_of(e, i);
            let show = appended.contains(&seq);
            let _is_active = active.contains(&seq);
            let data = e.get("data").cloned().unwrap_or(Value::Null);
            match typ {
                "user/message" => {
                    let source = data.get("source").cloned().unwrap_or(Value::Null);
                    let kind = source.get("kind").and_then(|v| v.as_str()).unwrap_or("");
                    let form = source.get("form").and_then(|v| v.as_str()).unwrap_or("");
                    let group = if kind == "user" {
                        "user"
                    } else if kind == "compact-checkpoint" {
                        "summary"
                    } else if RUNTIME_KINDS.contains(&kind) || RUNTIME_FORMS.contains(&form) {
                        "drop"
                    } else {
                        "context"
                    };
                    if group == "drop" || group == "context" {
                        continue;
                    }
                    // Keep both display (append-origin) and active-context messages:
                    // replacement-origin messages are real conversation content that
                    // the model still sees even though the UI folded them away.
                    if group == "user" && !(show || _is_active) {
                        continue;
                    }
                    let mut text = text_content(data.get("content"));
                    if group == "summary" {
                        text = format!("[DeepSeek Harness 历史压缩摘要]\n{text}");
                    }
                    if text.trim().is_empty() {
                        continue;
                    }
                    if title.is_none() && group == "user" {
                        let t0 = clean_title(&text);
                        if !t0.is_empty() {
                            title = Some(t0);
                        }
                    }
                    let role = if group == "summary" { "summary" } else { "user" };
                    messages.push(RawMessage { role: role.to_string(), text, ts: t });
                }
                "assistant/message" => {
                    if !(show || _is_active) {
                        continue;
                    }
                    let text = assistant_content(data.pointer("/message/content"));
                    if text.trim().is_empty() {
                        continue;
                    }
                    messages.push(RawMessage { role: "assistant".to_string(), text, ts: t });
                }
                _ => {}
            }
        }
        if messages.is_empty() {
            // Config-only or fully replaced-away sessions carry no transcript; skip quietly.
            return Ok(None);
        }
        let mut s = base_session("dsh", sid, &cand.path);
        s.title = title.unwrap_or_default();
        s.project = project;
        s.created_at = created_at;
        s.updated_at = max_time;
        s.archived = is_archived(sid);
        s.messages = messages;
        s.finalize();
        Ok(Some(s))
    }
}

fn is_archived(sid: &str) -> bool {
    // Cheap lookup; workspace index was already parsed during discover, re-read is small.
    let Some(root) = sessions_root() else { return false };
    let idx = workspace_index(&root);
    idx.archived.contains(sid)
}

fn text_content(v: Option<&Value>) -> String {
    match v {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Array(items)) => {
            let mut out: Vec<String> = Vec::new();
            for b in items {
                match b.get("type").and_then(|t| t.as_str()) {
                    Some("text") => {
                        if let Some(t) = b.get("text").and_then(|t| t.as_str()) {
                            out.push(t.to_string());
                        }
                    }
                    Some("image") | Some("file") => {
                        let kind = b.get("type").and_then(|t| t.as_str()).unwrap_or("file");
                        let name = b.pointer("/attachment/name").and_then(|t| t.as_str()).unwrap_or("");
                        let label = if kind == "image" { "图片" } else { "文件" };
                        if name.is_empty() {
                            out.push(format!("[DeepSeek Harness 历史{label}；内容未迁入]"));
                        } else {
                            out.push(format!("[DeepSeek Harness 历史{label}：{name}；内容未迁入]"));
                        }
                    }
                    _ => {}
                }
            }
            out.join("\n")
        }
        _ => String::new(),
    }
}

fn assistant_content(v: Option<&Value>) -> String {
    match v {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Array(items)) => {
            let mut out: Vec<String> = Vec::new();
            for b in items {
                if b.get("type").and_then(|t| t.as_str()) == Some("text") {
                    if let Some(t) = b.get("text").and_then(|t| t.as_str()) {
                        if !t.trim().is_empty() {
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
