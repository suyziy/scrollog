use crate::util::{env_path, home_dir};
use anyhow::{bail, Context, Result};
use serde::Serialize;
use serde_json::{Map, Value};
use std::path::{Path, PathBuf};

#[derive(Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct McpAgentInfo {
    pub id: String,
    pub label: String,
    pub detected: bool,
    pub supported: bool,
    pub connected: bool,
    pub config_path: String,
    pub note: String,
}

const SERVER_KEY: &str = "scrollog";
const DSH_START: &str = "# scrollog mcp:start";
const DSH_END: &str = "# scrollog mcp:end";

fn exe_path() -> String {
    std::env::current_exe()
        .map(|p| p.to_string_lossy().to_string())
        .unwrap_or_else(|_| "scrollog.exe".to_string())
}

/// Arguments passed to the Scrollog executable to start the MCP stdio server
/// against the same archive database.
fn mcp_args(db_path: &Path) -> Vec<String> {
    vec!["--db".to_string(), db_path.to_string_lossy().to_string(), "mcp-stdio".to_string()]
}

fn opencode_path() -> PathBuf {
    if let Some(x) = env_path("XDG_CONFIG_HOME") {
        return x.join("opencode").join("opencode.json");
    }
    home_dir().join(".config").join("opencode").join("opencode.json")
}

fn claude_json_path() -> PathBuf {
    if let Some(dir) = env_path("CLAUDE_CONFIG_DIR") {
        return dir.join(".claude.json");
    }
    home_dir().join(".claude.json")
}

fn minimax_path() -> PathBuf { home_dir().join(".minimax").join("mcp.json") }
fn codex_path() -> PathBuf { home_dir().join(".codex").join("config.toml") }
fn dsh_patch_path() -> PathBuf { home_dir().join(".dsh").join("cordis.patch.yml") }
fn gemini_path() -> PathBuf { home_dir().join(".gemini").join("settings.json") }
fn qwen_path() -> PathBuf { home_dir().join(".qwen").join("settings.json") }
fn cursor_path() -> PathBuf { home_dir().join(".cursor").join("mcp.json") }

fn json_parent_key(id: &str) -> Option<&'static str> {
    match id {
        "minimax" | "claude-code" | "gemini" | "qwen" | "cursor" => Some("mcpServers"),
        "opencode" => Some("mcp"),
        _ => None,
    }
}

fn config_path_for(id: &str) -> Option<PathBuf> {
    match id {
        "minimax" => Some(minimax_path()),
        "codex" => Some(codex_path()),
        "claude-code" => Some(claude_json_path()),
        "opencode" => Some(opencode_path()),
        "dsh" => Some(dsh_patch_path()),
        "gemini" => Some(gemini_path()),
        "qwen" => Some(qwen_path()),
        "cursor" => Some(cursor_path()),
        _ => None,
    }
}

fn read_json_obj(path: &Path) -> Result<Map<String, Value>> {
    if !path.exists() {
        return Ok(Map::new());
    }
    let text = std::fs::read_to_string(path).with_context(|| format!("读取配置失败: {}", path.display()))?;
    let text = text.trim_start_matches('\u{feff}').trim();
    if text.is_empty() {
        return Ok(Map::new());
    }
    let v: Value = serde_json::from_str(text).with_context(|| format!("配置不是有效 JSON: {}", path.display()))?;
    match v {
        Value::Object(m) => Ok(m),
        _ => bail!("配置顶层不是 JSON 对象: {}", path.display()),
    }
}

fn write_json_obj(path: &Path, obj: &Map<String, Value>) -> Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let text = serde_json::to_string_pretty(&Value::Object(obj.clone()))?;
    std::fs::write(path, format!("{text}\n")).with_context(|| format!("写入配置失败: {}", path.display()))?;
    Ok(())
}

fn json_server_connected(path: &Path, parent_key: &str) -> bool {
    if !path.exists() {
        return false;
    }
    match read_json_obj(path) {
        Ok(obj) => obj.get(parent_key).and_then(|v| v.get(SERVER_KEY)).map(|v| !v.is_null()).unwrap_or(false),
        Err(_) => false,
    }
}

fn json_set_server(path: &Path, parent_key: &str, entry: Option<Value>) -> Result<()> {
    let mut obj = read_json_obj(path)?;
    match entry {
        Some(v) => {
            let parent = obj.entry(parent_key.to_string()).or_insert_with(|| Value::Object(Map::new()));
            if !parent.is_object() {
                *parent = Value::Object(Map::new());
            }
            if let Some(m) = parent.as_object_mut() {
                m.insert(SERVER_KEY.to_string(), v);
            }
        }
        None => {
            if let Some(m) = obj.get_mut(parent_key).and_then(|v| v.as_object_mut()) {
                m.remove(SERVER_KEY);
            }
        }
    }
    write_json_obj(path, &obj)
}

fn codex_connected(path: &Path) -> bool {
    let Ok(text) = std::fs::read_to_string(path) else { return false };
    text.lines().any(|l| l.trim().replace(' ', "") == "[mcp_servers.scrollog]")
}

fn dsh_connected(path: &Path) -> bool {
    let Ok(text) = std::fs::read_to_string(path) else { return false };
    text.contains(DSH_START)
}

fn config_connected(id: &str) -> bool {
    match id {
        "minimax" | "claude-code" | "gemini" | "qwen" | "cursor" => {
            json_server_connected(&config_path_for(id).unwrap(), json_parent_key(id).unwrap())
        }
        "opencode" => json_server_connected(&opencode_path(), "mcp"),
        "codex" => codex_connected(&codex_path()),
        "dsh" => dsh_connected(&dsh_patch_path()),
        _ => false,
    }
}

fn agent_info(id: &str, label: String, detected: bool, supported: bool) -> McpAgentInfo {
    let config_path = config_path_for(id).map(|p| p.to_string_lossy().to_string()).unwrap_or_default();
    let connected = supported && config_connected(id);
    let detected = detected || (!config_path.is_empty() && Path::new(&config_path).exists());
    let note = if !supported {
        "暂不支持一键接入 MCP"
    } else if connected {
        "已写入 MCP 配置；重启该 Agent 后生效"
    } else if detected {
        "点击一键连接写入 MCP 配置"
    } else {
        "本机未检测到"
    };
    McpAgentInfo {
        id: id.to_string(),
        label,
        detected,
        supported,
        connected,
        config_path,
        note: note.to_string(),
    }
}

/// List every supported agent source with detection + MCP connection state.
pub fn list_agents() -> Vec<McpAgentInfo> {
    let mut out = Vec::new();
    for src in crate::sources::all() {
        let id = src.name();
        let supported = config_path_for(id).is_some();
        let detected = src.discover().detected;
        out.push(agent_info(id, src.label().to_string(), detected, supported));
    }
    out
}

fn toml_str(s: &str) -> String {
    format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""))
}

fn codex_remove_section(text: &str) -> String {
    let mut out = String::new();
    let mut skip = false;
    for line in text.lines() {
        let t = line.trim();
        let is_header = t.starts_with('[') && t.ends_with(']');
        if is_header && t.replace(' ', "") == "[mcp_servers.scrollog]" {
            skip = true;
            continue;
        }
        if skip {
            if is_header {
                skip = false;
            } else {
                continue;
            }
        }
        out.push_str(line);
        out.push('\n');
    }
    out
}

fn codex_connect_text(text: &str, db_path: &Path) -> String {
    let mut cleaned = codex_remove_section(text);
    while cleaned.ends_with("\n\n") {
        cleaned.pop();
    }
    if !cleaned.is_empty() && !cleaned.ends_with('\n') {
        cleaned.push('\n');
    }
    if !cleaned.is_empty() {
        cleaned.push('\n');
    }
    let args = mcp_args(db_path).iter().map(|a| toml_str(a)).collect::<Vec<_>>().join(", ");
    cleaned.push_str("[mcp_servers.scrollog]\n");
    cleaned.push_str(&format!("command = {}\n", toml_str(&exe_path())));
    cleaned.push_str(&format!("args = [{args}]\n"));
    cleaned
}

fn yaml_single_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "''"))
}

fn dsh_block(db_path: &Path) -> String {
    let args = mcp_args(db_path).iter().map(|a| yaml_single_quote(a)).collect::<Vec<_>>().join(", ");
    format!(
        "{DSH_START} — managed by Scrollog, safe to delete\n- insert:\n    - id: mcp-scrollog\n      name: '@deepseek-ai/dsh-mcp-client'\n      config:\n        serverName: scrollog\n        transport: stdio\n        command: {}\n        args: [{args}]\n{DSH_END}\n",
        yaml_single_quote(&exe_path())
    )
}

fn dsh_remove_block(text: &str) -> String {
    let mut out = String::new();
    let mut skipping = false;
    for line in text.lines() {
        let t = line.trim();
        if t.starts_with(DSH_START) {
            skipping = true;
            continue;
        }
        if skipping {
            if t.starts_with(DSH_END) {
                skipping = false;
            }
            continue;
        }
        out.push_str(line);
        out.push('\n');
    }
    out
}

fn dsh_connect_text(text: &str, db_path: &Path) -> String {
    let mut cleaned = dsh_remove_block(text);
    while cleaned.ends_with("\n\n") {
        cleaned.pop();
    }
    if !cleaned.is_empty() && !cleaned.ends_with('\n') {
        cleaned.push('\n');
    }
    if !cleaned.is_empty() {
        cleaned.push('\n');
    }
    cleaned.push_str(&dsh_block(db_path));
    cleaned
}

fn connect_entry_json(id: &str, db_path: &Path) -> Option<Value> {
    let exe = exe_path();
    let args = mcp_args(db_path);
    match id {
        "minimax" => Some(serde_json::json!({
            "type": "stdio",
            "command": exe,
            "args": args,
            "env": {},
            "enabled": true,
            "description": "回卷 · Scrollog 本地记忆归档（只读检索）",
            "timeout": 30000
        })),
        "claude-code" | "gemini" | "qwen" | "cursor" => Some(serde_json::json!({
            "type": "stdio",
            "command": exe,
            "args": args
        })),
        "opencode" => {
            let mut cmd = vec![Value::String(exe)];
            cmd.extend(args.into_iter().map(Value::String));
            Some(serde_json::json!({
                "type": "local",
                "command": cmd,
                "enabled": true
            }))
        }
        _ => None,
    }
}

pub fn connect(id: &str, db_path: &Path) -> Result<McpAgentInfo> {
    let Some(src) = crate::sources::all().into_iter().find(|s| s.name() == id) else {
        bail!("未知 Agent: {id}");
    };
    let label = src.label().to_string();
    let detected = src.discover().detected;
    match id {
        "codex" => {
            let path = codex_path();
            let old = std::fs::read_to_string(&path).unwrap_or_default();
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent)?;
            }
            let new_text = codex_connect_text(&old, db_path);
            std::fs::write(&path, new_text).with_context(|| format!("写入配置失败: {}", path.display()))?;
        }
        "dsh" => {
            let path = dsh_patch_path();
            let old = std::fs::read_to_string(&path).unwrap_or_default();
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent)?;
            }
            let new_text = dsh_connect_text(&old, db_path);
            std::fs::write(&path, new_text).with_context(|| format!("写入配置失败: {}", path.display()))?;
        }
        "minimax" | "claude-code" | "opencode" | "gemini" | "qwen" | "cursor" => {
            let path = config_path_for(id).ok_or_else(|| anyhow::anyhow!("未知 Agent: {id}"))?;
            let key = json_parent_key(id).ok_or_else(|| anyhow::anyhow!("未知 Agent: {id}"))?;
            let entry = connect_entry_json(id, db_path).ok_or_else(|| anyhow::anyhow!("未知 Agent: {id}"))?;
            json_set_server(&path, key, Some(entry))?;
        }
        _ => bail!("暂不支持为 {label} 一键接入 MCP"),
    }
    let supported = config_path_for(id).is_some();
    Ok(agent_info(id, label, detected, supported))
}

pub fn disconnect(id: &str) -> Result<McpAgentInfo> {
    let Some(src) = crate::sources::all().into_iter().find(|s| s.name() == id) else {
        bail!("未知 Agent: {id}");
    };
    let label = src.label().to_string();
    let detected = src.discover().detected;
    match id {
        "codex" => {
            let path = codex_path();
            if path.exists() {
                let old = std::fs::read_to_string(&path).unwrap_or_default();
                let new_text = codex_remove_section(&old);
                std::fs::write(&path, new_text).with_context(|| format!("写入配置失败: {}", path.display()))?;
            }
        }
        "dsh" => {
            let path = dsh_patch_path();
            if path.exists() {
                let old = std::fs::read_to_string(&path).unwrap_or_default();
                let new_text = dsh_remove_block(&old);
                std::fs::write(&path, new_text).with_context(|| format!("写入配置失败: {}", path.display()))?;
            }
        }
        "minimax" | "claude-code" | "opencode" | "gemini" | "qwen" | "cursor" => {
            let path = config_path_for(id).ok_or_else(|| anyhow::anyhow!("未知 Agent: {id}"))?;
            let key = json_parent_key(id).ok_or_else(|| anyhow::anyhow!("未知 Agent: {id}"))?;
            if path.exists() {
                json_set_server(&path, key, None)?;
            }
        }
        _ => bail!("暂不支持为 {label} 一键断开 MCP"),
    }
    let supported = config_path_for(id).is_some();
    Ok(agent_info(id, label, detected, supported))
}
