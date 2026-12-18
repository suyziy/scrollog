use anyhow::Result;
use rusqlite::types::Value as SqlValue;
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};

#[derive(Debug, Clone, Deserialize, Default)]
pub struct SearchQuery {
    #[serde(default)]
    pub q: String,
    pub source: Option<String>,
    /// Optional multi-select source filter (source ids). Combined with `source`.
    pub sources: Option<Vec<String>>,
    pub project: Option<String>,
    pub from_ms: Option<i64>,
    pub to_ms: Option<i64>,
    pub limit: Option<usize>,
    pub offset: Option<usize>,
    pub sort: Option<String>,
    pub include_archived: Option<bool>,
    pub include_missing: Option<bool>,
}

#[derive(Serialize, Clone, Debug)]
pub struct SearchHit {
    pub session_id: i64,
    pub source: String,
    pub source_id: String,
    pub title: String,
    pub project: Option<String>,
    pub created_at: i64,
    pub updated_at: i64,
    pub archived: bool,
    pub missing: bool,
    pub message_count: i64,
    pub snippet: String,
    pub role: Option<String>,
    pub score: f64,
    pub hits: usize,
    pub matched_tokens: Vec<String>,
    pub match_kind: String,
}

#[derive(Debug, Clone)]
struct Filters {
    sources: Vec<String>,
    project: Option<String>,
    from_ms: Option<i64>,
    to_ms: Option<i64>,
    archived: bool,
    missing: bool,
}

impl Filters {
    fn from_query(q: &SearchQuery) -> Self {
        let mut sources: Vec<String> = Vec::new();
        if let Some(s) = q.source.as_ref().filter(|s| !s.is_empty()) {
            sources.push(s.clone());
        }
        if let Some(list) = &q.sources {
            for s in list {
                if !s.is_empty() && !sources.contains(s) {
                    sources.push(s.clone());
                }
            }
        }
        Filters {
            sources,
            project: q.project.clone().filter(|s| !s.is_empty()),
            from_ms: q.from_ms,
            to_ms: q.to_ms,
            archived: q.include_archived.unwrap_or(false),
            missing: q.include_missing.unwrap_or(false),
        }
    }
    /// Append WHERE clauses on alias `s` (sessions) and matching params.
    fn clauses(&self, alias: &str) -> (Vec<String>, Vec<SqlValue>) {
        let mut out = Vec::new();
        let mut params: Vec<SqlValue> = Vec::new();
        if !self.missing {
            out.push(format!("{alias}.missing = 0"));
        }
        if !self.archived {
            out.push(format!("{alias}.archived = 0"));
        }
        if !self.sources.is_empty() {
            let marks = vec!["?"; self.sources.len()].join(",");
            out.push(format!("{alias}.source IN ({marks})"));
            for src in &self.sources {
                params.push(SqlValue::Text(src.clone()));
            }
        }
        if let Some(p) = &self.project {
            out.push(format!("{alias}.project = ?"));
            params.push(SqlValue::Text(p.clone()));
        }
        if let Some(f) = self.from_ms {
            out.push(format!("{alias}.updated_at >= ?"));
            params.push(SqlValue::Integer(f));
        }
        if let Some(t) = self.to_ms {
            out.push(format!("{alias}.updated_at <= ?"));
            params.push(SqlValue::Integer(t));
        }
        (out, params)
    }
}

#[derive(Default)]
struct Agg {
    hits: usize,
    tokens: HashSet<String>,
    title_tokens: HashSet<String>,
    best_text: String,
    best_role: Option<String>,
    best_ts: i64,
    best_rank: f64,
    best_token_count: usize,
    bm25_best: f64,
}

fn char_eq_ci(a: char, b: char) -> bool {
    a == b || (a.is_ascii() && b.is_ascii() && a.eq_ignore_ascii_case(&b))
}

fn match_at(hay: &[char], tok: &[char], i: usize) -> bool {
    if tok.is_empty() || i + tok.len() > hay.len() {
        return false;
    }
    (0..tok.len()).all(|k| char_eq_ci(hay[i + k], tok[k]))
}

fn find_token(hay: &[char], tok: &[char], from: usize) -> Option<usize> {
    if tok.is_empty() || hay.len() < tok.len() {
        return None;
    }
    let mut i = from;
    while i + tok.len() <= hay.len() {
        if match_at(hay, tok, i) {
            return Some(i);
        }
        i += 1;
    }
    None
}

fn push_escaped(out: &mut String, c: char) {
    match c {
        '&' => out.push_str("&amp;"),
        '<' => out.push_str("&lt;"),
        '>' => out.push_str("&gt;"),
        _ => out.push(c),
    }
}

fn token_chars(tokens: &[String]) -> Vec<Vec<char>> {
    tokens.iter().map(|t| t.chars().collect()).collect()
}

/// Build an HTML snippet centred on the first token match, wrapping matches in <mark>.
pub fn snippet_for(text: &str, tokens: &[Vec<char>]) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut first: Option<usize> = None;
    for tok in tokens {
        if let Some(p) = find_token(&chars, tok, 0) {
            if first.map(|f| p < f).unwrap_or(true) {
                first = Some(p);
            }
        }
    }
    let (start, end) = match first {
        Some(p) => (p.saturating_sub(50), (p + 170).min(chars.len())),
        None => (0, chars.len().min(220)),
    };
    let mut out = String::new();
    if start > 0 {
        out.push('…');
    }
    let mut i = start;
    while i < end {
        let mut ml = 0usize;
        for tok in tokens {
            if match_at(&chars, tok, i) && tok.len() > ml {
                ml = tok.len();
            }
        }
        if ml > 0 {
            out.push_str("<mark>");
            for c in &chars[i..i + ml] {
                push_escaped(&mut out, *c);
            }
            out.push_str("</mark>");
            i += ml;
        } else {
            let c = chars[i];
            if c == '\r' {
                i += 1;
                continue;
            }
            push_escaped(&mut out, c);
            i += 1;
        }
    }
    if end < chars.len() {
        out.push('…');
    }
    while out.contains("\n\n\n") {
        out = out.replace("\n\n\n", "\n\n");
    }
    out.trim().to_string()
}

fn like_pattern(tok: &str) -> String {
    let mut s = String::from("%");
    for c in tok.chars() {
        if matches!(c, '%' | '_' | '\\') {
            s.push('\\');
        }
        s.push(c);
    }
    s.push('%');
    s
}

fn parse_tokens(q: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for t in q.split_whitespace() {
        let t = t.trim_matches('"').trim();
        if !t.is_empty() && out.len() < 8 && !out.iter().any(|x| x.eq_ignore_ascii_case(t)) {
            out.push(t.to_string());
        }
    }
    out
}

fn fts_expr(tokens: &[String]) -> Option<String> {
    let parts: Vec<String> = tokens
        .iter()
        .filter(|t| t.chars().count() >= 3)
        .map(|t| format!("\"{}\"", t.replace('"', "\"\"")))
        .collect();
    if parts.is_empty() {
        None
    } else {
        Some(parts.join(" OR "))
    }
}

pub fn search(conn: &Connection, q: &SearchQuery) -> Result<Vec<SearchHit>> {
    let filters = Filters::from_query(q);
    let tokens = parse_tokens(&q.q);
    let limit = q.limit.unwrap_or(30).clamp(1, 200);
    let offset = q.offset.unwrap_or(0);
    let sort_recent = q.sort.as_deref() == Some("recent");

    if tokens.is_empty() {
        return browse(conn, &filters, limit, offset);
    }

    let tc = token_chars(&tokens);
    let mut aggs: HashMap<i64, Agg> = HashMap::new();
    let mut match_kind = "fts";

    let fts_q = fts_expr(&tokens);
    if let Some(expr) = &fts_q {
        // Gather message hits via FTS5 trigram (OR across tokens, rank by bm25).
        let (mut clauses, mut values) = filters.clauses("s");
        let mut sql = String::from(
            "SELECT m.session_id, m.role, m.text, bm25(messages_fts) AS rank, m.ts \
             FROM messages_fts JOIN messages m ON m.id = messages_fts.rowid \
             JOIN sessions s ON s.id = m.session_id \
             WHERE messages_fts MATCH ?",
        );
        for c in clauses.drain(..) {
            sql.push_str(" AND ");
            sql.push_str(&c);
        }
        sql.push_str(" ORDER BY rank LIMIT 5000");
        let mut all_values: Vec<SqlValue> = vec![SqlValue::Text(expr.clone())];
        all_values.append(&mut values);
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(rusqlite::params_from_iter(all_values.iter()), |r| {
            Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?, r.get::<_, f64>(3)?, r.get::<_, i64>(4)?))
        })?;
        for row in rows {
            let (sid, role, text, rank, ts) = row?;
            let lower: Vec<char> = text.chars().collect();
            let mut found: Vec<String> = Vec::new();
            for (tok, tch) in tokens.iter().zip(tc.iter()) {
                if find_token(&lower, tch, 0).is_some() {
                    found.push(tok.clone());
                }
            }
            let agg = aggs.entry(sid).or_default();
            agg.hits += 1;
            for t in &found {
                agg.tokens.insert(t.clone());
            }
            if rank < agg.bm25_best || agg.bm25_best == 0.0 {
                agg.bm25_best = rank;
            }
            let better = found.len() > agg.best_token_count
                || (found.len() == agg.best_token_count && (agg.best_text.is_empty() || rank < agg.best_rank));
            if better {
                agg.best_token_count = found.len();
                agg.best_rank = rank;
                agg.best_text = text;
                agg.best_role = Some(role);
                agg.best_ts = ts;
            }
        }
    } else {
        match_kind = "like";
        let (clauses, values) = filters.clauses("s");
        let mut sql = String::from(
            "SELECT m.session_id, m.role, m.text, m.ts FROM messages m JOIN sessions s ON s.id = m.session_id WHERE 1=1",
        );
        for c in &clauses {
            sql.push_str(" AND ");
            sql.push_str(c);
        }
        sql.push_str(" AND (");
        let mut all_values = values;
        for (i, tok) in tokens.iter().enumerate() {
            if i > 0 {
                sql.push_str(" OR ");
            }
            sql.push_str("m.text LIKE ? ESCAPE '\\'");
            all_values.push(SqlValue::Text(like_pattern(tok)));
        }
        sql.push_str(") ORDER BY s.updated_at DESC LIMIT 4000");
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(rusqlite::params_from_iter(all_values.iter()), |r| {
            Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?, r.get::<_, i64>(3)?))
        })?;
        for row in rows {
            let (sid, role, text, ts) = row?;
            let chars: Vec<char> = text.chars().collect();
            let mut found: Vec<String> = Vec::new();
            for (tok, tch) in tokens.iter().zip(tc.iter()) {
                if find_token(&chars, tch, 0).is_some() {
                    found.push(tok.clone());
                }
            }
            if found.is_empty() {
                continue;
            }
            let agg = aggs.entry(sid).or_default();
            agg.hits += 1;
            for t in &found {
                agg.tokens.insert(t.clone());
            }
            if found.len() > agg.best_token_count || agg.best_text.is_empty() {
                agg.best_token_count = found.len();
                agg.best_text = text;
                agg.best_role = Some(role);
                agg.best_ts = ts;
            }
        }
    }

    // Title matches (sessions whose title contains any token).
    {
        let (mut clauses, values) = filters.clauses("s");
        let mut sql = String::from("SELECT s.id, s.title FROM sessions s WHERE 1=1");
        for c in clauses.drain(..) {
            sql.push_str(" AND ");
            sql.push_str(&c);
        }
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(rusqlite::params_from_iter(values.iter()), |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))?;
        for row in rows {
            let (sid, title) = row?;
            let tchars: Vec<char> = title.chars().collect();
            let mut matched: Vec<String> = Vec::new();
            for (tok, tch) in tokens.iter().zip(tc.iter()) {
                if find_token(&tchars, tch, 0).is_some() {
                    matched.push(tok.clone());
                }
            }
            if matched.is_empty() {
                continue;
            }
            let agg = aggs.entry(sid).or_default();
            for t in matched {
                agg.tokens.insert(t.clone());
                agg.title_tokens.insert(t);
            }
        }
    }

    let mut fields = load_session_fields(conn, &filters, &aggs.keys().copied().collect::<Vec<_>>())?;
    let mut hits: Vec<SearchHit> = Vec::new();
    for (sid, agg) in aggs {
        let Some(f) = fields.remove(&sid) else { continue };
        let mut score = agg.tokens.len() as f64 * 10.0
            + agg.title_tokens.len() as f64 * 3.0
            + (agg.hits.min(50) as f64) * 0.2;
        if fts_q.is_some() && agg.bm25_best < 0.0 {
            score += (-agg.bm25_best).min(5.0);
        }
        let snippet = if !agg.best_text.is_empty() {
            snippet_for(&agg.best_text, &tc)
        } else {
            snippet_for(&f.title, &tc)
        };
        let mut matched_tokens: Vec<String> = agg.tokens.iter().cloned().collect();
        matched_tokens.sort();
        hits.push(SearchHit {
            session_id: sid,
            source: f.source,
            source_id: f.source_id,
            title: f.title,
            project: f.project,
            created_at: f.created_at,
            updated_at: f.updated_at,
            archived: f.archived,
            missing: f.missing,
            message_count: f.message_count,
            snippet,
            role: if agg.best_text.is_empty() { None } else { agg.best_role },
            score,
            hits: agg.hits,
            matched_tokens,
            match_kind: if agg.best_text.is_empty() { "title".to_string() } else { match_kind.to_string() },
        });
    }
    if sort_recent {
        hits.sort_by(|a, b| b.updated_at.cmp(&a.updated_at).then(b.score.partial_cmp(&a.score).unwrap_or(std::cmp::Ordering::Equal)));
    } else {
        hits.sort_by(|a, b| b.score.partial_cmp(&a.score).unwrap_or(std::cmp::Ordering::Equal).then(b.updated_at.cmp(&a.updated_at)));
    }
    Ok(hits.into_iter().skip(offset).take(limit).collect())
}

struct Fields {
    source: String,
    source_id: String,
    title: String,
    project: Option<String>,
    created_at: i64,
    updated_at: i64,
    archived: bool,
    missing: bool,
    message_count: i64,
}

fn load_session_fields(conn: &Connection, filters: &Filters, ids: &[i64]) -> Result<HashMap<i64, Fields>> {
    let mut out = HashMap::new();
    if ids.is_empty() {
        return Ok(out);
    }
    let _ = filters;
    let mut stmt = conn.prepare(
        "SELECT source, source_id, title, project, created_at, updated_at, archived, missing, message_count FROM sessions WHERE id=?1",
    )?;
    for &sid in ids {
        let row = stmt.query_row(params![sid], |r| {
            Ok(Fields {
                source: r.get(0)?,
                source_id: r.get(1)?,
                title: r.get(2)?,
                project: r.get(3)?,
                created_at: r.get(4)?,
                updated_at: r.get(5)?,
                archived: r.get::<_, i64>(6)? != 0,
                missing: r.get::<_, i64>(7)? != 0,
                message_count: r.get(8)?,
            })
        }).optional()?;
        if let Some(f) = row {
            out.insert(sid, f);
        }
    }
    Ok(out)
}

fn browse(conn: &Connection, filters: &Filters, limit: usize, offset: usize) -> Result<Vec<SearchHit>> {
    let (clauses, mut values) = filters.clauses("s");
    let mut sql = String::from(
        "SELECT s.id, s.source, s.source_id, s.title, s.project, s.created_at, s.updated_at, s.archived, s.missing, s.message_count FROM sessions s WHERE 1=1",
    );
    for c in &clauses {
        sql.push_str(" AND ");
        sql.push_str(c);
    }
    sql.push_str(" ORDER BY s.updated_at DESC LIMIT ? OFFSET ?");
    values.push(SqlValue::Integer(limit as i64));
    values.push(SqlValue::Integer(offset as i64));
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map(rusqlite::params_from_iter(values.iter()), |r| {
        Ok(SearchHit {
            session_id: r.get(0)?,
            source: r.get(1)?,
            source_id: r.get(2)?,
            title: r.get(3)?,
            project: r.get(4)?,
            created_at: r.get(5)?,
            updated_at: r.get(6)?,
            archived: r.get::<_, i64>(7)? != 0,
            missing: r.get::<_, i64>(8)? != 0,
            message_count: r.get(9)?,
            snippet: String::new(),
            role: None,
            score: 0.0,
            hits: 0,
            matched_tokens: Vec::new(),
            match_kind: "recent".into(),
        })
    })?;
    let mut out = Vec::new();
    for r in rows {
        out.push(r?);
    }
    Ok(out)
}

#[derive(Serialize, Clone, Debug)]
pub struct MessageDetail {
    pub id: i64,
    pub idx: i64,
    pub role: String,
    pub text: String,
    pub ts: i64,
}

#[derive(Serialize, Clone, Debug)]
pub struct SessionDetail {
    pub id: i64,
    pub source: String,
    pub source_id: String,
    pub title: String,
    pub project: Option<String>,
    pub source_path: String,
    pub created_at: i64,
    pub updated_at: i64,
    pub archived: bool,
    pub missing: bool,
    pub message_count: i64,
    pub messages: Vec<MessageDetail>,
}

pub fn get_session(conn: &Connection, id: i64) -> Result<Option<SessionDetail>> {
    let row = conn
        .query_row(
            "SELECT id, source, source_id, title, project, source_path, created_at, updated_at, archived, missing, message_count FROM sessions WHERE id=?1",
            params![id],
            |r| {
                Ok(SessionDetail {
                    id: r.get(0)?,
                    source: r.get(1)?,
                    source_id: r.get(2)?,
                    title: r.get(3)?,
                    project: r.get(4)?,
                    source_path: r.get(5)?,
                    created_at: r.get(6)?,
                    updated_at: r.get(7)?,
                    archived: r.get::<_, i64>(8)? != 0,
                    missing: r.get::<_, i64>(9)? != 0,
                    message_count: r.get(10)?,
                    messages: Vec::new(),
                })
            },
        )
        .optional()?;
    let Some(mut s) = row else { return Ok(None) };
    let mut stmt = conn.prepare("SELECT id, idx, role, text, ts FROM messages WHERE session_id=?1 ORDER BY idx")?;
    let rows = stmt.query_map(params![id], |r| {
        Ok(MessageDetail { id: r.get(0)?, idx: r.get(1)?, role: r.get(2)?, text: r.get(3)?, ts: r.get(4)? })
    })?;
    for m in rows {
        s.messages.push(m?);
    }
    Ok(Some(s))
}

pub fn get_session_by_source(conn: &Connection, source: &str, source_id: &str) -> Result<Option<SessionDetail>> {
    let row = conn
        .query_row(
            "SELECT id FROM sessions WHERE source=?1 AND source_id=?2",
            params![source, source_id],
            |r| r.get::<_, i64>(0),
        )
        .optional()?;
    match row {
        Some(id) => get_session(conn, id),
        None => Ok(None),
    }
}

#[derive(Serialize, Clone, Debug)]
pub struct PreviewMessage {
    pub role: String,
    pub text: String,
    pub ts: i64,
    pub truncated: bool,
}

#[derive(Serialize, Clone, Debug)]
pub struct SessionPreview {
    pub id: i64,
    pub source: String,
    pub source_id: String,
    pub title: String,
    pub project: Option<String>,
    pub created_at: i64,
    pub updated_at: i64,
    pub message_count: i64,
    pub messages: Vec<PreviewMessage>,
}

/// Lightweight preview for the split-pane list: metadata plus the last `turns` turns
/// (a turn begins at a `user` message) with every body clipped to `max_chars` chars.
pub fn session_preview(conn: &Connection, id: i64, turns: usize, max_chars: usize) -> Result<Option<SessionPreview>> {
    let row = conn
        .query_row(
            "SELECT id, source, source_id, title, project, created_at, updated_at, message_count FROM sessions WHERE id=?1",
            params![id],
            |r| {
                Ok(SessionPreview {
                    id: r.get(0)?,
                    source: r.get(1)?,
                    source_id: r.get(2)?,
                    title: r.get(3)?,
                    project: r.get(4)?,
                    created_at: r.get(5)?,
                    updated_at: r.get(6)?,
                    message_count: r.get(7)?,
                    messages: Vec::new(),
                })
            },
        )
        .optional()?;
    let Some(mut s) = row else { return Ok(None) };
    let turns = turns.max(1);
    let limit = (turns * 40).clamp(40, 400) as i64;
    let mut stmt = conn.prepare("SELECT role, text, ts FROM messages WHERE session_id=?1 ORDER BY idx DESC LIMIT ?2")?;
    let rows = stmt.query_map(params![id, limit], |r| {
        Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, i64>(2)?))
    })?;
    let mut tail: Vec<(String, String, i64)> = Vec::new();
    for m in rows {
        tail.push(m?);
    }
    tail.reverse();
    let mut start = 0usize;
    if !tail.is_empty() {
        let mut users_left = turns;
        for (i, (role, _, _)) in tail.iter().enumerate().rev() {
            if role == "user" {
                users_left -= 1;
                if users_left == 0 {
                    start = i;
                    break;
                }
            }
        }
    }
    let max_msgs = (turns * 3).max(6);
    let start = start.max(tail.len().saturating_sub(max_msgs));
    for (role, text, ts) in tail.into_iter().skip(start) {
        let truncated = text.chars().count() > max_chars;
        let clipped: String = if truncated { text.chars().take(max_chars).collect() } else { text };
        s.messages.push(PreviewMessage { role, text: clipped, ts, truncated });
    }
    Ok(Some(s))
}

// ---------------------------------------------------------------------------
// Smart search: keyword / semantic / hybrid (RRF fusion)
// ---------------------------------------------------------------------------

use crate::config::SemanticConfig;
use crate::semantic;

#[derive(Serialize, Clone, Debug)]
pub struct SearchOutcome {
    pub hits: Vec<SearchHit>,
    pub mode_requested: String,
    pub mode_used: String,
    pub note: Option<String>,
}

fn plain_excerpt(text: &str, max_chars: usize) -> String {
    let mut out = String::new();
    let mut count = 0usize;
    let mut prev_space = false;
    for c in text.chars() {
        let c = if c == '\n' || c == '\r' || c == '\t' { ' ' } else { c };
        if c == ' ' {
            if prev_space {
                continue;
            }
            prev_space = true;
        } else {
            prev_space = false;
        }
        if count >= max_chars {
            out.push('…');
            break;
        }
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            _ => out.push(c),
        }
        count += 1;
    }
    out
}

/// Fill snippet on recent (browse) hits with a one-line excerpt of the first user
/// message (falling back to the first message). HTML-escaped like search snippets.
pub fn fill_recent_excerpts(conn: &Connection, hits: &mut [SearchHit], max_chars: usize) -> Result<()> {
    if hits.is_empty() {
        return Ok(());
    }
    let mut stmt = conn.prepare(
        "SELECT substr(text, 1, 800) FROM messages WHERE session_id=?1 ORDER BY (role='user') DESC, idx LIMIT 1",
    )?;
    for h in hits.iter_mut() {
        if !h.snippet.is_empty() {
            continue;
        }
        let text: Option<String> = stmt
            .query_row(params![h.session_id], |r| r.get::<_, String>(0))
            .optional()?;
        if let Some(t) = text {
            let ex = plain_excerpt(&t, max_chars);
            if !ex.is_empty() {
                h.snippet = ex;
            }
        }
    }
    Ok(())
}

fn semantic_hits(conn: &Connection, q: &SearchQuery, filter: &Filters, cfg: &SemanticConfig, want: usize) -> Result<Vec<SearchHit>> {
    if !cfg.is_ready() {
        anyhow::bail!("语义检索未启用或未配置嵌入模型");
    }
    let qvec = semantic::embed_query(cfg, q.q.trim())?;
    let sem_hits = semantic::rank_sessions(
        conn,
        &qvec,
        filter.archived,
        filter.missing,
        &filter.sources,
        filter.project.as_deref(),
        want.clamp(1, 400),
    )?;
    let ids: Vec<i64> = sem_hits.iter().map(|h| h.session_id).collect();
    let mut fields = load_session_fields(conn, filter, &ids)?;
    let mut out: Vec<SearchHit> = Vec::new();
    for h in &sem_hits {
        let Some(f) = fields.remove(&h.session_id) else { continue };
        out.push(SearchHit {
            session_id: h.session_id,
            source: f.source,
            source_id: f.source_id,
            title: f.title,
            project: f.project,
            created_at: f.created_at,
            updated_at: f.updated_at,
            archived: f.archived,
            missing: f.missing,
            message_count: f.message_count,
            snippet: plain_excerpt(&h.text, 220),
            role: None,
            score: h.score as f64,
            hits: 0,
            matched_tokens: Vec::new(),
            match_kind: "semantic".into(),
        });
    }
    Ok(out)
}

/// Search with a mode: "keyword" | "semantic" | "hybrid".
/// Falls back to keyword search with an explanatory note when semantic is unavailable.
pub fn search_smart(conn: &Connection, q: &SearchQuery, mode: &str, cfg: &SemanticConfig) -> Result<SearchOutcome> {
    let requested = mode.trim().to_ascii_lowercase();
    let requested = if requested.is_empty() { "keyword".to_string() } else { requested };
    let limit = q.limit.unwrap_or(30).clamp(1, 200);
    let offset = q.offset.unwrap_or(0);
    let filter = Filters::from_query(q);
    if requested == "keyword" || q.q.trim().is_empty() {
        let hits = search(conn, q)?;
        return Ok(SearchOutcome { hits, mode_requested: requested, mode_used: "keyword".into(), note: None });
    }
    if requested == "semantic" {
        match semantic_hits(conn, q, &filter, cfg, limit + offset) {
            Ok(hits) => Ok(SearchOutcome {
                hits: hits.into_iter().skip(offset).take(limit).collect(),
                mode_requested: requested,
                mode_used: "semantic".into(),
                note: None,
            }),
            Err(e) => {
                let hits = search(conn, q)?;
                Ok(SearchOutcome {
                    hits,
                    mode_requested: requested,
                    mode_used: "keyword".into(),
                    note: Some(format!("语义检索不可用，已回退关键词检索：{e:#}")),
                })
            }
        }
    } else if requested == "hybrid" {
        let mut kw_query = q.clone();
        kw_query.limit = Some((limit + offset).saturating_mul(2).min(200));
        kw_query.offset = Some(0);
        let kw = search(conn, &kw_query)?;
        let sem = semantic_hits(conn, q, &filter, cfg, (limit + offset).saturating_mul(2).max(40));
        let sem = match sem {
            Ok(s) => s,
            Err(e) => {
                let hits = kw.into_iter().skip(offset).take(limit).collect();
                return Ok(SearchOutcome {
                    hits,
                    mode_requested: requested,
                    mode_used: "keyword".into(),
                    note: Some(format!("语义检索不可用，已回退关键词检索：{e:#}")),
                });
            }
        };
        const K: f64 = 60.0;
        let mut fused: HashMap<i64, (f64, SearchHit)> = HashMap::new();
        for (i, h) in kw.into_iter().enumerate() {
            let add = 1.0 / (K + i as f64 + 1.0);
            fused.insert(h.session_id, (add, h));
        }
        for (i, h) in sem.into_iter().enumerate() {
            let add = 1.0 / (K + i as f64 + 1.0);
            match fused.get_mut(&h.session_id) {
                Some((score, existing)) => {
                    *score += add;
                    if existing.match_kind != "title" || !h.snippet.is_empty() {
                        existing.match_kind = "hybrid".into();
                    }
                    if existing.snippet.is_empty() {
                        existing.snippet = h.snippet.clone();
                    }
                }
                None => {
                    let mut hh = h;
                    hh.match_kind = "semantic".into();
                    fused.insert(hh.session_id, (add, hh));
                }
            }
        }
        let sort_recent = q.sort.as_deref() == Some("recent");
        let mut merged: Vec<(f64, SearchHit)> = fused.into_values().collect();
        if sort_recent {
            merged.sort_by(|a, b| b.1.updated_at.cmp(&a.1.updated_at).then(b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal)));
        } else {
            merged.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal).then(b.1.updated_at.cmp(&a.1.updated_at)));
        }
        let hits: Vec<SearchHit> = merged
            .into_iter()
            .skip(offset)
            .take(limit)
            .map(|(score, mut h)| {
                h.score = score * 100.0;
                h
            })
            .collect();
        Ok(SearchOutcome { hits, mode_requested: requested, mode_used: "hybrid".into(), note: None })
    } else {
        let hits = search(conn, q)?;
        Ok(SearchOutcome {
            hits,
            mode_requested: requested,
            mode_used: "keyword".into(),
            note: Some("未知检索模式，已使用关键词检索".into()),
        })
    }
}
