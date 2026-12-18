use super::{any_ms, base_session, candidate_for, Source};
use crate::model::{Candidate, DiscoverResult, RawMessage, RawSession, SourceError};
use crate::util::{clean_title, env_path, home_dir};
use anyhow::{anyhow, bail, Result};
use serde_json::Value;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

pub struct GeminiSource;
pub struct QwenSource;

struct Spec {
    source: &'static str,
    label: &'static str,
    envs: &'static [&'static str],
    default_dir: &'static str,
}

const GEMINI: Spec = Spec {
    source: "gemini",
    label: "Gemini CLI",
    envs: &["GEMINI_CLI_HOME", "GEMINI_HOME"],
    default_dir: ".gemini",
};
const QWEN: Spec = Spec {
    source: "qwen",
    label: "Qwen Code",
    envs: &["QWEN_HOME"],
    default_dir: ".qwen",
};

fn find_root(spec: &Spec) -> Option<PathBuf> {
    let mut base = None;
    for e in spec.envs {
        if let Some(p) = env_path(e) {
            base = Some(p);
            break;
        }
    }
    let base = base.unwrap_or_else(|| home_dir().join(spec.default_dir));
    if !base.is_dir() {
        return None;
    }
    let tmp = base.join("tmp");
    if tmp.is_dir() { Some(tmp) } else { None }
}

fn load_projects(base: &Path) -> HashMap<String, String> {
    // projects.json: {"projects": {"<path>": "<hash-or-name>"}} — map hash -> path.
    let mut rev = HashMap::new();
    let Ok(text) = std::fs::read_to_string(base.join("projects.json")) else { return rev };
    let Ok(v) = serde_json::from_str::<Value>(&text) else { return rev };
    if let Some(obj) = v.get("projects").and_then(|p| p.as_object()) {
        for (path, val) in obj {
            if let Some(h) = val.as_str() {
                rev.insert(h.to_string(), path.clone());
            }
        }
    }
    rev
}

fn strip_chat_suffix(name: &str) -> &str {
    name.strip_suffix(".json").unwrap_or(name)
}

fn content_of(v: Option<&Value>) -> String {
    match v {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Array(items)) => {
            let mut out: Vec<String> = Vec::new();
            for b in items {
                if let Some(t) = b.get("text").and_then(|x| x.as_str()) {
                    if !t.trim().is_empty() {
                        out.push(t.to_string());
                    }
                }
            }
            out.join("\n\n")
        }
        _ => String::new(),
    }
}

fn msg_ts(v: &Value) -> i64 {
    v.get("timestamp").or_else(|| v.get("ts")).or_else(|| v.get("time")).and_then(any_ms).unwrap_or(0)
}

fn discover_gemini(spec: &Spec) -> DiscoverResult {
    let mut res = DiscoverResult::default();
    let Some(tmp) = find_root(spec) else { return res };
    res.detected = true;
    res.root = Some(tmp.to_string_lossy().to_string());
    let mut hashes: Vec<PathBuf> = match std::fs::read_dir(&tmp) {
        Ok(rd) => rd.flatten().map(|e| e.path()).collect(),
        Err(e) => {
            res.errors.push(SourceError { source_id: None, path: tmp.to_string_lossy().to_string(), message: e.to_string() });
            return res;
        }
    };
    hashes.sort();
    let mut seen: HashMap<String, PathBuf> = HashMap::new();
    for hash_dir in hashes {
        let Ok(m) = std::fs::symlink_metadata(&hash_dir) else { continue };
        if !m.is_dir() || m.file_type().is_symlink() {
            continue;
        }
        let chats = hash_dir.join("chats");
        if !chats.is_dir() {
            continue;
        }
        let mut files: Vec<PathBuf> = match std::fs::read_dir(&chats) {
            Ok(rd) => rd.flatten().map(|e| e.path()).collect(),
            Err(_) => continue,
        };
        files.sort();
        for path in files {
            let Some(name) = path.file_name().map(|n| n.to_string_lossy().to_string()) else { continue };
            if !name.to_ascii_lowercase().ends_with(".json") {
                continue;
            }
            let Ok(sm) = std::fs::symlink_metadata(&path) else { continue };
            if !sm.is_file() || sm.file_type().is_symlink() {
                continue;
            }
            // Read the small chat file to obtain its stable sessionId.
            let sid = match std::fs::read_to_string(&path).ok().and_then(|t| serde_json::from_str::<Value>(&t).ok()) {
                Some(v) => v.get("sessionId").and_then(|x| x.as_str()).filter(|s| !s.is_empty()).map(|s| s.to_string()).unwrap_or_else(|| strip_chat_suffix(&name).to_string()),
                None => {
                    res.errors.push(SourceError { source_id: None, path: path.to_string_lossy().to_string(), message: format!("cannot parse {} chat file", spec.label) });
                    continue;
                }
            };
            if seen.contains_key(&sid) {
                res.errors.push(SourceError { source_id: Some(sid.clone()), path: path.to_string_lossy().to_string(), message: format!("ambiguous {} session ID: {sid}", spec.label) });
                seen.insert(sid.clone(), PathBuf::new());
                continue;
            }
            seen.insert(sid.clone(), path);
        }
    }
    let mut pairs: Vec<(String, PathBuf)> = seen.into_iter().filter(|(_, p)| !p.as_os_str().is_empty()).collect();
    pairs.sort_by(|a, b| a.0.cmp(&b.0));
    for (sid, path) in pairs {
        if let Some(c) = candidate_for(&sid, &path) {
            res.candidates.push(c);
        }
    }
    res
}

fn load_gemini(spec: &Spec, cand: &Candidate) -> Result<Option<RawSession>> {
    let text = std::fs::read_to_string(&cand.path)?;
    let text = super::strip_bom(&text);
    let doc: Value = serde_json::from_str(&text).map_err(|e| anyhow!("invalid {} chat JSON: {e}", spec.label))?;
    let sid = doc.get("sessionId").and_then(|v| v.as_str()).filter(|s| !s.is_empty()).map(|s| s.to_string()).unwrap_or_else(|| cand.source_id.clone());
    let arr = doc.get("messages").or_else(|| doc.get("history")).and_then(|v| v.as_array()).cloned().unwrap_or_default();
    let mut messages: Vec<RawMessage> = Vec::new();
    let mut min_ts = i64::MAX;
    let mut max_ts = 0i64;
    for m in &arr {
        let typ = m.get("type").and_then(|v| v.as_str()).unwrap_or("");
        let role = match typ {
            "user" => "user",
            "gemini" | "model" | "assistant" => "assistant",
            _ => continue,
        };
        let text = content_of(m.get("content").or_else(|| m.get("text")));
        if text.trim().is_empty() {
            continue;
        }
        let ts = msg_ts(m);
        if ts > 0 {
            if ts < min_ts { min_ts = ts; }
            if ts > max_ts { max_ts = ts; }
        }
        messages.push(RawMessage { role: role.to_string(), text, ts });
    }
    if messages.is_empty() {
        bail!("{} session has no readable conversation", spec.label);
    }
    let hash = cand.path.parent().and_then(|p| p.parent()).and_then(|p| p.file_name()).map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    let base = cand.path.parent().and_then(|p| p.parent()).and_then(|p| p.parent()).and_then(|p| p.parent());
    let project = match base {
        Some(b) => load_projects(b).get(&hash).cloned(),
        None => None,
    };
    let title_doc = doc.get("title").and_then(|v| v.as_str()).filter(|s| !s.trim().is_empty()).map(|s| s.trim().to_string());
    let mut s = base_session(spec.source, &sid, &cand.path);
    s.title = title_doc.unwrap_or_default();
    s.project = project;
    s.created_at = doc.get("startTime").and_then(any_ms).unwrap_or(if min_ts != i64::MAX { min_ts } else { 0 });
    s.updated_at = doc.get("lastUpdated").and_then(any_ms).unwrap_or(max_ts).max(max_ts);
    s.messages = messages;
    if s.title.is_empty() {
        if let Some(first) = s.messages.iter().find(|m| m.role == "user") {
            s.title = clean_title(&first.text);
        }
    }
    s.finalize();
    Ok(Some(s))
}

impl Source for GeminiSource {
    fn name(&self) -> &'static str {
        "gemini"
    }
    fn label(&self) -> &'static str {
        "Gemini CLI"
    }
    fn discover(&self) -> DiscoverResult {
        discover_gemini(&GEMINI)
    }
    fn load(&self, cand: &Candidate) -> Result<Option<RawSession>> {
        load_gemini(&GEMINI, cand)
    }
}

impl Source for QwenSource {
    fn name(&self) -> &'static str {
        "qwen"
    }
    fn label(&self) -> &'static str {
        "Qwen Code"
    }
    fn discover(&self) -> DiscoverResult {
        discover_gemini(&QWEN)
    }
    fn load(&self, cand: &Candidate) -> Result<Option<RawSession>> {
        load_gemini(&QWEN, cand)
    }
}
