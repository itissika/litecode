pub mod db;
pub mod embed;
pub mod ranking;
pub mod transcript;

use std::collections::{HashMap, HashSet};
use std::path::Path;

use serde::Serialize;

use db::{SessionTimestamps, open_readonly};
use embed::RemoteEmbedder;
use ranking::{
    ContentRole, LayerId, RankBand, RankedHit, cmp_rank, fuse_hits, rank_lexical, rank_semantic,
};
use transcript::{TranscriptFile, extract_item_text, is_echo_call, render_transcript};

pub const DEFAULT_LIMIT: usize = 20;
pub const MAX_LIMIT: usize = 50;
pub const HANDLE_MIN_LEN: usize = 8;
const SUMMARY_MAX_CHARS: usize = 280;
const SEMANTIC_MAX_CANDIDATES: usize = 512;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SessionTableHit {
    pub session: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub session_id: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub trashed: bool,
    #[serde(default)]
    pub created_time: i64,
    #[serde(default)]
    pub updated_time: i64,
    pub age: String,
    pub line: u32,
    #[serde(default)]
    pub seq: i64,
    pub role: String,
    pub via: String,
    pub summary: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SearchOutcome {
    pub hits: Vec<SessionTableHit>,
    pub total: usize,
    pub truncated: bool,
    pub semantic: bool,
}

pub struct SearchParams<'a> {
    pub db_path: &'a Path,
    pub query: &'a str,
    pub session_ref: Option<&'a str>,
    pub active_session_id: Option<&'a str>,
    pub limit: usize,
    pub offset: usize,
    pub include_semantic: bool,
    pub embed_ipc: Option<&'a str>,
    pub embed_token: Option<&'a str>,
}

pub fn execute_search(params: SearchParams<'_>) -> Result<SearchOutcome, String> {
    if !params.db_path.is_file() {
        return Ok(SearchOutcome {
            hits: Vec::new(),
            total: 0,
            truncated: false,
            semantic: false,
        });
    }

    let conn = open_readonly(params.db_path)?;
    let data_root = params.db_path.parent().unwrap_or_else(|| Path::new("."));

    let include_session = match params.session_ref.map(str::trim).filter(|s| !s.is_empty()) {
        Some(refer) => Some(db::resolve_session_ref(&conn, refer)?),
        None => None,
    };

    let excluded_surface: HashSet<(String, i64)> = match params
        .active_session_id
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(sid) if include_session.as_deref().map(|i| i == sid).unwrap_or(true) => {
            db::load_surface_seqs(&conn, sid)?
                .into_iter()
                .map(|seq| (sid.to_string(), seq))
                .collect()
        }
        _ => HashSet::new(),
    };

    let all_rows = db::load_projected_rows(&conn, include_session.as_deref())?;
    if all_rows.is_empty() {
        return Ok(SearchOutcome {
            hits: Vec::new(),
            total: 0,
            truncated: false,
            semantic: false,
        });
    }

    // Group projected rows by session so transcript line numbers and echo pairs are exact.
    let mut rows_by_session: HashMap<String, Vec<db::ProjectedRow>> = HashMap::new();
    for row in all_rows {
        rows_by_session
            .entry(row.session_id.clone())
            .or_default()
            .push(row);
    }

    let mut transcripts: HashMap<String, TranscriptFile> = HashMap::new();
    let mut docs: Vec<ranking::SearchDoc> = Vec::new();

    for (sid, rows) in &rows_by_session {
        let tf = render_transcript(sid, rows, data_root);
        let mut echo_calls: HashSet<String> = HashSet::new();
        for row in rows {
            if let Some(call_id) = is_echo_call(row, data_root) {
                echo_calls.insert(call_id);
            }
        }
        for row in rows {
            if !db::is_indexed_kind(&row.kind) {
                continue;
            }
            if excluded_surface.contains(&(row.session_id.clone(), row.seq)) {
                continue;
            }
            if tf.is_echo_result(row.seq) {
                continue;
            }
            if let Some(call_id) = transcript::result_call_id(row, data_root)
                && echo_calls.contains(&call_id)
            {
                continue;
            }
            let Some(text) = extract_item_text(row, data_root) else {
                continue;
            };
            let role = ContentRole::from_kind_and_type(&row.kind, &row.item_type);
            docs.push(ranking::SearchDoc {
                session_id: row.session_id.clone(),
                seq: row.seq,
                role,
                text,
            });
        }
        transcripts.insert(sid.clone(), tf);
    }

    let lexical_hits = rank_lexical(params.query, &docs);

    let (mut ranked, semantic_used) = if params.include_semantic {
        match try_semantic(
            params.query,
            &docs,
            params.embed_ipc,
            params.embed_token,
        ) {
            Some(sem_hits) => (fuse_hits(lexical_hits, sem_hits), true),
            None => (lexical_hits, false),
        }
    } else {
        (lexical_hits, false)
    };

    let session_ids: Vec<String> = unique_sessions(&ranked);
    let meta = db::load_session_meta(&conn, &session_ids).unwrap_or_default();

    let caller_sid = params
        .active_session_id
        .map(str::trim)
        .filter(|s| !s.is_empty());
    ranked.sort_by(|a, b| {
        cmp_rank(&a.rank, &b.rank)
            .then_with(|| {
                let pa = usize::from(caller_sid != Some(a.session_id.as_str()));
                let pb = usize::from(caller_sid != Some(b.session_id.as_str()));
                pa.cmp(&pb)
            })
            .then_with(|| {
                let ua = meta.get(&a.session_id).map(|m| m.updated_at).unwrap_or(0);
                let ub = meta.get(&b.session_id).map(|m| m.updated_at).unwrap_or(0);
                ub.cmp(&ua)
            })
            .then_with(|| a.session_id.cmp(&b.session_id))
            .then_with(|| a.seq.cmp(&b.seq))
    });

    // Hydrate into physical transcript line + seq + summary.
    let mut hydrated: Vec<(String, u32, i64, ContentRole, Vec<LayerId>, String)> = Vec::new();
    let mut seen_rows: HashSet<(String, i64)> = HashSet::new();
    for hit in &ranked {
        if !seen_rows.insert((hit.session_id.clone(), hit.seq)) {
            continue;
        }
        let Some(tf) = transcripts.get(&hit.session_id) else {
            continue;
        };
        if tf.is_echo_result(hit.seq) {
            continue;
        }
        let Some(line) = tf.line_for_hit(hit.seq, hit.char_start, hit.char_end) else {
            continue;
        };
        let summary = tf
            .line_text(line)
            .map(collapse_summary)
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| collapse_summary(&hit.summary));
        if summary.is_empty() {
            continue;
        }
        hydrated.push((
            hit.session_id.clone(),
            line,
            hit.seq,
            hit.role,
            hit.layers(),
            summary,
        ));
    }

    let total = hydrated.len();
    let hydrated_sids: Vec<String> = {
        let mut seen = HashSet::new();
        let mut out = Vec::new();
        for (sid, _, _, _, _, _) in &hydrated {
            if seen.insert(sid.clone()) {
                out.push(sid.clone());
            }
        }
        out
    };
    let handles = unique_handles(&hydrated_sids);
    let now_ms = chrono::Utc::now().timestamp_millis();

    let hits: Vec<SessionTableHit> = hydrated
        .into_iter()
        .skip(params.offset)
        .take(params.limit)
        .map(|(sid, line, seq, role, layers, summary)| {
            let session = handles.get(&sid).cloned().unwrap_or_else(|| sid.clone());
            let ts: Option<&SessionTimestamps> = meta.get(&sid);
            let created_time = ts.map(|m| m.created_at).unwrap_or(0);
            let updated_time = ts.map(|m| m.updated_at).unwrap_or(0);
            let age = ts
                .map(|m| format_age(now_ms, m.updated_at))
                .unwrap_or_else(|| "unknown".into());
            let trashed = ts.map(|m| m.trashed).unwrap_or(false);
            SessionTableHit {
                session,
                session_id: sid,
                trashed,
                created_time,
                updated_time,
                age,
                line,
                seq,
                role: role.as_str().to_string(),
                via: layers_label(&layers),
                summary,
            }
        })
        .collect();

    let truncated = total > params.offset.saturating_add(hits.len());
    Ok(SearchOutcome {
        hits,
        total,
        truncated,
        semantic: semantic_used,
    })
}

fn try_semantic(
    query: &str,
    docs: &[ranking::SearchDoc],
    embed_ipc: Option<&str>,
    embed_token: Option<&str>,
) -> Option<Vec<RankedHit>> {
    if docs.is_empty() {
        return None;
    }
    let addr = embed_ipc
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .or_else(|| non_empty_env("LITECODE_EMBED_ADDR"))?;
    let token = embed_token
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .or_else(|| non_empty_env("LITECODE_EMBED_TOKEN"))
        .unwrap_or_default();

    let embedder = RemoteEmbedder::connect(&addr, &token).ok()?;
    let query_vec = embedder.embed_one(query).ok()?;
    let slice = if docs.len() > SEMANTIC_MAX_CANDIDATES {
        &docs[docs.len() - SEMANTIC_MAX_CANDIDATES..]
    } else {
        docs
    };
    let texts: Vec<String> = slice
        .iter()
        .map(|d| d.text.chars().take(1200).collect())
        .collect();
    let doc_vecs = embedder.embed_batch(&texts).ok()?;
    if doc_vecs.len() != slice.len() {
        return None;
    }
    Some(rank_semantic(&query_vec, slice, &doc_vecs))
}

fn non_empty_env(key: &str) -> Option<String> {
    std::env::var(key)
        .ok()
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
}

fn unique_sessions(hits: &[RankedHit]) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for h in hits {
        if seen.insert(h.session_id.clone()) {
            out.push(h.session_id.clone());
        }
    }
    out
}

fn collapse_summary(text: &str) -> String {
    let collapsed: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.chars().count() <= SUMMARY_MAX_CHARS {
        collapsed
    } else {
        let mut s: String = collapsed.chars().take(SUMMARY_MAX_CHARS - 1).collect();
        s.push('…');
        s
    }
}

fn layers_label(layers: &[LayerId]) -> String {
    if layers.is_empty() {
        return "unknown".into();
    }
    let mut out = Vec::new();
    for layer in layers {
        let name = match layer {
            LayerId::Exact => "exact",
            LayerId::Proximity => "prox",
            LayerId::Lexical => "lex",
            LayerId::Semantic => "sem",
            LayerId::Fuzzy => "fuzzy",
        };
        if !out.contains(&name) {
            out.push(name);
        }
    }
    out.join("+")
}

fn format_age(now_ms: i64, then_ms: i64) -> String {
    const MINUTE: i64 = 60;
    const HOUR: i64 = 60 * MINUTE;
    const DAY: i64 = 24 * HOUR;
    const WEEK: i64 = 7 * DAY;
    const MONTH: i64 = 30 * DAY;
    const YEAR: i64 = 365 * DAY;
    let secs = (now_ms - then_ms).max(0) / 1000;
    if secs < MINUTE {
        "just now".into()
    } else if secs < HOUR {
        format!("{}m ago", secs / MINUTE)
    } else if secs < DAY {
        format!("{}h ago", secs / HOUR)
    } else if secs < WEEK {
        format!("{}d ago", secs / DAY)
    } else if secs < MONTH {
        format!("{}w ago", secs / WEEK)
    } else if secs < YEAR {
        format!("{}mo ago", secs / MONTH)
    } else {
        format!("{}y+ ago", secs / YEAR)
    }
}

fn unique_handles(ids: &[String]) -> HashMap<String, String> {
    let longest = ids.iter().map(|id| id.chars().count()).max().unwrap_or(0);
    let mut len = HANDLE_MIN_LEN;
    loop {
        let mut seen: HashSet<String> = HashSet::new();
        let mut unique = true;
        let mut out = HashMap::new();
        for id in ids {
            let handle = tail_chars(id, len);
            if !seen.insert(handle.clone()) {
                unique = false;
            }
            out.insert(id.clone(), handle);
        }
        if unique || len >= longest {
            return out;
        }
        len += 1;
    }
}

fn tail_chars(text: &str, n: usize) -> String {
    let count = text.chars().count();
    if count <= n {
        return text.to_string();
    }
    text.chars().skip(count - n).collect()
}

pub fn rank_band_name(band: RankBand) -> &'static str {
    match band {
        RankBand::Exact => "exact",
        RankBand::Proximity => "proximity",
        RankBand::Fusion => "fusion",
        RankBand::Fuzzy => "fuzzy",
    }
}
