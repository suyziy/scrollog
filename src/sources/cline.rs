use super::{any_ms, base_session, candidate_for, Source};
use crate::model::{Candidate, DiscoverResult, RawMessage, RawSession, SourceError};
use crate::util::{clean_title, env_path, home_dir, sys_time_ms};
use anyhow::{anyhow, bail, Result};
use serde_json::Value;
use std::path::{Path, PathBuf};

pub struct ClineSource;
pub struct RooSource;
pub struct KiloSource;

struct Spec {
    source: &'static str,
    label: &'static str,
    ext_ids: &'static [&'static str],
}

const CLINE: Spec = Spec { source: "cline", label: "Cline", ext_ids: &["saoudrizwan.claude-dev"] };
const ROO: Spec = Spec { source: "roo", label: "Roo Code", ext_ids: &["RooVeterinaryInc.roo-cline"] };
const KILO: Spec = Spec { source: "kilo", label: "Kilo Code", ext_ids: &["kilocode.kilo-code"] };

fn storage_roots() -> Vec<PathBuf> {
    let home = home_dir();
    let mut dirs: Vec<PathBuf> = Vec::new();
    if cfg!(windows) {
        let appdata = env_path("APPDATA").unwrap_or_else(|| home.join("AppData").join("Roaming"));
        for ed in ["Code", "Code - Insiders", "VSCodium", "Cursor", "Windsurf"] {
            dirs.push(appdata.join(ed).join("User").join("globalStorage"));
        }
        dirs.push(home.join(".vscode-server").join("data").join("User").join("globalStorage"));
    } else if cfg!(target_os = "macos") {
        let support = home.join("Library").join("Application Support");
        for ed in ["Code", "Code - Insiders", "VSCodium", "Cursor", "Windsurf"] {
            dirs.push(support.join(ed).join("User").join("globalStorage"));
        }
        dirs.push(home.join(".vscode-server").join("data").join("User").join("globalStorage"));
    } else {
        let config = env_path("XDG_CONFIG_HOME").unwrap_or_else(|| home.join(".config"));
        for ed in ["Code", "Code - Insiders", "VSCodium", "Cursor", "Windsurf"] {
            dirs.push(config.join(ed).join("User").join("globalStorage"));
        }
        dirs.push(home.join(".vscode-server").join("data").join("User").join("globalStorage"));
    }
    dirs
}

fn discover_cline(spec: &Spec) -> DiscoverResult {
    let mut res = DiscoverResult::default();
    let mut found_any_root = false;
    let mut seen: std::collections::HashMap<String, Option<PathBuf>> = std::collections::HashMap::new();
    for root in storage_roots() {
        for ext in spec.ext_ids {
            let tasks_dir = root.join(ext).join("tasks");
            if !tasks_dir.is_dir() {
                continue;
            }
            found_any_root = true;
            let Ok(rd) = std::fs::read_dir(&tasks_dir) else { continue };
            for entry in rd.flatten() {
                let dir = entry.path();
                let Ok(m) = std::fs::symlink_metadata(&dir) else { continue };
                if !m.is_dir() || m.file_type().is_symlink() {
                    continue;
                }
                let Some(sid) = dir.file_name().map(|n| n.to_string_lossy().to_string()) else { continue };
                if sid.starts_with('.') {
                    continue;
                }
                let api = dir.join("api_conversation_history.json");
                let ui = dir.join("ui_messages.json");
                let path = if api.is_file() { Some(api) } else if ui.is_file() { Some(ui) } else { None };
                let Some(path) = path else { continue };
                match seen.get(&sid) {
                    Some(Some(_)) => {
                        res.errors.push(SourceError { source_id: Some(sid.clone()), path: path.to_string_lossy().to_string(), message: format!("ambiguous {} task id", spec.label) });
                        seen.insert(sid, None);
                    }
                    Some(None) => {}
                    None => {
                        seen.insert(sid, Some(path));
                    }
                }
            }
        }
    }
    if !found_any_root {
        return res;
    }
    res.detected = true;
    let mut ordered: Vec<(String, PathBuf)> = seen.into_iter().filter_map(|(sid, p)| p.map(|p| (sid, p))).collect();
    ordered.sort_by(|a, b| a.0.cmp(&b.0));
    if let Some((_, p)) = ordered.first() {
        res.root = Some(p.parent().map(|x| x.to_string_lossy().to_string()).unwrap_or_default());
    }
    for (sid, path) in ordered {
        if let Some(c) = candidate_for(&sid, &path) {
            res.candidates.push(c);
        }
    }
    res
}

fn strip_block(text: &str, tag: &str) -> String {
    let open = format!("<{tag}>");
    let close = format!("</{tag}>");
    let mut out = text.to_string();
    while let Some(a) = out.find(&open) {
        if let Some(b) = out[a..].find(&close) {
            let end = a + b + close.len();
            out.replace_range(a..end, "");
        } else {
            break;
        }
    }
    out.trim().to_string()
}

fn extract_env_field(text: &str) -> Option<String> {
    for key in ["# Current Working Directory (", "# Current Workspace Directory (", "Current Working Directory ("] {
        if let Some(a) = text.find(key) {
            let rest = &text[a + key.len()..];
            if let Some(b) = rest.find(')') {
                let v = rest[..b].trim();
                if !v.is_empty() {
                    return Some(v.to_string());
                }
            }
        }
    }
    if let Some(a) = text.find("cwd: ") {
        let rest = &text[a + 5..];
        let v = rest.lines().next().unwrap_or("").trim();
        if !v.is_empty() {
            return Some(v.to_string());
        }
    }
    None
}

fn content_text(content: &Value) -> String {
    match content {
        Value::String(s) => s.clone(),
        Value::Array(items) => {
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
                    Some("image") => out.push("[历史图片；内容未迁入]".to_string()),
                    _ => {}
                }
            }
            out.join("\n\n")
        }
        _ => String::new(),
    }
}

fn load_cline(spec: &Spec, cand: &Candidate) -> Result<Option<RawSession>> {
    let path = &cand.path;
    let dir = path.parent().unwrap_or(Path::new("."));
    let name = path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    let text = std::fs::read_to_string(path)?;
    let text = super::strip_bom(&text);
    let doc: Value = serde_json::from_str(&text).map_err(|e| anyhow!("invalid {} task file: {e}", spec.label))?;
    let arr = doc.as_array().ok_or_else(|| anyhow!("invalid {} task file: expected array", spec.label))?;
    let mut messages: Vec<RawMessage> = Vec::new();
    let mut project: Option<String> = None;
    let mut min_ts = i64::MAX;
    let mut max_ts = 0i64;
    if name.eq_ignore_ascii_case("api_conversation_history.json") {
        for item in arr {
            let role = item.get("role").and_then(|v| v.as_str()).unwrap_or("");
            if role != "user" && role != "assistant" {
                continue;
            }
            let raw = content_text(item.get("content").unwrap_or(&Value::Null));
            let mut t = if role == "user" {
                if project.is_none() {
                    project = extract_env_field(&raw);
                }
                let cleaned = strip_block(&raw, "environment_details");
                if cleaned.trim().is_empty() { continue; }
                cleaned
            } else {
                raw
            };
            if t.trim().is_empty() {
                continue;
            }
            t = crate::sources::codex::scrub(&t);
            let ts = item.get("timestamp").and_then(any_ms).unwrap_or(0);
            if ts > 0 {
                if ts < min_ts { min_ts = ts; }
                if ts > max_ts { max_ts = ts; }
            }
            messages.push(RawMessage { role: role.to_string(), text: t, ts });
        }
    } else {
        for item in arr {
            let typ = item.get("type").and_then(|v| v.as_str()).unwrap_or("");
            if typ != "say" {
                continue;
            }
            let say = item.get("say").and_then(|v| v.as_str()).unwrap_or("");
            let role = match say {
                "user_feedback" => "user",
                "text" | "completion_result" => "assistant",
                _ => continue,
            };
            let raw = item.get("text").and_then(|v| v.as_str()).unwrap_or("");
            let t = if role == "user" {
                if project.is_none() {
                    project = extract_env_field(raw);
                }
                strip_block(raw, "environment_details")
            } else {
                raw.to_string()
            };
            if t.trim().is_empty() {
                continue;
            }
            let ts = item.get("ts").and_then(any_ms).unwrap_or(0);
            if ts > 0 {
                if ts < min_ts { min_ts = ts; }
                if ts > max_ts { max_ts = ts; }
            }
            messages.push(RawMessage { role: role.to_string(), text: t, ts });
        }
    }
    if messages.is_empty() {
        bail!("{} task has no readable conversation", spec.label);
    }
    let mut title = String::new();
    let mut created_meta = 0i64;
    let mut updated_meta = 0i64;
    if let Ok(mt) = std::fs::read_to_string(dir.join("task_metadata.json")) {
        if let Ok(mv) = serde_json::from_str::<Value>(&mt) {
            if let Some(t) = mv.get("title").and_then(|v| v.as_str()) {
                if !t.trim().is_empty() {
                    title = t.trim().to_string();
                }
            }
            if project.is_none() {
                for k in ["cwd", "workspace", "workspacePath"] {
                    if let Some(w) = mv.get(k).and_then(|v| v.as_str()).filter(|s| !s.is_empty()) {
                        project = Some(w.to_string());
                        break;
                    }
                }
            }
            created_meta = mv.get("createdAt").and_then(any_ms).unwrap_or(0);
            updated_meta = mv.get("updatedAt").and_then(any_ms).unwrap_or(0);
        }
    }
    let (mut created, mut updated) = (created_meta, updated_meta);
    if created == 0 {
        created = if min_ts != i64::MAX { min_ts } else {
            std::fs::metadata(path).and_then(|m| m.created()).map(sys_time_ms).unwrap_or(0)
        };
    }
    if updated == 0 {
        updated = if max_ts > 0 { max_ts } else {
            std::fs::metadata(path).and_then(|m| m.modified()).map(sys_time_ms).unwrap_or(0)
        };
    }
    let mut s = base_session(spec.source, &cand.source_id, path);
    s.title = title;
    s.project = project;
    s.created_at = created;
    s.updated_at = updated;
    s.messages = messages;
    if s.title.is_empty() {
        if let Some(first) = s.messages.iter().find(|m| m.role == "user") {
            s.title = clean_title(&first.text);
        }
    }
    s.finalize();
    Ok(Some(s))
}

macro_rules! cline_source {
    ($ty:ty, $spec:expr, $name:literal, $label:literal) => {
        impl Source for $ty {
            fn name(&self) -> &'static str {
                $name
            }
            fn label(&self) -> &'static str {
                $label
            }
            fn discover(&self) -> DiscoverResult {
                discover_cline(&$spec)
            }
            fn load(&self, cand: &Candidate) -> Result<Option<RawSession>> {
                load_cline(&$spec, cand)
            }
        }
    };
}

cline_source!(ClineSource, CLINE, "cline", "Cline");
cline_source!(RooSource, ROO, "roo", "Roo Code");
cline_source!(KiloSource, KILO, "kilo", "Kilo Code");
