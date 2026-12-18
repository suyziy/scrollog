#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use anyhow::{bail, Result};
use clap::{Parser, Subcommand};
use rusqlite::Connection;
use std::path::PathBuf;
use scrollog::model::DiscoverResult;
use scrollog::config;
use scrollog::search::{self, SearchQuery};
use scrollog::semantic;
use scrollog::sync;

#[derive(Parser)]
#[command(name = "scrollog", version, about = "回卷 · Scrollog — 本地 AI Agent 记忆归档与检索")]
struct Cli {
    /// 归档数据库路径（默认 ~/.scrollog/memory.db，可用 SCROLLOG_DB 覆盖）
    #[arg(long, global = true)]
    db: Option<PathBuf>,
    #[command(subcommand)]
    cmd: Option<Cmd>,
}

#[derive(Subcommand, Clone)]
enum Cmd {
    /// 探测本机来源（不写数据库）
    Scan {
        #[arg(long)] source: Option<String>,
        #[arg(long)] json: bool,
    },
    /// 同步本机会话到归档数据库
    Sync {
        #[arg(long)] source: Option<String>,
        /// 忽略文件签名，强制重新解析所有候选
        #[arg(long)] force: bool,
        #[arg(long)] json: bool,
    },
    /// 关键词检索
    Search {
        #[arg(required = true, num_args = 1..)] query: Vec<String>,
        #[arg(long)] source: Option<String>,
        #[arg(long)] project: Option<String>,
        #[arg(long, default_value_t = 30)] limit: usize,
        #[arg(long, default_value = "relevance")] sort: String,
        /// 检索模式: keyword | semantic | hybrid
        #[arg(long, default_value = "keyword")] mode: String,
        #[arg(long)] archived: bool,
        #[arg(long)] json: bool,
    },
    /// 最近更新的会话
    Recent {
        #[arg(long, default_value_t = 20)] limit: usize,
        #[arg(long)] json: bool,
    },
    /// 查看会话全文
    Show {
        id: Option<i64>,
        #[arg(long)] source: Option<String>,
        #[arg(long)] source_id: Option<String>,
        #[arg(long)] json: bool,
        #[arg(long)] md: bool,
    },
    /// 归档统计与来源状态
    Stats {
        #[arg(long)] json: bool,
    },
    /// 为语义检索建立/补全向量索引
    Index {
        /// 清空已有分块与向量后重建
        #[arg(long)] force: bool,
        #[arg(long)] json: bool,
    },
    /// 嵌入 worker：从 stdin 读取 {"texts":[...]}，输出 {"vectors":[...]}，空闲后自动退出
    EmbedWorker {
        #[arg(long, default_value_t = 60)] idle_seconds: u64,
    },
    /// 显示当前配置（密钥会被隐藏）
    ConfigShow,
    /// 修改语义检索配置
    SetSemantic {
        #[arg(long)] enable: bool,
        #[arg(long)] disable: bool,
        #[arg(long)] provider: Option<String>,
        #[arg(long)] base_url: Option<String>,
        #[arg(long)] model: Option<String>,
        #[arg(long)] api_key_env: Option<String>,
        #[arg(long)] api_key: Option<String>,
    },
    /// 以 MCP stdio 服务器运行
    McpStdio,
}

fn main() {
    let cli = Cli::parse();
    if let Err(e) = run(cli) {
        eprintln!("错误: {e:#}");
        std::process::exit(1);
    }
}

fn resolve_db(cli: &Cli) -> PathBuf {
    cli.db.clone().unwrap_or_else(scrollog::default_db_path)
}

fn open(cli: &Cli) -> Result<Connection> {
    scrollog::db::open_db(&resolve_db(cli))
}

fn fmt_ms(ms: i64) -> String {
    if ms <= 0 {
        return "-".into();
    }
    chrono::DateTime::from_timestamp_millis(ms)
        .map(|d| d.with_timezone(&chrono::Local).format("%Y-%m-%d %H:%M").to_string())
        .unwrap_or_else(|| ms.to_string())
}

fn fmt_bytes(n: i64) -> String {
    if n < 1024 {
        return format!("{n} B");
    }
    let kb = n as f64 / 1024.0;
    if kb < 1024.0 {
        return format!("{kb:.1} KB");
    }
    let mb = kb / 1024.0;
    format!("{mb:.2} MB")
}

fn plain(s: &str) -> String {
    s.replace("<mark>", "").replace("</mark>", "").replace("&lt;", "<").replace("&gt;", ">").replace("&amp;", "&").replace("\n", " ")
}

fn print_discover(res: &DiscoverResult) {
    println!("  root: {}", res.root.clone().unwrap_or_else(|| "-".into()));
    println!("  candidates: {}  legacy: {}  errors: {}", res.candidates.len(), res.legacy_count, res.errors.len());
    for note in &res.notes {
        println!("  note: {note}");
    }
    for e in res.errors.iter().take(8) {
        println!("  error [{}]: {}", e.source_id.clone().unwrap_or_else(|| e.path.clone()), e.message);
    }
    if res.errors.len() > 8 {
        println!("  ... 另有 {} 个错误", res.errors.len() - 8);
    }
}

fn run(cli: Cli) -> Result<()> {
    match cli.cmd.clone() {
        None => {
            let db = resolve_db(&cli);
            scrollog::app::run_gui(db)
        }
        Some(Cmd::Scan { source, json }) => {
            let mut found_any = false;
            for src in scrollog::sources::all() {
                if let Some(want) = &source {
                    if src.name() != want {
                        continue;
                    }
                }
                found_any = true;
                let res = src.discover();
                if json {
                    let v = serde_json::json!({
                        "source": src.name(),
                        "label": src.label(),
                        "detected": res.detected,
                        "root": res.root,
                        "candidates": res.candidates.iter().map(|c| serde_json::json!({"id": c.source_id, "path": c.path, "size": c.size, "mtime": c.mtime_ms})).collect::<Vec<_>>(),
                        "legacy_count": res.legacy_count,
                        "notes": res.notes,
                        "errors": res.errors.iter().map(|e| serde_json::json!({"source_id": e.source_id, "path": e.path, "message": e.message})).collect::<Vec<_>>(),
                    });
                    println!("{}", serde_json::to_string_pretty(&v)?);
                } else {
                    let mark = if res.detected { "已发现" } else { "未安装" };
                    println!("{} ({}) — {}", src.label(), src.name(), mark);
                    if res.detected {
                        print_discover(&res);
                    }
                }
            }
            if !found_any {
                bail!("未知来源: {}", source.unwrap_or_default());
            }
            Ok(())
        }
        Some(Cmd::Sync { source, json, force }) => {
            let cfg = config::load_config();
            if cfg.selected_sources.is_none() {
                bail!("尚未选择要读取的 Agent：请先启动桌面应用完成首次选择");
            }
            let mut conn = open(&cli)?;
            if let Some(want) = &source {
                if !cfg.source_enabled(want) {
                    bail!("来源 {want} 未被选为读取来源");
                }
                let Some(src) = scrollog::sources::all().into_iter().find(|s| s.name() == want) else {
                    bail!("未知来源: {want}");
                };
                let sr = sync::sync_one_with(&mut conn, src.as_ref(), force)?;
                if json {
                    println!("{}", serde_json::to_string_pretty(&sr)?);
                } else {
                    println!("{} ({}) — {} in {}ms", sr.label, sr.source, if sr.detected { "已发现" } else { "未安装" }, sr.duration_ms);
                    if sr.detected {
                        println!("  scanned {} | added {} | updated {} | unchanged {} | removed {} | errors {} | legacy {}", sr.scanned, sr.added, sr.updated, sr.unchanged, sr.removed, sr.errors, sr.legacy);
                        for note in &sr.notes {
                            println!("  note: {note}");
                        }
                    }
                }
                return Ok(());
            }
            let report = if force { sync::sync_all_with(&mut conn, true)? } else { sync::sync_all(&mut conn)? };
            if json {
                println!("{}", serde_json::to_string_pretty(&report)?);
            } else {
                for sr in &report.sources {
                    if sr.detected {
                        println!("{:14} {:>4} sessions  (+{} ~{} ={} -{})  errors {}  legacy {}  {} ms", sr.label, sr.scanned, sr.added, sr.updated, sr.unchanged, sr.removed, sr.errors, sr.legacy, sr.duration_ms);
                        for note in &sr.notes {
                            println!("               note: {note}");
                        }
                    } else {
                        println!("{:14} 未安装/未发现", sr.label);
                    }
                }
                println!("总计: {} 个会话；新增 {}，更新 {}，未变 {}，移除 {}，错误 {}；耗时 {} ms", report.total_sessions, report.added, report.updated, report.unchanged, report.removed, report.errors, report.duration_ms);
            }
            Ok(())
        }
        Some(Cmd::Search { query, source, project, limit, sort, mode, archived, json }) => {
            let conn = open(&cli)?;
            let q = SearchQuery {
                q: query.join(" "),
                source,
                sources: None,
                project,
                from_ms: None,
                to_ms: None,
                limit: Some(limit),
                offset: Some(0),
                sort: Some(sort),
                include_archived: Some(archived),
                include_missing: Some(false),
            };
            let cfg = config::load_config();
            let outcome = search::search_smart(&conn, &q, &mode, &cfg.semantic)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&outcome)?);
            } else {
                let hits = &outcome.hits;
                if let Some(note) = &outcome.note {
                    eprintln!("提示: {note}");
                }
                if hits.is_empty() {
                    println!("没有找到匹配的会话。");
                } else {
                    for h in hits {
                        println!("#{} [{}] {}  ({}, {} 条消息, score {:.2}, {} hits, {})", h.session_id, h.source, h.title, fmt_ms(h.updated_at), h.message_count, h.score, h.hits, h.match_kind);
                        if let Some(p) = &h.project {
                            println!("   项目: {p}");
                        }
                        if !h.snippet.is_empty() {
                            println!("   {}", plain(&h.snippet));
                        }
                    }
                    println!("共 {} 条结果（模式 {}，显示最多 {} 条）", hits.len(), outcome.mode_used, limit);
                }
            }
            Ok(())
        }
        Some(Cmd::Recent { limit, json }) => {
            let conn = open(&cli)?;
            let q = SearchQuery { limit: Some(limit), ..Default::default() };
            let hits = search::search(&conn, &q)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&hits)?);
            } else {
                for h in &hits {
                    println!("#{} [{}] {}  ({}, {} 条消息)  {}", h.session_id, h.source, h.title, fmt_ms(h.updated_at), h.message_count, h.project.clone().unwrap_or_default());
                }
            }
            Ok(())
        }
        Some(Cmd::Show { id, source, source_id, json, md }) => {
            let conn = open(&cli)?;
            let detail = match (id, source, source_id) {
                (Some(id), _, _) => search::get_session(&conn, id)?,
                (None, Some(src), Some(sid)) => search::get_session_by_source(&conn, &src, &sid)?,
                _ => bail!("用法: show <id> 或 show --source <source> --source-id <id>"),
            };
            let Some(s) = detail else {
                bail!("未找到该会话");
            };
            if json {
                println!("{}", serde_json::to_string_pretty(&s)?);
            } else if md {
                println!("# {}\n", s.title);
                println!("- 来源: {} / {}", s.source, s.source_id);
                if let Some(p) = &s.project {
                    println!("- 项目: {p}");
                }
                println!("- 时间: {} → {}", fmt_ms(s.created_at), fmt_ms(s.updated_at));
                println!("- 消息: {}\n", s.message_count);
                for m in &s.messages {
                    let who = match m.role.as_str() {
                        "user" => "用户",
                        "assistant" => "助手",
                        "summary" => "摘要",
                        other => other,
                    };
                    println!("## {who} · {}\n", fmt_ms(m.ts));
                    println!("{}\n", m.text);
                }
            } else {
                println!("{}  [#{} {} / {}]", s.title, s.id, s.source, s.source_id);
                if let Some(p) = &s.project {
                    println!("项目: {p}");
                }
                println!("时间: {} → {} | 消息: {}", fmt_ms(s.created_at), fmt_ms(s.updated_at), s.message_count);
                println!("---");
                for m in &s.messages {
                    let who = match m.role.as_str() {
                        "user" => "用户",
                        "assistant" => "助手",
                        "summary" => "摘要",
                        other => other,
                    };
                    println!("[{who} {}]", fmt_ms(m.ts));
                    println!("{}\n", m.text);
                }
            }
            Ok(())
        }
        Some(Cmd::Stats { json }) => {
            let path = resolve_db(&cli);
            let conn = open(&cli)?;
            let st = scrollog::stats::stats(&conn, &path)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&st)?);
            } else {
                println!("{}", scrollog::APP_NAME);
                println!("数据库: {} ({})", st.db_path, fmt_bytes(st.db_size_bytes));
                println!("会话: {} | 消息: {} | 最近同步: {} ({} ms)", st.total_sessions, st.total_messages, fmt_ms(st.last_sync_at), st.last_sync_duration_ms);
                println!("--- 来源 ---");
                for s in &st.sources {
                    let state = if s.detected { "已安装" } else { "未发现" };
                    println!("{:14} ({:12}) {:<4} 会话 {:>4} 消息 {:>5} 错误 {} 旧格式 {}{}", s.label, s.source, state, s.session_count, s.message_count, s.error_count, s.legacy_count, if s.experimental { " [实验性]" } else { "" });
                    if let Some(e) = &s.last_error {
                        println!("    last error: {e}");
                    }
                }
                println!("--- 最近同步错误 ({}) ---", st.recent_errors.len());
                for e in st.recent_errors.iter().take(10) {
                    println!("  [{}] {} — {}", e.source, e.path, e.message);
                }
            }
            Ok(())
        }
        Some(Cmd::Index { force, json }) => {
            let mut conn = open(&cli)?;
            let cfg = config::load_config();
            if force {
                conn.execute("DELETE FROM chunks", [])?;
            }
            let report = semantic::index_pending(&mut conn, &cfg.semantic)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&report)?);
            } else {
                println!("向量索引完成: 待处理消息 {}，新建分块 {}，已嵌入 {}，维度 {}", report.pending_messages, report.created_chunks, report.embedded_chunks, report.dim.map(|d| d.to_string()).unwrap_or_else(|| "-".into()));
            }
            Ok(())
        }
        Some(Cmd::EmbedWorker { idle_seconds }) => {
            let cfg = config::load_config();
            semantic::run_worker(&cfg.semantic, idle_seconds)?;
            Ok(())
        }
        Some(Cmd::ConfigShow) => {
            let cfg = config::load_config();
            let mut sem = cfg.semantic.sanitized();
            sem.api_key_env = cfg.semantic.api_key_env.clone();
            let v = serde_json::json!({
                "configPath": config::config_path(),
                "semantic": sem,
                "semanticReady": cfg.semantic.is_ready(),
                "resolveApiKeyFrom": if !cfg.semantic.api_key.trim().is_empty() { "config" } else { cfg.semantic.api_key_env.as_str() },
                "apiKeyAvailable": cfg.semantic.resolve_api_key().is_some(),
                "syncIntervalMinutes": cfg.sync_interval_minutes,
                "closeToTray": cfg.close_to_tray,
                "defaultSort": cfg.default_sort,
            });
            println!("{}", serde_json::to_string_pretty(&v)?);
            Ok(())
        }
        Some(Cmd::SetSemantic { enable, disable, provider, base_url, model, api_key_env, api_key }) => {
            let mut cfg = config::load_config();
            if enable { cfg.semantic.enabled = true; }
            if disable { cfg.semantic.enabled = false; }
            if let Some(v) = provider { cfg.semantic.provider = v; }
            if let Some(v) = base_url { cfg.semantic.base_url = v; }
            if let Some(v) = model { cfg.semantic.model = v; }
            if let Some(v) = api_key_env { cfg.semantic.api_key_env = v; }
            if let Some(v) = api_key { cfg.semantic.api_key = v; }
            config::save_config(&cfg)?;
            println!("配置已保存: {}", config::config_path().display());
            Ok(())
        }
        Some(Cmd::McpStdio) => {
            let conn = open(&cli)?;
            scrollog::mcp::serve(&conn)?;
            Ok(())
        }
    }
}
