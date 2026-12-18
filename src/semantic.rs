use crate::config::SemanticConfig;
use crate::http;
use anyhow::{anyhow, bail, Result};
use rusqlite::types::Value as SqlValue;
use rusqlite::{params, Connection};
use serde::Serialize;
use serde_json::{json, Value};
use std::collections::HashMap;

// ---------------------------------------------------------------------------
// Embedding providers (OpenAI-compatible HTTP API, Ollama)
// ---------------------------------------------------------------------------

fn parse_vec(v: &Value) -> Result<Vec<f32>> {
    let arr = v.as_array().ok_or_else(|| anyhow!("嵌入向量不是数组"))?;
    let mut out = Vec::with_capacity(arr.len());
    for x in arr {
        out.push(x.as_f64().ok_or_else(|| anyhow!("嵌入向量包含非数值元素"))? as f32);
    }
    if out.is_empty() {
        bail!("嵌入向量为空");
    }
    Ok(out)
}

fn short_body(s: &str) -> String {
    let t: String = s.chars().take(300).collect();
    t.replace('\n', " ")
}

pub fn embed_texts(cfg: &SemanticConfig, texts: &[String]) -> Result<Vec<Vec<f32>>> {
    if texts.is_empty() {
        return Ok(Vec::new());
    }
    if !cfg.is_ready() {
        bail!("语义检索未启用或未配置（检查 enabled / provider / model / baseUrl）");
    }
    let provider = cfg.effective_provider().to_string();
    let base = cfg.effective_base_url();
    let model = cfg.effective_model();
    if provider == "ollama" {
        let url = format!("{}/api/embed", base.trim_end_matches('/'));
        let body = json!({ "model": model, "input": texts }).to_string();
        let (status, resp) = http::post_json(&url, &[], &body, 300_000)?;
        if status != 200 {
            bail!("Ollama 嵌入请求失败（HTTP {status}）：{}", short_body(&resp));
        }
        let v: Value = serde_json::from_str(&resp).map_err(|e| anyhow!("Ollama 响应不是合法 JSON：{e}"))?;
        let arr = v
            .get("embeddings")
            .and_then(|x| x.as_array())
            .ok_or_else(|| anyhow!("Ollama 响应缺少 embeddings 字段（需要 /api/embed 接口）"))?;
        if arr.len() != texts.len() {
            bail!("Ollama 返回 {} 个向量，期望 {} 个", arr.len(), texts.len());
        }
        let mut out = Vec::with_capacity(arr.len());
        for a in arr {
            out.push(parse_vec(a)?);
        }
        return Ok(out);
    }
    // OpenAI-compatible: POST {base}/embeddings
    let url = if base.ends_with("/embeddings") {
        base.clone()
    } else {
        format!("{}/embeddings", base.trim_end_matches('/'))
    };
    let mut headers: Vec<String> = Vec::new();
    if let Some(key) = cfg.resolve_api_key() {
        headers.push(format!("Authorization: Bearer {key}"));
    }
    let body = json!({ "model": model, "input": texts }).to_string();
    let (status, resp) = http::post_json(&url, &headers, &body, 300_000)?;
    if status != 200 && status != 201 {
        bail!("嵌入 API 请求失败（HTTP {status}）：{}", short_body(&resp));
    }
    let v: Value = serde_json::from_str(&resp).map_err(|e| anyhow!("嵌入 API 响应不是合法 JSON：{e}"))?;
    let data = v
        .get("data")
        .and_then(|d| d.as_array())
        .ok_or_else(|| anyhow!("嵌入 API 响应缺少 data 字段"))?;
    let mut indexed: Vec<(usize, Vec<f32>)> = Vec::with_capacity(data.len());
    for (pos, item) in data.iter().enumerate() {
        let idx = item.get("index").and_then(|i| i.as_u64()).map(|i| i as usize).unwrap_or(pos);
        let emb = item.get("embedding").ok_or_else(|| anyhow!("嵌入 API 响应缺少 embedding 字段"))?;
        indexed.push((idx, parse_vec(emb)?));
    }
    indexed.sort_by_key(|(i, _)| *i);
    if indexed.len() != texts.len() {
        bail!("嵌入 API 返回 {} 个向量，期望 {} 个", indexed.len(), texts.len());
    }
    Ok(indexed.into_iter().map(|(_, v)| v).collect())
}

pub fn embed_query(cfg: &SemanticConfig, text: &str) -> Result<Vec<f32>> {
    let mut vs = embed_texts(cfg, &[text.to_string()])?;
    vs.pop().ok_or_else(|| anyhow!("嵌入服务没有返回向量"))
}

// ---------------------------------------------------------------------------
// float16 vector storage + brute-force cosine
// ---------------------------------------------------------------------------

fn f32_to_f16(value: f32) -> u16 {
    let x = value.to_bits();
    let sign = ((x >> 16) & 0x8000) as u16;
    let mut exp = ((x >> 23) & 0xFF) as i32;
    let mut mant = x & 0x007F_FFFF;
    if exp == 0xFF {
        return sign | 0x7C00 | if mant != 0 { 0x0200 | (mant >> 13) as u16 } else { 0 };
    }
    exp = exp - 127 + 15;
    if exp >= 31 {
        return sign | 0x7C00;
    }
    if exp <= 0 {
        if exp < -10 {
            return sign;
        }
        mant = (mant | 0x0080_0000) >> (1 - exp);
        return sign | ((mant >> 13) as u16);
    }
    sign | ((exp as u16) << 10) | ((mant >> 13) as u16)
}

fn f16_to_f32(h: u16) -> f32 {
    let sign = ((h & 0x8000) as u32) << 16;
    let exp = ((h >> 10) & 0x1F) as u32;
    let mant = (h & 0x3FF) as u32;
    let bits = if exp == 0 {
        if mant == 0 {
            sign
        } else {
            let mut e: u32 = 127 - 15 + 1;
            let mut m = mant;
            while (m & 0x400) == 0 {
                m <<= 1;
                e = e.wrapping_sub(1);
            }
            m &= 0x3FF;
            sign | (e << 23) | (m << 13)
        }
    } else if exp == 31 {
        sign | 0x7F80_0000 | (mant << 13)
    } else {
        sign | ((exp + 127 - 15) << 23) | (mant << 13)
    };
    f32::from_bits(bits)
}

pub fn encode_vec(v: &[f32]) -> Vec<u8> {
    let mut out = Vec::with_capacity(v.len() * 2);
    for f in v {
        out.extend_from_slice(&f32_to_f16(*f).to_le_bytes());
    }
    out
}

pub fn decode_vec(blob: &[u8]) -> Vec<f32> {
    let n = blob.len() / 2;
    let mut out = Vec::with_capacity(n);
    for i in 0..n {
        let h = u16::from_le_bytes([blob[i * 2], blob[i * 2 + 1]]);
        out.push(f16_to_f32(h));
    }
    out
}

pub fn cosine(a: &[f32], b: &[f32]) -> f32 {
    if a.len() != b.len() || a.is_empty() {
        return 0.0;
    }
    let mut dot = 0.0f32;
    let mut na = 0.0f32;
    let mut nb = 0.0f32;
    for i in 0..a.len() {
        dot += a[i] * b[i];
        na += a[i] * a[i];
        nb += b[i] * b[i];
    }
    if na <= 0.0 || nb <= 0.0 {
        return 0.0;
    }
    dot / (na.sqrt() * nb.sqrt())
}

// ---------------------------------------------------------------------------
// Chunking + indexing
// ---------------------------------------------------------------------------

pub fn chunk_text(text: &str, chunk_chars: usize, overlap: usize) -> Vec<String> {
    let chars: Vec<char> = text.chars().collect();
    let chunk_chars = chunk_chars.max(50);
    if chars.len() <= chunk_chars {
        return vec![text.to_string()];
    }
    let overlap = overlap.min(chunk_chars / 2);
    let step = (chunk_chars - overlap).max(1);
    let mut out = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        let end = (i + chunk_chars).min(chars.len());
        out.push(chars[i..end].iter().collect::<String>());
        if end >= chars.len() {
            break;
        }
        i += step;
    }
    out
}

#[derive(Serialize, Default, Clone, Debug)]
pub struct IndexReport {
    pub pending_messages: usize,
    pub created_chunks: usize,
    pub embedded_chunks: usize,
    pub dim: Option<usize>,
}

#[derive(Serialize, Default, Clone, Debug)]
pub struct SemanticStatus {
    pub enabled: bool,
    pub ready: bool,
    pub provider: String,
    pub base_url: String,
    pub model: String,
    pub has_api_key: bool,
    pub total_chunks: i64,
    pub embedded_chunks: i64,
    pub embedded_sessions: i64,
    pub dim: Option<i64>,
}

pub fn status(conn: &Connection, cfg: &SemanticConfig) -> SemanticStatus {
    let total_chunks: i64 = conn.query_row("SELECT COUNT(*) FROM chunks", [], |r| r.get(0)).unwrap_or(0);
    let embedded_chunks: i64 = conn.query_row("SELECT COUNT(*) FROM chunks WHERE vec IS NOT NULL", [], |r| r.get(0)).unwrap_or(0);
    let embedded_sessions: i64 = conn.query_row("SELECT COUNT(DISTINCT session_id) FROM chunks WHERE vec IS NOT NULL", [], |r| r.get(0)).unwrap_or(0);
    let dim: Option<i64> = conn.query_row("SELECT MAX(dim) FROM chunks WHERE vec IS NOT NULL", [], |r| r.get(0)).unwrap_or(None);
    SemanticStatus {
        enabled: cfg.enabled,
        ready: cfg.is_ready(),
        provider: cfg.effective_provider().to_string(),
        base_url: cfg.effective_base_url(),
        model: cfg.effective_model(),
        has_api_key: cfg.resolve_api_key().is_some(),
        total_chunks,
        embedded_chunks,
        embedded_sessions,
        dim,
    }
}

/// Create chunks for messages that have none, then embed them in batches.
pub fn index_pending(conn: &mut Connection, cfg: &SemanticConfig) -> Result<IndexReport> {
    if !cfg.is_ready() {
        bail!("语义检索未启用或未配置嵌入模型");
    }
    let rows: Vec<(i64, i64, String)> = {
        let mut stmt = conn.prepare(
            "SELECT m.id, m.session_id, m.text FROM messages m JOIN sessions s ON s.id=m.session_id \
             WHERE s.missing=0 AND m.role IN ('user','assistant','summary') AND length(m.text) >= 12 \
             AND NOT EXISTS (SELECT 1 FROM chunks c WHERE c.message_id = m.id) ORDER BY m.id",
        )?;
        let it = stmt.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?, r.get::<_, String>(2)?)))?;
        it.collect::<std::result::Result<Vec<_>, _>>()?
    };
    if rows.is_empty() {
        return Ok(IndexReport::default());
    }
    let tx = conn.transaction()?;
    let chunk_chars = cfg.chunk_chars.clamp(100, 4000);
    let overlap = cfg.overlap_chars.min(chunk_chars / 2);
    let mut pending: Vec<(i64, String)> = Vec::new();
    let mut created = 0usize;
    {
        let mut ins = tx.prepare("INSERT INTO chunks(session_id, message_id, text) VALUES (?1, ?2, ?3)")?;
        for (_mid, sid, text) in &rows {
            for ch in chunk_text(text, chunk_chars, overlap).into_iter().take(16) {
                ins.execute(params![sid, _mid, ch])?;
                let cid = tx.last_insert_rowid();
                pending.push((cid, ch));
                created += 1;
            }
        }
    }
    let batch = cfg.batch_size.clamp(1, 64);
    let mut dim: Option<usize> = None;
    let mut embedded = 0usize;
    {
        let mut upd = tx.prepare("UPDATE chunks SET vec=?2, dim=?3 WHERE id=?1")?;
        for group in pending.chunks(batch) {
            let texts: Vec<String> = group.iter().map(|(_, t)| t.clone()).collect();
            let vecs = embed_texts(cfg, &texts)?;
            if vecs.len() != group.len() {
                bail!("嵌入服务返回的向量数量与请求不一致");
            }
            for ((cid, _), v) in group.iter().zip(vecs.iter()) {
                let blob = encode_vec(v);
                upd.execute(params![cid, blob, v.len() as i64])?;
                dim = Some(v.len());
                embedded += 1;
            }
        }
    }
    tx.commit()?;
    Ok(IndexReport { pending_messages: rows.len(), created_chunks: created, embedded_chunks: embedded, dim })
}

#[derive(Clone, Debug)]
pub struct SemHit {
    pub session_id: i64,
    pub score: f32,
    pub text: String,
}

/// Brute-force cosine similarity over all embedded chunks (float16 blobs decoded on the fly).
pub fn rank_sessions(
    conn: &Connection,
    qvec: &[f32],
    include_archived: bool,
    include_missing: bool,
    sources: &[String],
    project: Option<&str>,
    limit: usize,
) -> Result<Vec<SemHit>> {
    let mut sql = String::from(
        "SELECT c.session_id, c.text, c.vec, c.dim FROM chunks c JOIN sessions s ON s.id=c.session_id WHERE c.vec IS NOT NULL AND c.dim = ?",
    );
    let mut vals: Vec<SqlValue> = vec![SqlValue::Integer(qvec.len() as i64)];
    if !include_missing {
        sql.push_str(" AND s.missing=0");
    }
    if !include_archived {
        sql.push_str(" AND s.archived=0");
    }
    if !sources.is_empty() {
        let marks = vec!["?"; sources.len()].join(",");
        sql.push_str(&format!(" AND s.source IN ({marks})"));
        for src in sources {
            vals.push(SqlValue::Text(src.clone()));
        }
    }
    if let Some(p) = project.filter(|s| !s.is_empty()) {
        sql.push_str(" AND s.project=?");
        vals.push(SqlValue::Text(p.to_string()));
    }
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map(rusqlite::params_from_iter(vals.iter()), |r| {
        Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?, r.get::<_, Vec<u8>>(2)?, r.get::<_, Option<i64>>(3)?))
    })?;
    let mut best: HashMap<i64, (f32, String)> = HashMap::new();
    for row in rows {
        let (sid, text, blob, dim) = row?;
        if let Some(d) = dim {
            if d as usize != qvec.len() {
                continue;
            }
        }
        let vec = decode_vec(&blob);
        if vec.len() != qvec.len() {
            continue;
        }
        let score = cosine(qvec, &vec);
        match best.get(&sid) {
            Some((s, _)) if *s >= score => {}
            _ => {
                best.insert(sid, (score, text));
            }
        }
    }
    let mut hits: Vec<SemHit> = best
        .into_iter()
        .map(|(session_id, (score, text))| SemHit { session_id, score, text })
        .collect();
    hits.sort_by(|a, b| b.score.partial_cmp(&a.score).unwrap_or(std::cmp::Ordering::Equal));
    hits.truncate(limit);
    Ok(hits)
}

// ---------------------------------------------------------------------------
// On-demand embedding worker: reads JSON lines from stdin, exits after idle timeout.
// Request:  {"texts": ["...", "..."]}
// Response: {"vectors": [[...], ...]}  or  {"error": "..."}
// ---------------------------------------------------------------------------

pub fn run_worker(cfg: &SemanticConfig, idle_seconds: u64) -> Result<()> {
    use std::io::{BufRead, Write};
    use std::sync::mpsc;
    use std::time::Duration;
    let (tx, rx) = mpsc::channel::<std::io::Result<String>>();
    std::thread::spawn(move || {
        let stdin = std::io::stdin();
        for line in stdin.lock().lines() {
            if tx.send(line).is_err() {
                break;
            }
        }
    });
    let stdout = std::io::stdout();
    let mut out = stdout.lock();
    loop {
        let line = match rx.recv_timeout(Duration::from_secs(idle_seconds.max(1))) {
            Ok(Ok(l)) => l,
            Ok(Err(_)) | Err(mpsc::RecvTimeoutError::Disconnected) => break,
            Err(mpsc::RecvTimeoutError::Timeout) => break,
        };
        if line.trim().is_empty() {
            continue;
        }
        let req: Value = match serde_json::from_str(&line) {
            Ok(v) => v,
            Err(e) => {
                writeln!(out, "{}", json!({"error": format!("invalid request: {e}")}))?;
                out.flush()?;
                continue;
            }
        };
        let texts: Vec<String> = req
            .get("texts")
            .and_then(|v| v.as_array())
            .map(|a| a.iter().filter_map(|x| x.as_str().map(|s| s.to_string())).collect())
            .unwrap_or_default();
        match embed_texts(cfg, &texts) {
            Ok(vecs) => {
                writeln!(out, "{}", json!({"vectors": vecs}))?;
            }
            Err(e) => {
                writeln!(out, "{}", json!({"error": format!("{e:#}")}))?;
            }
        }
        out.flush()?;
    }
    Ok(())
}
