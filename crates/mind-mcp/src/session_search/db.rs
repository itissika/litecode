use std::collections::HashMap;
use std::path::Path;
use std::time::Duration;

use rusqlite::{Connection, OpenFlags, OptionalExtension, params};
use serde_json::Value;

#[derive(Debug, Clone)]
pub struct ProjectedRow {
    pub session_id: String,
    pub seq: i64,
    pub kind: String,
    pub item_type: String,
    pub body: Option<String>,
    pub body_ref: Option<String>,
}

#[derive(Debug, Clone, Copy)]
pub struct SessionTimestamps {
    pub created_at: i64,
    pub updated_at: i64,
    pub trashed: bool,
}

pub fn is_indexed_kind(kind: &str) -> bool {
    matches!(
        kind,
        "item/user" | "item/assistant" | "item/tool_call" | "item/tool_result"
    )
}

pub fn open_readonly(db_path: &Path) -> Result<Connection, String> {
    let conn = Connection::open_with_flags(
        db_path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(|e| format!("failed to open sessions db '{}': {e}", db_path.display()))?;
    let _ = conn.busy_timeout(Duration::from_secs(5));
    Ok(conn)
}

pub fn resolve_session_ref(conn: &Connection, refer: &str) -> Result<String, String> {
    let refer = refer.trim();
    if refer.is_empty() {
        return Err("empty session ref".into());
    }
    let exact: Option<String> = conn
        .query_row(
            "SELECT id FROM sessions WHERE id = ?1",
            params![refer],
            |row| row.get(0),
        )
        .optional()
        .map_err(|e| format!("resolve session ref: {e}"))?;
    if let Some(id) = exact {
        return Ok(id);
    }

    let prefix = format!("{refer}%");
    let suffix = format!("%{refer}");
    let mut stmt = conn
        .prepare("SELECT id FROM sessions WHERE id LIKE ?1 OR id LIKE ?2")
        .map_err(|e| format!("resolve session ref: {e}"))?;
    let matches: Vec<String> = stmt
        .query_map(params![prefix, suffix], |row| row.get::<_, String>(0))
        .map_err(|e| format!("resolve session ref: {e}"))?
        .filter_map(|r| r.ok())
        .collect();
    match matches.len() {
        1 => Ok(matches.into_iter().next().unwrap()),
        0 => Err(format!("session ref '{refer}' matched no sessions")),
        _ => Err(format!("ambiguous session ref '{refer}'")),
    }
}

/// Fold `surface_op` over `transcript_items` to derive live model-window seqs.
pub fn load_surface_seqs(conn: &Connection, session_id: &str) -> Result<Vec<i64>, String> {
    let mut stmt = conn
        .prepare(
            "SELECT seq, surface_op FROM transcript_items
             WHERE session_id = ?1 AND state != 'in_progress'
             ORDER BY seq ASC",
        )
        .map_err(|e| format!("load surface seqs: {e}"))?;
    let rows = stmt
        .query_map(params![session_id], |row| {
            Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?))
        })
        .map_err(|e| format!("load surface seqs: {e}"))?;

    let mut surface: Vec<i64> = Vec::new();
    for row in rows {
        let (seq, raw_op) = row.map_err(|e| format!("load surface seqs row: {e}"))?;
        let trimmed = raw_op.trim();
        if trimmed.is_empty() || trimmed == "none" || trimmed == "null" {
            continue;
        }
        if trimmed == "append" || trimmed == "\"append\"" {
            surface.push(seq);
            continue;
        }
        if let Ok(val) = serde_json::from_str::<Value>(trimmed) {
            if val.as_str() == Some("append") {
                surface.push(seq);
            } else if val.get("op").and_then(Value::as_str) == Some("replace")
                && let (Some(start), Some(end)) = (
                    val.get("start").and_then(Value::as_i64),
                    val.get("end").and_then(Value::as_i64),
                )
            {
                if let (Some(si), Some(ei)) = (
                    surface.iter().position(|s| *s == start),
                    surface.iter().position(|s| *s == end),
                ) && si <= ei
                {
                    surface.splice(si..=ei, std::iter::once(seq));
                } else {
                    // Fallback: drop everything in [start, end] and insert replacement seq.
                    surface.retain(|s| *s < start || *s > end);
                    surface.push(seq);
                }
            }
        }
    }
    Ok(surface)
}

pub fn load_projected_rows(
    conn: &Connection,
    include_session_id: Option<&str>,
) -> Result<Vec<ProjectedRow>, String> {
    let base = "SELECT session_id, seq, kind, item_type, body, body_ref
                FROM transcript_items
                WHERE kind IN ('item/user', 'item/assistant', 'item/tool_call', 'item/tool_result', 'compacted')
                  AND state != 'in_progress'";
    let sql = if include_session_id.is_some() {
        format!("{base} AND session_id = ?1 ORDER BY session_id ASC, seq ASC")
    } else {
        format!("{base} ORDER BY session_id ASC, seq ASC")
    };
    let mut stmt = conn
        .prepare(&sql)
        .map_err(|e| format!("query transcript_items: {e}"))?;
    let map_row = |row: &rusqlite::Row<'_>| {
        Ok(ProjectedRow {
            session_id: row.get(0)?,
            seq: row.get(1)?,
            kind: row.get(2)?,
            item_type: row.get(3)?,
            body: row.get(4)?,
            body_ref: row.get(5)?,
        })
    };
    let iter = if let Some(sid) = include_session_id {
        stmt.query_map(params![sid], map_row)
    } else {
        stmt.query_map([], map_row)
    }
    .map_err(|e| format!("query transcript_items: {e}"))?;

    let mut out = Vec::new();
    for item in iter {
        out.push(item.map_err(|e| format!("read transcript row: {e}"))?);
    }
    Ok(out)
}

pub fn load_session_meta(
    conn: &Connection,
    session_ids: &[String],
) -> Result<HashMap<String, SessionTimestamps>, String> {
    if session_ids.is_empty() {
        return Ok(HashMap::new());
    }
    let has_trashed = table_has_column(conn, "sessions", "trashed_at");
    let sql = if has_trashed {
        "SELECT created_at, updated_at, trashed_at FROM sessions WHERE id = ?1"
    } else {
        "SELECT created_at, updated_at, NULL FROM sessions WHERE id = ?1"
    };
    let mut stmt = conn
        .prepare(sql)
        .map_err(|e| format!("load session meta: {e}"))?;
    let mut out = HashMap::new();
    for id in session_ids {
        let meta = stmt
            .query_row(params![id], |row| {
                let created_at: i64 = row.get(0)?;
                let updated_at: i64 = row.get(1)?;
                let trashed_at: Option<i64> = row.get(2)?;
                Ok(SessionTimestamps {
                    created_at,
                    updated_at,
                    trashed: trashed_at.is_some(),
                })
            })
            .optional()
            .map_err(|e| format!("load session meta: {e}"))?;
        if let Some(m) = meta {
            out.insert(id.clone(), m);
        }
    }
    Ok(out)
}

fn table_has_column(conn: &Connection, table: &str, col: &str) -> bool {
    let Ok(mut stmt) = conn.prepare(&format!("PRAGMA table_info({table})")) else {
        return false;
    };
    let Ok(rows) = stmt.query_map([], |row| row.get::<_, String>(1)) else {
        return false;
    };
    rows.filter_map(|r| r.ok()).any(|name| name == col)
}
