use crate::search::{self, SearchQuery};
use anyhow::Result;
use rusqlite::Connection;
use serde_json::{json, Value};
use std::io::{BufRead, Write};

const PROTOCOLS: &[&str] = &["2024-11-05", "2025-03-26", "2025-06-18"];

pub fn serve(conn: &Connection) -> Result<()> {
    let stdin = std::io::stdin();
    let stdout = std::io::stdout();
    let mut out = std::io::BufWriter::new(stdout.lock());
    for line in stdin.lock().lines() {
        let line = match line {
            Ok(l) => l,
            Err(_) => break,
        };
        if line.trim().is_empty() {
            continue;
        }
        let req: Value = match serde_json::from_str(&line) {
            Ok(v) => v,
            Err(e) => {
                write_msg(&mut out, &json!({"jsonrpc":"2.0","id":Value::Null,"error":{"code":-32700,"message":format!("Parse error: {e}")}}))?;
                continue;
            }
        };
        let id = req.get("id").cloned();
        let method = req.get("method").and_then(|v| v.as_str()).unwrap_or("");
        let params = req.get("params").cloned().unwrap_or(Value::Null);
        if id.is_none() {
            // Notification (notifications/initialized, cancelled, ...): no response.
            continue;
        }
        let id = id.unwrap();
        let resp = match handle(conn, method, &params) {
            Ok(result) => json!({"jsonrpc":"2.0","id":id,"result":result}),
            Err((code, message)) => json!({"jsonrpc":"2.0","id":id,"error":{"code":code,"message":message}}),
        };
        write_msg(&mut out, &resp)?;
    }
    Ok(())
}

fn write_msg<W: Write>(out: &mut W, msg: &Value) -> Result<()> {
    serde_json::to_writer(&mut *out, msg)?;
    out.write_all(b"\n")?;
    out.flush()?;
    Ok(())
}

fn handle(conn: &Connection, method: &str, params: &Value) -> std::result::Result<Value, (i64, String)> {
    match method {
        "initialize" => {
            let requested = params.get("protocolVersion").and_then(|v| v.as_str()).unwrap_or("2024-11-05");
            let version = if PROTOCOLS.contains(&requested) { requested } else { "2024-11-05" };
            Ok(json!({
                "protocolVersion": version,
                "capabilities": { "tools": { "listChanged": false } },
                "serverInfo": { "name": "scrollog-agent-memory", "version": crate::APP_VERSION },
                "instructions": "回卷 · Scrollog 的本地只读记忆归档。用 search_memory 搜索本机各 AI 编程 Agent 的历史会话，用 get_session 读取全文，用 list_recent 查看最近会话。"
            }))
        }
        "ping" => Ok(json!({})),
        "tools/list" => Ok(json!({ "tools": tool_defs() })),
        "tools/call" => {
            let name = params.get("name").and_then(|v| v.as_str()).unwrap_or("");
            let args = params.get("arguments").cloned().unwrap_or_else(|| json!({}));
            match name {
                "search_memory" => Ok(tool_search(conn, &args)),
                "get_session" => Ok(tool_get_session(conn, &args)),
                "list_recent" => Ok(tool_list_recent(conn, &args)),
                other => Err((-32602, format!("Unknown tool: {other}"))),
            }
        }
        "resources/list" => Ok(json!({ "resources": [] })),
        "prompts/list" => Ok(json!({ "prompts": [] })),
        other => Err((-32601, format!("Method not found: {other}"))),
    }
}

fn tool_defs() -> Value {
    json!([
        {
            "name": "search_memory",
            "description": "Search the local archive of past AI coding-agent sessions (Codex, Claude Code, DeepSeek Harness, OpenCode, Pi, OMP, ZCode, Gemini CLI, Qwen Code, Cline, Roo Code, Kilo Code, Aider, Cursor) by keywords. Returns matching sessions with ids, snippets and metadata. Use get_session to read a full session.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "query": { "type": "string", "description": "Keywords to search for (Chinese or English)." },
                    "source": { "type": "string", "description": "Optional source filter, e.g. codex, claude-code, dsh, opencode, pi, omp, zcode, gemini, qwen, cline, roo, kilo, aider, cursor." },
                    "project": { "type": "string", "description": "Optional exact project path filter." },
                    "limit": { "type": "integer", "description": "Max results (default 10, max 50)." },
                    "sort": { "type": "string", "enum": ["relevance", "recent"], "description": "Sort order (default relevance)." }
                },
                "required": ["query"]
            }
        },
        {
            "name": "get_session",
            "description": "Read a full archived session transcript by its numeric session_id (as returned by search_memory or list_recent).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "session_id": { "type": "integer", "description": "Numeric session id from search results." }
                },
                "required": ["session_id"]
            }
        },
        {
            "name": "list_recent",
            "description": "List the most recently updated archived sessions across all local AI coding agents.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "limit": { "type": "integer", "description": "Max results (default 20, max 100)." },
                    "source": { "type": "string", "description": "Optional source filter." },
                    "project": { "type": "string", "description": "Optional exact project path filter." }
                }
            }
        }
    ])
}

fn tool_result(text: String, is_error: bool) -> Value {
    json!({ "content": [ { "type": "text", "text": text } ], "isError": is_error })
}

fn fmt_date(ms: i64) -> String {
    if ms <= 0 {
        return "-".into();
    }
    chrono::DateTime::from_timestamp_millis(ms)
        .map(|d| d.with_timezone(&chrono::Local).format("%Y-%m-%d %H:%M").to_string())
        .unwrap_or_else(|| ms.to_string())
}

fn tool_search(conn: &Connection, args: &Value) -> Value {
    let q = args.get("query").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
    if q.is_empty() {
        return tool_result("query 不能为空。".into(), true);
    }
    let limit = args.get("limit").and_then(|v| v.as_u64()).unwrap_or(10).clamp(1, 50) as usize;
    let query = SearchQuery {
        q: q.clone(),
        source: args.get("source").and_then(|v| v.as_str()).map(|s| s.to_string()),
        sources: None,
        project: args.get("project").and_then(|v| v.as_str()).map(|s| s.to_string()),
        limit: Some(limit),
        offset: Some(0),
        sort: args.get("sort").and_then(|v| v.as_str()).map(|s| s.to_string()),
        include_archived: Some(false),
        include_missing: Some(false),
        from_ms: None,
        to_ms: None,
    };
    match search::search(conn, &query) {
        Ok(hits) => {
            if hits.is_empty() {
                return tool_result(format!("未找到与「{q}」相关的历史会话。可以换个关键词，或先用 list_recent 浏览最近的会话。"), false);
            }
            let mut out = format!("找到 {} 条与「{q}」相关的历史会话：\n\n", hits.len());
            for (i, h) in hits.iter().enumerate() {
                out.push_str(&format!(
                    "{}. [{}] {}（session_id={}，{}，{} 条消息）\n",
                    i + 1, h.source, h.title, h.session_id, fmt_date(h.updated_at), h.message_count
                ));
                if let Some(p) = &h.project {
                    out.push_str(&format!("   项目：{p}\n"));
                }
                if !h.snippet.is_empty() {
                    let sn = h.snippet.replace("<mark>", "【").replace("</mark>", "】").replace('\n', " ");
                    out.push_str(&format!("   片段：{sn}\n"));
                }
            }
            out.push_str("\n用 get_session(session_id) 读取完整会话。");
            tool_result(out, false)
        }
        Err(e) => tool_result(format!("搜索失败：{e}"), true),
    }
}

fn tool_get_session(conn: &Connection, args: &Value) -> Value {
    let sid = args.get("session_id").and_then(|v| v.as_i64().or_else(|| v.as_str().and_then(|s| s.parse::<i64>().ok())));
    let Some(sid) = sid else {
        return tool_result("session_id 必须是整数。".into(), true);
    };
    match search::get_session(conn, sid) {
        Ok(Some(s)) => {
            let mut out = String::new();
            out.push_str(&format!("# {}\n", s.title));
            out.push_str(&format!("- session_id: {}\n- 来源: {} / {}\n", s.id, s.source, s.source_id));
            if let Some(p) = &s.project {
                out.push_str(&format!("- 项目: {p}\n"));
            }
            out.push_str(&format!("- 时间: {} → {}\n- 消息数: {}\n\n", fmt_date(s.created_at), fmt_date(s.updated_at), s.message_count));
            const MAX_CHARS: usize = 150_000;
            let mut used = out.chars().count();
            let mut truncated = false;
            for m in &s.messages {
                let who = match m.role.as_str() {
                    "user" => "用户",
                    "assistant" => "助手",
                    "summary" => "摘要",
                    other => other,
                };
                let block = format!("## {who} · {}\n{}\n\n", fmt_date(m.ts), m.text);
                let len = block.chars().count();
                if used + len > MAX_CHARS {
                    truncated = true;
                    break;
                }
                used += len;
                out.push_str(&block);
            }
            if truncated {
                out.push_str("\n[内容过长，后续消息已省略]");
            }
            tool_result(out, false)
        }
        Ok(None) => tool_result(format!("未找到 session_id={sid} 的会话。"), true),
        Err(e) => tool_result(format!("读取失败：{e}"), true),
    }
}

fn tool_list_recent(conn: &Connection, args: &Value) -> Value {
    let limit = args.get("limit").and_then(|v| v.as_u64()).unwrap_or(20).clamp(1, 100) as usize;
    let query = SearchQuery {
        q: String::new(),
        source: args.get("source").and_then(|v| v.as_str()).map(|s| s.to_string()),
        sources: None,
        project: args.get("project").and_then(|v| v.as_str()).map(|s| s.to_string()),
        limit: Some(limit),
        offset: Some(0),
        ..Default::default()
    };
    match search::search(conn, &query) {
        Ok(hits) => {
            if hits.is_empty() {
                return tool_result("归档中还没有会话。请先运行同步（GUI 或 scrollog sync）。".into(), false);
            }
            let mut out = format!("最近的 {} 条会话：\n\n", hits.len());
            for (i, h) in hits.iter().enumerate() {
                out.push_str(&format!(
                    "{}. [{}] {}（session_id={}，{}，{} 条消息）\n",
                    i + 1, h.source, h.title, h.session_id, fmt_date(h.updated_at), h.message_count
                ));
                if let Some(p) = &h.project {
                    out.push_str(&format!("   项目：{p}\n"));
                }
            }
            tool_result(out, false)
        }
        Err(e) => tool_result(format!("读取失败：{e}"), true),
    }
}
