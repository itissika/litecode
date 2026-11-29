//! Typed read queries. All sessions.db SELECTs for SessionData live here
//! or in `session.rs` in this directory.

use rusqlite::Connection;

use crate::session::event::SessionEvent;
use crate::session::model::SessionMeta;
use crate::session::surface::fold_surface;
use crate::session::transcript_file::SearchableRow;
use crate::session::working::WorkingRow;
use crate::types::{LitecodeError, Result};

use super::super::command::{DirtySession, ReadValue, SessionListRow, SessionRead};
use super::session;

pub fn execute(
    conn: &Connection,
    query: SessionRead,
    data_root: &std::path::Path,
) -> Result<ReadValue> {
    match query {
        SessionRead::Meta { session_id } => Ok(ReadValue::Meta(load_meta(conn, &session_id)?)),
        SessionRead::Memory { session_id } => Ok(ReadValue::Memory(
            session::Session::load_memory_on(conn, &session_id)?,
        )),
        SessionRead::PendingPermissions { session_id } => Ok(ReadValue::PendingPermissions(
            super::pending::list_pending(conn, &session_id)?,
        )),
        SessionRead::Transcript { session_id } => Ok(ReadValue::Transcript(load_transcript(
            conn,
            &session_id,
            data_root,
        )?)),
        SessionRead::WorkingSet { session_id } => Ok(ReadValue::WorkingSet(load_working_set(
            conn,
            &session_id,
            data_root,
        )?)),
        SessionRead::WorkingSetState { session_id } => Ok(ReadValue::WorkingSetState(
            load_working_set_state(conn, &session_id, data_root)?,
        )),
        SessionRead::Events { session_id } => Ok(ReadValue::Events(load_events(
            conn,
            &session_id,
            data_root,
        )?)),
        SessionRead::EventsRange {
            session_id,
            from,
            to,
        } => Ok(ReadValue::Events(load_events_range(
            conn,
            &session_id,
            from,
            to,
            data_root,
        )?)),
        SessionRead::SeqCursor { session_id } => {
            let (last_seq, next_seq) = session::load_wire_seq_cursor_on(conn, &session_id)?;
            Ok(ReadValue::SeqCursor { last_seq, next_seq })
        }
        SessionRead::TruncateEpoch { session_id } => Ok(ReadValue::TruncateEpoch(
            session::Session::load_truncate_epoch_on(conn, &session_id)?,
        )),
        SessionRead::ContextMeter { session_id } => Ok(ReadValue::Meter(
            session::load_context_meter_on(conn, &session_id)?,
        )),
        SessionRead::ListSessions => Ok(ReadValue::List(list_sessions(conn)?)),
        SessionRead::ListFolders => Ok(ReadValue::Folders(super::folders::list_folders(conn)?)),
        SessionRead::ListSessionIds => Ok(ReadValue::Ids(list_session_ids(conn)?)),
        SessionRead::TrashedSessionIds => Ok(ReadValue::Ids(list_trashed_session_ids(conn)?)),
        SessionRead::TrashedRootIds => Ok(ReadValue::Ids(list_trashed_root_ids(conn)?)),
        SessionRead::ListSessionsForGc => Ok(ReadValue::GcList(list_sessions_for_gc(conn)?)),
        SessionRead::ListSessionActivity { since_ms } => Ok(ReadValue::SessionActivity(
            list_session_activity(conn, since_ms)?,
        )),
        SessionRead::ListChildIds { parent_session_id } => {
            Ok(ReadValue::Ids(list_child_ids(conn, &parent_session_id)?))
        }
        SessionRead::DescendantIds { session_id } => Ok(ReadValue::Ids(
            session::load_descendant_ids_on(conn, &session_id)?,
        )),
        SessionRead::ListOrphanChildSessions => Ok(ReadValue::Ids(list_orphan_child_ids(conn)?)),
        SessionRead::ChildForCall {
            parent_session_id,
            parent_call_id,
        } => Ok(ReadValue::OptionalId(child_for_call(
            conn,
            &parent_session_id,
            &parent_call_id,
        )?)),
        SessionRead::ChildBindings { parent_session_id } => Ok(ReadValue::ChildBindings(
            child_bindings(conn, &parent_session_id)?,
        )),
        SessionRead::DeletedChildBindings { parent_session_id } => Ok(ReadValue::ChildBindings(
            deleted_child_bindings(conn, &parent_session_id)?,
        )),
        SessionRead::SubagentDepth { session_id } => {
            Ok(ReadValue::Depth(subagent_depth(conn, &session_id)?))
        }
        SessionRead::ResolveRef { refer } => Ok(ReadValue::OptionalId(resolve_ref(conn, &refer)?)),
        SessionRead::SurfaceSeqs { session_id } => {
            Ok(ReadValue::Seqs(surface_seqs(conn, &session_id, data_root)?))
        }
        SessionRead::UserDetailCount { session_id } => {
            Ok(ReadValue::Count(user_detail_count(conn, &session_id)?))
        }
        SessionRead::HasConversationRows { session_id } => {
            Ok(ReadValue::Count(has_conversation_rows(conn, &session_id)?))
        }
        SessionRead::UserAnchorStem { session_id, seq } => {
            Ok(ReadValue::Count(user_anchor_stem(conn, &session_id, seq)?))
        }
        SessionRead::UserAnchors {
            session_id,
            anchor_seq,
            before,
            after,
        } => Ok(ReadValue::UserAnchors(session::user_anchor_window_on(
            conn,
            &session_id,
            anchor_seq,
            before,
            after,
        )?)),
        SessionRead::CheckpointSeq { session_id } => {
            let v: i64 = conn.query_row(
                "SELECT checkpoint_seq FROM sessions WHERE id = ?1",
                rusqlite::params![session_id],
                |row| row.get(0),
            )?;
            Ok(ReadValue::Count(v))
        }
        SessionRead::Revision { session_id } => {
            Ok(ReadValue::Revision(load_revision(conn, &session_id)?))
        }
        SessionRead::SearchableRows { session_id } => Ok(ReadValue::Searchable(searchable_rows(
            conn,
            session_id.as_deref(),
        )?)),
        SessionRead::SearchableKeys { session_id } => Ok(ReadValue::SearchableKeys(
            searchable_keys(conn, session_id.as_deref())?,
        )),
        SessionRead::SearchableRowsFor { keys } => {
            Ok(ReadValue::Searchable(searchable_rows_for(conn, &keys)?))
        }
        SessionRead::DirtySessionsSince { last_change_id } => Ok(ReadValue::DirtySessions(
            dirty_sessions_since(conn, last_change_id)?,
        )),
        SessionRead::SpineReminderView { session_id } => {
            let events = load_events(conn, &session_id, data_root)?;
            Ok(ReadValue::SpineReminders(
                crate::session::surface::spine_reminder_view(&events)?,
            ))
        }
        SessionRead::RequestOrigins {
            session_id,
            from_seq,
            through_seq,
        } => Ok(ReadValue::RequestOrigins(request_origins(
            conn,
            &session_id,
            from_seq,
            through_seq,
        )?)),
        SessionRead::LatestProviderBill { session_id } => Ok(ReadValue::ProviderBill(
            latest_provider_bill(conn, &session_id)?,
        )),
        SessionRead::LatestTurnEnd { session_id } => Ok(ReadValue::LatestTurnEnd(
            session::load_latest_turn_end_on(conn, &session_id, data_root)?,
        )),
        SessionRead::LatestRequestEnvelope { session_id } => Ok(ReadValue::RequestEnvelope(
            latest_request_envelope(conn, &session_id)?,
        )),
        SessionRead::HasProviderBills { session_id } => {
            Ok(ReadValue::Count(has_provider_bills(conn, &session_id)?))
        }
        SessionRead::ProviderUsageSeries { session_id, limit } => Ok(
            ReadValue::ProviderUsageSeries(provider_usage_series(conn, &session_id, limit)?),
        ),
        SessionRead::WorkspaceUsage => Ok(ReadValue::WorkspaceUsage(workspace_usage(conn)?)),
        SessionRead::LatestChangeId => Ok(ReadValue::Count(latest_change_id(conn)?)),
    }
}

pub fn load_revision(conn: &Connection, session_id: &str) -> Result<u64> {
    let v: i64 = conn
        .query_row(
            "SELECT revision FROM sessions WHERE id = ?1",
            rusqlite::params![session_id],
            |row| row.get(0),
        )
        .map_err(|_| LitecodeError::SessionNotFound(session_id.to_string()))?;
    Ok(v.max(0) as u64)
}

fn load_meta(conn: &Connection, session_id: &str) -> Result<SessionMeta> {
    session::load_meta_on(conn, session_id)
}

fn load_events(
    conn: &Connection,
    session_id: &str,
    data_root: &std::path::Path,
) -> Result<Vec<SessionEvent>> {
    session::load_events_on(conn, session_id, data_root)
}

fn load_events_range(
    conn: &Connection,
    session_id: &str,
    from: i64,
    to: i64,
    data_root: &std::path::Path,
) -> Result<Vec<SessionEvent>> {
    session::load_events_range_on(conn, session_id, from, to, data_root)
}

/// The newest `request/header` that actually carries a bill.
///
/// Occupancy prices the prompt of the request that produced the current
/// context, so the newest bill is the whole answer. `provider_usage IS NOT
/// NULL` matters: the newest header may be an aborted request that never got
/// one, and the bill before it is still the last measured prompt.
fn latest_provider_bill(
    conn: &Connection,
    session_id: &str,
) -> Result<Option<(i64, session::ProviderUsage)>> {
    let row = match conn.query_row(
        "SELECT seq, provider_usage FROM transcript_items
         WHERE session_id = ?1
           AND event_type = 'request/header'
           AND provider_usage IS NOT NULL
         ORDER BY seq DESC LIMIT 1",
        rusqlite::params![session_id],
        |row| Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?)),
    ) {
        Ok(row) => row,
        Err(rusqlite::Error::QueryReturnedNoRows) => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    let (seq, raw) = row;
    // A malformed bill is not a bill: report "none" so the caller falls back to
    // the meter instead of pricing the prompt with junk.
    Ok(serde_json::from_str::<session::ProviderUsage>(&raw)
        .ok()
        .map(|usage| (seq, usage)))
}

/// The newest `request/header` body that carries a `context_envelope`.
///
/// A cold snapshot anchors its local estimate to the last request the server
/// actually assembled. `json_valid` keeps a malformed body from failing the
/// read; it is simply skipped, exactly like the old in-memory scan did.
fn latest_request_envelope(
    conn: &Connection,
    session_id: &str,
) -> Result<Option<serde_json::Value>> {
    let row = match conn.query_row(
        "SELECT body FROM transcript_items
         WHERE session_id = ?1
           AND event_type = 'request/header'
           AND json_valid(body)
           AND json_extract(body, '$.context_envelope') IS NOT NULL
         ORDER BY seq DESC LIMIT 1",
        rusqlite::params![session_id],
        |row| Ok(row.get::<_, Option<String>>(0)?),
    ) {
        Ok(row) => row,
        Err(rusqlite::Error::QueryReturnedNoRows) => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    Ok(row
        .as_deref()
        .and_then(|text| serde_json::from_str::<serde_json::Value>(text).ok()))
}

/// Whether any bill exists, without reading or parsing one.
///
/// `LIMIT 1` stops at the first billed row. Presence is its own fact: a stored
/// bill whose usage is all zeros must still count as a bill.
fn has_provider_bills(conn: &Connection, session_id: &str) -> Result<i64> {
    conn.query_row(
        "SELECT EXISTS(
             SELECT 1 FROM transcript_items
             WHERE session_id = ?1
               AND event_type IN ('request/header', 'compacted')
               AND provider_usage IS NOT NULL
             LIMIT 1
         )",
        rusqlite::params![session_id],
        |row| row.get(0),
    )
    .map_err(Into::into)
}

/// The session's stored totals (cum_*), read as a provider-usage record.
///
/// One row, no history: the meter is the only place a session total lives.
fn session_meter_totals(conn: &Connection, session_id: &str) -> Result<session::ProviderUsage> {
    let row: Option<(i64, i64, i64, i64)> = conn
        .query_row(
            "SELECT cum_prompt_tokens, cum_completion_tokens,
                    cum_cache_hit_tokens, cum_cache_miss_tokens
             FROM session_context_meter WHERE session_id = ?1",
            rusqlite::params![session_id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )
        .optional()?;
    Ok(match row {
        Some((prompt, completion, hit, miss)) => session::ProviderUsage {
            prompt_tokens: prompt.max(0) as u64,
            completion_tokens: completion.max(0) as u64,
            cache_hit_tokens: hit.max(0) as u64,
            cache_miss_tokens: miss.max(0) as u64,
        },
        None => session::ProviderUsage::default(),
    })
}
/// One session's provider bills in transcript order, for the usage chart.
///
/// `limit` bounds only the returned sample window; `totals` always covers every
/// bill — turn requests and summarizer requests alike — so a truncated window
/// can never be read as the whole session, and no paid call is invisible.
pub(super) fn provider_usage_series(
    conn: &Connection,
    session_id: &str,
    limit: i64,
) -> Result<session::ProviderUsageSeries> {
    let limit = limit.clamp(1, 400) as usize;
    // Bills live on two row kinds: the `request/header` of a turn request, and
    // the `compacted` checkpoint a summarizer request produced. Both are real
    // provider spend, so both belong in the series and in the totals.
    //
    // Two reads with one job each. Totals still fold every bill (W8 moves them to
    // the meter); the sample walks back only `limit` rows, so a long session no
    // longer materialises its whole bill list to draw the last few points.
    // One pass covers both totals and the compaction marks the chart draws:
    // they read the same rows, so a second scan would buy nothing.
    let mut total_stmt = conn.prepare(
        "SELECT seq, created_at, event_type, provider_usage FROM transcript_items
         WHERE session_id = ?1
           AND (event_type = 'compacted'
                OR (event_type = 'request/header' AND provider_usage IS NOT NULL))",
    )?;
    let total_rows = total_stmt.query_map(rusqlite::params![session_id], |row| {
        Ok((
            row.get::<_, i64>(0)?,
            row.get::<_, i64>(1)?,
            row.get::<_, String>(2)?,
            row.get::<_, Option<String>>(3)?,
        ))
    })?;
    let mut requests = 0u64;
    let mut compactions = Vec::new();
    for row in total_rows {
        let (seq, at_ms, event_type, usage) = row?;
        if event_type == "compacted" {
            compactions.push(session::ProviderUsageMark { seq, at_ms });
        }
        if usage.is_some() {
            requests += 1;
        }
    }
    // Totals are the session meter's cum_* values: every bill adds itself there
    // in the transaction that stores it, so the chart never sums history itself.
    let totals = session_meter_totals(conn, session_id)?;
    let truncated = requests > limit as u64;

    let mut sample_stmt = conn.prepare(
        "SELECT seq, turn_id, created_at, body, event_type, provider_usage
         FROM transcript_items
         WHERE session_id = ?1
           AND event_type IN ('request/header', 'compacted')
           AND provider_usage IS NOT NULL
         ORDER BY seq DESC LIMIT ?2",
    )?;
    let sample_rows =
        sample_stmt.query_map(rusqlite::params![session_id, limit as i64], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, Option<String>>(1)?,
                row.get::<_, i64>(2)?,
                row.get::<_, Option<String>>(3)?,
                row.get::<_, String>(4)?,
                row.get::<_, String>(5)?,
            ))
        })?;
    let mut samples = Vec::new();
    for row in sample_rows {
        let (seq, turn_id, at_ms, body, event_type, raw) = row?;
        let Ok(usage) = serde_json::from_str::<session::ProviderUsage>(&raw) else {
            continue;
        };
        let kind = if event_type == "compacted" {
            session::ProviderUsageKind::Compaction
        } else {
            session::ProviderUsageKind::Request
        };
        samples.push(session::ProviderUsageSample {
            seq,
            turn_id: turn_id.unwrap_or_default(),
            at_ms,
            prompt: usage.prompt_tokens,
            completion: usage.completion_tokens,
            hit: usage.cache_hit_tokens,
            miss: usage.cache_miss_tokens,
            kind,
            // A checkpoint body is a summary, not a request header: no model.
            model: match kind {
                session::ProviderUsageKind::Request => body.as_deref().and_then(request_model),
                session::ProviderUsageKind::Compaction => None,
            },
        });
    }
    // Read newest-first so the LIMIT keeps the tail; the chart draws oldest-first.
    samples.reverse();

    Ok(session::ProviderUsageSeries {
        samples,
        compactions,
        truncated,
        totals,
        requests,
    })
}

#[derive(Default)]
struct ProviderUsageBuckets {
    days: Vec<session::WorkspaceUsageDay>,
    hours: Vec<session::WorkspaceUsageHour>,
}

/// Whole-workspace spend, from authoritative bills only.
///
/// Days are server-local calendar days so a bucket matches what a person calls
/// "today". The `json_valid` filter is part of the truth claim: a bill that
/// cannot be parsed is not a number we can add, and treating it as zero would
/// assert the request cost nothing.
///
/// Totals are folded from the same filtered rows as the buckets, so the header
/// numbers can never disagree with the chart under them.
pub(super) fn workspace_usage(conn: &Connection) -> Result<session::WorkspaceUsage> {
    const BILL: &str = "provider_usage IS NOT NULL AND json_valid(provider_usage)";
    // Provider identity rides on the row body. Invalid or absent bodies degrade
    // to the explicit unknown bucket; they must never fail the whole read.
    const PROVIDER: &str = concat!(
        "CASE WHEN json_valid(body) THEN ",
        "CASE WHEN json_type(body, '$.provider_id') = 'text' ",
        "THEN NULLIF(json_extract(body, '$.provider_id'), '') END END"
    );

    let mut stmt = conn.prepare(&format!(
        "SELECT strftime('%Y-%m-%d', created_at / 1000, 'unixepoch', 'localtime') AS day,
                {PROVIDER} AS provider_id,
                count(*),
                COALESCE(SUM(json_extract(provider_usage, '$.prompt_tokens')), 0),
                COALESCE(SUM(json_extract(provider_usage, '$.completion_tokens')), 0),
                COALESCE(SUM(json_extract(provider_usage, '$.cache_hit_tokens')), 0),
                COALESCE(SUM(json_extract(provider_usage, '$.cache_miss_tokens')), 0)
         FROM transcript_items
         WHERE {BILL}
         GROUP BY day, provider_id
         ORDER BY day ASC, provider_id ASC",
        BILL = BILL,
        PROVIDER = PROVIDER
    ))?;
    let rows = stmt
        .query_map([], |row| {
            Ok((
                row.get::<_, Option<String>>(0)?,
                row.get::<_, Option<String>>(1)?,
                row.get::<_, i64>(2)?,
                row.get::<_, i64>(3)?,
                row.get::<_, i64>(4)?,
                row.get::<_, i64>(5)?,
                row.get::<_, i64>(6)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;

    let mut totals = session::ProviderUsage::default();
    let mut requests = 0u64;
    let mut day_buckets: std::collections::BTreeMap<String, session::WorkspaceUsageDay> =
        std::collections::BTreeMap::new();
    let mut providers: std::collections::BTreeMap<Option<String>, ProviderUsageBuckets> =
        std::collections::BTreeMap::new();
    for (day, provider_id, count, prompt, completion, hit, miss) in rows {
        let count = count.max(0) as u64;
        let prompt = prompt.max(0) as u64;
        let completion = completion.max(0) as u64;
        let hit = hit.max(0) as u64;
        let miss = miss.max(0) as u64;
        requests = requests.saturating_add(count);
        totals.prompt_tokens = totals.prompt_tokens.saturating_add(prompt);
        totals.completion_tokens = totals.completion_tokens.saturating_add(completion);
        totals.cache_hit_tokens = totals.cache_hit_tokens.saturating_add(hit);
        totals.cache_miss_tokens = totals.cache_miss_tokens.saturating_add(miss);

        let day = day.unwrap_or_default();
        let overall =
            day_buckets
                .entry(day.clone())
                .or_insert_with(|| session::WorkspaceUsageDay {
                    day: day.clone(),
                    requests: 0,
                    prompt: 0,
                    completion: 0,
                    hit: 0,
                    miss: 0,
                });
        overall.requests = overall.requests.saturating_add(count);
        overall.prompt = overall.prompt.saturating_add(prompt);
        overall.completion = overall.completion.saturating_add(completion);
        overall.hit = overall.hit.saturating_add(hit);
        overall.miss = overall.miss.saturating_add(miss);

        providers
            .entry(provider_id)
            .or_default()
            .days
            .push(session::WorkspaceUsageDay {
                day,
                requests: count,
                prompt,
                completion,
                hit,
                miss,
            });
    }

    // Today by hour: the `日` view is a within-day question, and a single day
    // column cannot answer it. Same filter, same arithmetic as the days above.
    let now = chrono::Local::now();
    let today = now.format("%Y-%m-%d").to_string();
    let today_start_ms = now
        .date_naive()
        .and_hms_opt(0, 0, 0)
        .and_then(|naive| {
            use chrono::TimeZone;
            chrono::Local.from_local_datetime(&naive).earliest()
        })
        .map(|at| at.timestamp_millis())
        .unwrap_or(0);
    let mut hour_stmt = conn.prepare(&format!(
        "SELECT CAST(strftime('%H', created_at / 1000, 'unixepoch', 'localtime') AS INTEGER) AS hour,
                {PROVIDER} AS provider_id,
                count(*),
                COALESCE(SUM(json_extract(provider_usage, '$.prompt_tokens')), 0),
                COALESCE(SUM(json_extract(provider_usage, '$.completion_tokens')), 0),
                COALESCE(SUM(json_extract(provider_usage, '$.cache_hit_tokens')), 0),
                COALESCE(SUM(json_extract(provider_usage, '$.cache_miss_tokens')), 0)
         FROM transcript_items
         WHERE {BILL} AND created_at >= ?1
         GROUP BY hour, provider_id
         ORDER BY hour ASC, provider_id ASC",
        BILL = BILL,
        PROVIDER = PROVIDER
    ))?;
    let rows = hour_stmt
        .query_map(rusqlite::params![today_start_ms], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, Option<String>>(1)?,
                row.get::<_, i64>(2)?,
                row.get::<_, i64>(3)?,
                row.get::<_, i64>(4)?,
                row.get::<_, i64>(5)?,
                row.get::<_, i64>(6)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;

    let mut hour_buckets: std::collections::BTreeMap<u32, session::WorkspaceUsageHour> =
        std::collections::BTreeMap::new();
    for (hour, provider_id, count, prompt, completion, hit, miss) in rows {
        let hour = hour.clamp(0, 23) as u32;
        let count = count.max(0) as u64;
        let prompt = prompt.max(0) as u64;
        let completion = completion.max(0) as u64;
        let hit = hit.max(0) as u64;
        let miss = miss.max(0) as u64;

        let overall = hour_buckets
            .entry(hour)
            .or_insert_with(|| session::WorkspaceUsageHour {
                hour,
                requests: 0,
                prompt: 0,
                completion: 0,
                hit: 0,
                miss: 0,
            });
        overall.requests = overall.requests.saturating_add(count);
        overall.prompt = overall.prompt.saturating_add(prompt);
        overall.completion = overall.completion.saturating_add(completion);
        overall.hit = overall.hit.saturating_add(hit);
        overall.miss = overall.miss.saturating_add(miss);

        providers
            .entry(provider_id)
            .or_default()
            .hours
            .push(session::WorkspaceUsageHour {
                hour,
                requests: count,
                prompt,
                completion,
                hit,
                miss,
            });
    }

    // One integer for the header. The overview does not rank sessions, and a
    // per-session breakdown is a different question from workspace spend.
    let session_count = conn
        .query_row(
            &format!("SELECT COUNT(DISTINCT session_id) FROM transcript_items WHERE {BILL}"),
            [],
            |row| row.get::<_, i64>(0),
        )?
        .max(0) as u64;

    // Rank by what the provider billed over all history; the unknown bucket
    // always sits last so it cannot outrank a named provider. Stable ids break
    // ties, keeping the panel order deterministic across reads.
    let mut providers: Vec<(u64, session::WorkspaceUsageProvider)> = providers
        .into_iter()
        .map(|(provider_id, buckets)| {
            let billed = buckets.days.iter().fold(0u64, |sum, day| {
                sum.saturating_add(day.prompt.saturating_add(day.completion))
            });
            (
                billed,
                session::WorkspaceUsageProvider {
                    provider_id,
                    days: buckets.days,
                    hours: buckets.hours,
                },
            )
        })
        .collect();
    providers.sort_by(|(a_billed, a), (b_billed, b)| {
        a.provider_id
            .is_none()
            .cmp(&b.provider_id.is_none())
            .then_with(|| b_billed.cmp(a_billed))
            .then_with(|| a.provider_id.cmp(&b.provider_id))
    });
    let providers = providers
        .into_iter()
        .map(|(_, provider)| provider)
        .collect();

    Ok(session::WorkspaceUsage {
        days: day_buckets.into_values().collect(),
        hours: hour_buckets.into_values().collect(),
        today,
        totals,
        requests,
        providers,
        session_count,
    })
}

/// Model id recorded on a request header body, when present.
fn request_model(body: &str) -> Option<String> {
    serde_json::from_str::<serde_json::Value>(body)
        .ok()?
        .get("model")
        .and_then(|value| value.as_str())
        .map(|model| model.to_string())
}

/// Request origins that can attribute one working-set window.
///
/// An item's producer is the newest `request/header` at or before its seq. For
/// every item in `[from_seq, through_seq]` that header is either inside the
/// window or is the newest header before it, so these two reads are the whole
/// answer. The previous version read every header of the session on every step;
/// the cost now follows the window, not the history.
fn request_origins(
    conn: &Connection,
    session_id: &str,
    from_seq: i64,
    through_seq: i64,
) -> Result<Vec<(i64, serde_json::Value)>> {
    let parse = |body: Option<String>| {
        body.as_deref()
            .and_then(|text| serde_json::from_str::<serde_json::Value>(text).ok())
            .unwrap_or(serde_json::Value::Null)
    };
    let mut origins = Vec::new();
    // The one predecessor. `ORDER BY seq DESC LIMIT 1` stops at the previous
    // request, so it walks one step's rows, not the session.
    let predecessor = match conn.query_row(
        "SELECT seq, body FROM transcript_items
         WHERE session_id = ?1 AND event_type = 'request/header' AND seq < ?2
         ORDER BY seq DESC LIMIT 1",
        rusqlite::params![session_id, from_seq],
        |row| Ok((row.get::<_, i64>(0)?, row.get::<_, Option<String>>(1)?)),
    ) {
        Ok(row) => Some(row),
        Err(rusqlite::Error::QueryReturnedNoRows) => None,
        Err(error) => return Err(error.into()),
    };
    if let Some((seq, body)) = predecessor {
        origins.push((seq, parse(body)));
    }
    let mut stmt = conn.prepare(
        "SELECT seq, body FROM transcript_items
         WHERE session_id = ?1 AND event_type = 'request/header'
           AND seq >= ?2 AND seq <= ?3
         ORDER BY seq ASC",
    )?;
    let rows = stmt.query_map(
        rusqlite::params![session_id, from_seq, through_seq],
        |row| Ok((row.get::<_, i64>(0)?, row.get::<_, Option<String>>(1)?)),
    )?;
    for row in rows {
        let (seq, body) = row?;
        origins.push((seq, parse(body)));
    }
    Ok(origins)
}

fn load_transcript(
    conn: &Connection,
    session_id: &str,
    data_root: &std::path::Path,
) -> Result<crate::types::Transcript> {
    Ok(crate::session::working::project_items(&load_working_set(
        conn, session_id, data_root,
    )?))
}

/// Cold load of the model-visible working set.
///
/// Starts at the newest checkpoint when the session has one, so the read costs
/// the kept window instead of the whole history. The anchored fold is only used
/// when it *proves* it rebuilt the same surface; any doubt falls back to the full
/// log below. The fallback is a correctness net, never a correctness shortcut:
/// what it prevents is exactly a silently different working set.
fn load_working_set(
    conn: &Connection,
    session_id: &str,
    data_root: &std::path::Path,
) -> Result<Vec<WorkingRow>> {
    Ok(load_working_view(conn, session_id, data_root)?.rows()?)
}

/// Rows plus the set of log seqs still in flight. Compaction uses this to keep
/// its summarised/rewritten prefix strictly below the first unsealed row.
fn load_working_set_state(
    conn: &Connection,
    session_id: &str,
    data_root: &std::path::Path,
) -> Result<crate::session::data::command::WorkingSetState> {
    let view = load_working_view(conn, session_id, data_root)?;
    Ok(crate::session::data::command::WorkingSetState {
        rows: view.rows()?,
        in_progress: view.in_progress_seqs().clone(),
    })
}

/// One folded view, anchored when possible. The anchor only removes rows the
/// checkpoint already replaced; the result is row-for-row identical to a full
/// fold, and a refused anchor falls back to the full log.
fn load_working_view(
    conn: &Connection,
    session_id: &str,
    data_root: &std::path::Path,
) -> Result<crate::session::view::WorkingView> {
    if let Some(view) = load_working_set_anchored_view(conn, session_id, data_root)? {
        return Ok(view);
    }
    let events = load_events(conn, session_id, data_root)?;
    let mut view = crate::session::view::WorkingView::from_events(&events)?;
    view.set_epoch(session::Session::load_truncate_epoch_on(conn, session_id)?);
    Ok(view)
}

/// [`load_working_set`] starting at the checkpoint instead of seq 0.
///
/// `None` means "no checkpoint, or the anchored fold refused" — the caller then
/// takes the full log. A refusal is logged: it is a store shape this code does not
/// understand, not a normal path.
fn load_working_set_anchored_view(
    conn: &Connection,
    session_id: &str,
    data_root: &std::path::Path,
) -> Result<Option<crate::session::view::WorkingView>> {
    let Some(anchor) = session::load_compact_anchor_on(conn, session_id)? else {
        return Ok(None);
    };
    let anchored = (|| -> Result<crate::session::view::WorkingView> {
        let start = i64::try_from(anchor.start).map_err(|_| {
            LitecodeError::InvalidSessionEvent(format!(
                "fold anchor {} exceeds the seq range",
                anchor.start
            ))
        })?;
        let events = load_events_range(conn, session_id, start, i64::MAX, data_root)?;
        let mut view =
            crate::session::view::WorkingView::from_events_anchored(&events, Some(anchor))?;
        view.set_epoch(session::Session::load_truncate_epoch_on(conn, session_id)?);
        let rows = view.rows()?;
        // The fold must begin at the checkpoint the pointer names. Anything else
        // means this read saw a different log than the one that wrote the pointer.
        if rows.first().and_then(|row| row.log_seq) != Some(anchor.checkpoint) {
            return Err(LitecodeError::InvalidSessionEvent(format!(
                "anchored fold at {} did not begin with checkpoint {}",
                anchor.start, anchor.checkpoint
            )));
        }
        Ok(view)
    })();
    match anchored {
        Ok(view) => Ok(Some(view)),
        Err(error) => {
            tracing::warn!(
                session_id,
                checkpoint = anchor.checkpoint,
                anchor = anchor.start,
                %error,
                "anchored working-set fold refused; reading the full log instead"
            );
            Ok(None)
        }
    }
}

#[cfg(test)]
mod anchored_load_tests {
    use std::sync::Arc;

    use tempfile::TempDir;

    use super::{load_working_set, load_working_set_anchored_view};
    use crate::session::data::sqlite::conn::open_readonly;
    use crate::session::{SessionData, WorkspaceWriteLease};
    use crate::types::user_text;

    struct Fixture {
        dir: TempDir,
        _lease: WorkspaceWriteLease,
        data: Arc<SessionData>,
        sid: String,
    }

    fn fixture(texts: &[&str]) -> Fixture {
        let dir = TempDir::new().expect("tempdir");
        let lease = WorkspaceWriteLease::acquire(dir.path()).expect("lease");
        let data = SessionData::open(&lease, &dir.path().join("sessions.db")).expect("open");
        let sid = data.create_session("/p", "default", None).expect("create");
        let items: Vec<_> = texts.iter().map(|t| user_text(*t)).collect();
        data.insert_items(&sid, &items).expect("items");
        Fixture {
            dir,
            _lease: lease,
            data,
            sid,
        }
    }

    impl Fixture {
        fn compact(&self, summary: &str, kept_from: Option<i64>) {
            self.data
                .compact_from(&self.sid, summary, kept_from, 10)
                .expect("compact");
        }

        fn append(&self, text: &str) {
            self.data
                .insert_items(&self.sid, &[user_text(text)])
                .expect("append");
        }
    }

    fn read(fx: &Fixture) -> Vec<crate::session::WorkingRow> {
        let conn = open_readonly(&fx.dir.path().join("sessions.db")).expect("ro");
        load_working_set(&conn, &fx.sid, fx.dir.path()).expect("working set")
    }

    /// The whole point of the change: a compacted session loads from the
    /// checkpoint, and that shortcut must produce the full fold's rows exactly.
    #[test]
    fn anchored_load_is_used_and_matches_the_full_fold() {
        let fx = fixture(&["a", "b", "c"]);
        fx.compact("first", Some(1));
        fx.append("d");
        fx.compact("second", Some(2));
        let conn = open_readonly(&fx.dir.path().join("sessions.db")).expect("ro");
        let anchored = load_working_set_anchored_view(&conn, &fx.sid, fx.dir.path())
            .expect("anchored")
            .expect("a compacted session must anchor, not fall back")
            .rows()
            .expect("rows");
        let full = load_working_set(&conn, &fx.sid, fx.dir.path()).expect("full");
        assert_eq!(anchored, full);
        assert_eq!(full.len(), 3, "checkpoint + the two kept rows");
    }

    /// A row below the anchor is never read. Poisoning one with an unparseable
    /// body proves the read really started at the checkpoint: a full read of the
    /// same log fails outright, so a passing read cannot have touched seq 0.
    #[test]
    fn rows_below_the_anchor_are_never_read() {
        let fx = fixture(&["a", "b", "c"]);
        fx.compact("sum", Some(1));
        rusqlite::Connection::open(fx.dir.path().join("sessions.db"))
            .expect("rw")
            .execute(
                "UPDATE transcript_items SET body = '' WHERE session_id = ?1 AND seq = 0",
                rusqlite::params![fx.sid],
            )
            .expect("poison");
        let conn = open_readonly(&fx.dir.path().join("sessions.db")).expect("ro");
        assert!(
            super::super::session::load_events_on(&conn, &fx.sid, fx.dir.path()).is_err(),
            "the poison must be fatal for a full read, otherwise this proves nothing"
        );
        let rows = read(&fx);
        assert_eq!(
            rows.iter()
                .filter_map(|row| row.log_seq)
                .collect::<Vec<_>>(),
            vec![3, 1, 2],
            "checkpoint first, then the kept rows"
        );
    }

    /// An empty keep leaves only the summary; the anchor is the checkpoint's own
    /// seq, so the read is a single row.
    #[test]
    fn empty_keep_anchors_on_the_checkpoint_itself() {
        let fx = fixture(&["a", "b"]);
        fx.compact("sum", None);
        fx.append("c");
        let rows = read(&fx);
        assert_eq!(
            rows.iter()
                .filter_map(|row| row.log_seq)
                .collect::<Vec<_>>(),
            vec![2, 3],
            "the summary, then the row appended after it"
        );
    }

    /// A pointer that does not name a checkpoint is a broken store, not a reason
    /// to quietly fall back to a summary-free surface.
    #[test]
    fn a_pointed_row_that_is_not_a_checkpoint_is_an_error() {
        let fx = fixture(&["a", "b", "c"]);
        fx.compact("sum", Some(1));
        rusqlite::Connection::open(fx.dir.path().join("sessions.db"))
            .expect("rw")
            .execute(
                "UPDATE sessions SET checkpoint_seq = 1 WHERE id = ?1",
                rusqlite::params![fx.sid],
            )
            .expect("break pointer");
        let conn = open_readonly(&fx.dir.path().join("sessions.db")).expect("ro");
        let error = load_working_set(&conn, &fx.sid, fx.dir.path())
            .expect_err("a pointer at a non-checkpoint row must not read as a summary");
        assert!(
            error.to_string().contains("checkpoint"),
            "unexpected: {error}"
        );
    }
}

#[cfg(test)]
mod conversation_rows_tests {
    use tempfile::TempDir;

    use super::has_conversation_rows;
    use crate::session::data::sqlite::conn::open_readonly;
    use crate::session::{SessionData, WorkspaceWriteLease};
    use crate::types::user_text;

    /// Only user/assistant rows are conversation. A control row such as
    /// `turn/start` must not make an empty session look like one.
    #[test]
    fn control_rows_do_not_count_as_conversation() {
        let dir = TempDir::new().expect("tempdir");
        let lease = WorkspaceWriteLease::acquire(dir.path()).expect("lease");
        let db = dir.path().join("sessions.db");
        let data = SessionData::open(&lease, &db).expect("open");

        let with_user = data.create_session("/p", "default", None).expect("create");
        data.insert_items(&with_user, &[user_text("hello")])
            .expect("items");
        let control_only = data.create_session("/p", "default", None).expect("create");
        data.shutdown();

        // The data layer has no public `append event` path; poke the row the
        // writer produces for a turn start.
        let conn = rusqlite::Connection::open(&db).expect("rw");
        conn.execute(
            "INSERT INTO transcript_items
                (session_id, seq, item_type, kind, body, token_estimate, created_at, event_type, surface_op)
             VALUES (?1, 0, 'turn/start', 'turn/start', '{\"turn\":\"turn-1\"}', 0, 0, 'turn/start', '')",
            rusqlite::params![control_only],
        )
        .expect("control row");

        let ro = open_readonly(&db).expect("ro");
        assert_eq!(
            has_conversation_rows(&ro, &with_user).expect("user count"),
            1
        );
        assert_eq!(
            has_conversation_rows(&ro, &control_only).expect("control count"),
            0
        );
    }
}

fn list_sessions(conn: &Connection) -> Result<Vec<SessionListRow>> {
    // Roots are capped per sidebar bucket rather than globally: a session the
    // user explicitly filed into a folder must not disappear because 50 newer
    // ungrouped sessions exist. Children are not capped (the roster needs them).
    let mut roots = query_session_list(
        conn,
        "SELECT id, project, updated_at, last_message, last_assistant, agent_id, model_id,
                parent_session_id, parent_call_id, responsibility, title, folder_id, trashed_at
         FROM (
             SELECT id, project, updated_at, last_message, last_assistant, agent_id, model_id,
                    parent_session_id, parent_call_id, responsibility, title, folder_id, trashed_at,
                    ROW_NUMBER() OVER (
                        PARTITION BY CASE WHEN trashed_at IS NOT NULL THEN '__trash__' ELSE COALESCE(folder_id, '') END
                        ORDER BY updated_at DESC, id DESC
                    ) AS rn
             FROM sessions
             WHERE parent_session_id IS NULL
         )
         WHERE trashed_at IS NOT NULL OR rn <= 50
         ORDER BY updated_at DESC, id DESC",
        [],
    )?;
    let mut children = query_session_list(
        conn,
        "SELECT id, project, updated_at, last_message, last_assistant, agent_id, model_id,
                parent_session_id, parent_call_id, responsibility, title, folder_id, trashed_at
         FROM sessions
         WHERE parent_session_id IS NOT NULL
         ORDER BY updated_at DESC",
        [],
    )?;
    roots.append(&mut children);
    Ok(roots)
}

fn query_session_list(
    conn: &Connection,
    sql: &str,
    params: impl rusqlite::Params,
) -> Result<Vec<SessionListRow>> {
    let mut stmt = conn.prepare(sql)?;
    let rows = stmt.query_map(params, |row| {
        Ok(SessionListRow {
            id: row.get(0)?,
            project: row.get(1)?,
            updated_at: row.get(2)?,
            preview: row.get(3)?,
            assistant_preview: row.get::<_, Option<String>>(4)?.unwrap_or_default(),
            agent_id: row.get(5)?,
            model_id: row.get(6)?,
            parent_session_id: nonempty_id(row.get(7)?),
            parent_call_id: nonempty_id(row.get(8)?),
            responsibility: row.get(9)?,
            title: nonempty_id(row.get(10)?),
            folder_id: nonempty_id(row.get(11)?),
            trashed_at: row.get(12)?,
        })
    })?;
    rows.collect::<std::result::Result<Vec<_>, _>>()
        .map_err(Into::into)
}

fn nonempty_id(value: Option<String>) -> Option<String> {
    value.filter(|s| !s.is_empty())
}

fn list_session_ids(conn: &Connection) -> Result<Vec<String>> {
    let mut stmt = conn.prepare("SELECT id FROM sessions")?;
    let rows = stmt.query_map([], |row| row.get(0))?;
    rows.collect::<std::result::Result<Vec<_>, _>>()
        .map_err(Into::into)
}

fn list_trashed_session_ids(conn: &Connection) -> Result<Vec<String>> {
    let mut stmt = conn.prepare("SELECT id FROM sessions WHERE trashed_at IS NOT NULL")?;
    let rows = stmt.query_map([], |row| row.get(0))?;
    rows.collect::<std::result::Result<Vec<_>, _>>()
        .map_err(Into::into)
}

fn list_trashed_root_ids(conn: &Connection) -> Result<Vec<String>> {
    let mut stmt = conn.prepare(
        "SELECT id FROM sessions WHERE parent_session_id IS NULL AND trashed_at IS NOT NULL ORDER BY trashed_at DESC, id DESC",
    )?;
    let rows = stmt.query_map([], |row| row.get(0))?;
    rows.collect::<std::result::Result<Vec<_>, _>>()
        .map_err(Into::into)
}

/// 1 when the session has at least one user or assistant item row.
///
/// Control rows (`turn/start`, reminders) are not content:
/// they must not make an otherwise empty session look like a conversation.
fn has_conversation_rows(conn: &Connection, session_id: &str) -> Result<i64> {
    conn.query_row(
        "SELECT EXISTS(
             SELECT 1 FROM transcript_items
             WHERE session_id = ?1 AND kind IN ('item/user', 'item/assistant')
         )",
        rusqlite::params![session_id],
        |row| row.get(0),
    )
    .map_err(Into::into)
}

fn list_sessions_for_gc(conn: &Connection) -> Result<Vec<(String, i64)>> {
    let mut stmt = conn.prepare("SELECT id, updated_at FROM sessions")?;
    let rows = stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?;
    rows.collect::<std::result::Result<Vec<_>, _>>()
        .map_err(Into::into)
}

fn list_session_activity(
    conn: &Connection,
    since_ms: i64,
) -> Result<Vec<(String, Option<String>, i64, String, String)>> {
    let mut stmt = conn.prepare(
        "SELECT id, parent_session_id, updated_at, agent_id, last_message FROM sessions
         WHERE updated_at >= ?1
         ORDER BY updated_at DESC",
    )?;
    let rows = stmt.query_map(rusqlite::params![since_ms], |row| {
        Ok((
            row.get(0)?,
            row.get(1)?,
            row.get(2)?,
            row.get(3)?,
            row.get(4)?,
        ))
    })?;
    rows.collect::<std::result::Result<Vec<_>, _>>()
        .map_err(Into::into)
}

fn list_orphan_child_ids(conn: &Connection) -> Result<Vec<String>> {
    let mut stmt = conn.prepare(
        "SELECT id FROM sessions
         WHERE parent_session_id IS NOT NULL
           AND parent_session_id NOT IN (SELECT id FROM sessions)",
    )?;
    let rows = stmt.query_map([], |row| row.get(0))?;
    rows.collect::<std::result::Result<Vec<_>, _>>()
        .map_err(Into::into)
}

fn list_child_ids(conn: &Connection, parent: &str) -> Result<Vec<String>> {
    let mut stmt = conn
        .prepare("SELECT id FROM sessions WHERE parent_session_id = ?1 ORDER BY created_at ASC")?;
    let rows = stmt.query_map(rusqlite::params![parent], |row| row.get(0))?;
    rows.collect::<std::result::Result<Vec<_>, _>>()
        .map_err(Into::into)
}

fn child_for_call(conn: &Connection, parent: &str, call_id: &str) -> Result<Option<String>> {
    let mut stmt = conn.prepare(
        "SELECT id FROM sessions
         WHERE parent_session_id = ?1 AND parent_call_id = ?2
         ORDER BY created_at DESC LIMIT 1",
    )?;
    match stmt.query_row(rusqlite::params![parent, call_id], |row| row.get(0)) {
        Ok(id) => Ok(Some(id)),
        Err(rusqlite::Error::QueryReturnedNoRows) => Ok(None),
        Err(e) => Err(e.into()),
    }
}

fn child_bindings(conn: &Connection, parent: &str) -> Result<Vec<(String, String)>> {
    let mut stmt = conn.prepare(
        "SELECT COALESCE(parent_call_id, ''), id FROM sessions WHERE parent_session_id = ?1",
    )?;
    let rows = stmt.query_map(rusqlite::params![parent], |row| {
        Ok((row.get(0)?, row.get(1)?))
    })?;
    rows.collect::<std::result::Result<Vec<_>, _>>()
        .map_err(Into::into)
}

fn deleted_child_bindings(conn: &Connection, parent: &str) -> Result<Vec<(String, String)>> {
    let raw: Option<String> = conn
        .query_row(
            "SELECT deleted_children_json FROM sessions WHERE id = ?1",
            rusqlite::params![parent],
            |row| row.get(0),
        )
        .optional()?;
    let map: std::collections::BTreeMap<String, String> = raw
        .as_deref()
        .and_then(|s| serde_json::from_str(s).ok())
        .unwrap_or_default();
    Ok(map.into_iter().collect())
}

fn subagent_depth(conn: &Connection, session_id: &str) -> Result<u32> {
    conn.query_row(
        "SELECT subagent_depth FROM sessions WHERE id = ?1",
        rusqlite::params![session_id],
        |row| row.get(0),
    )
    .map_err(|_| LitecodeError::SessionNotFound(session_id.to_string()))
}

fn resolve_ref(conn: &Connection, refer: &str) -> Result<Option<String>> {
    let refer = refer.trim();
    if refer.is_empty() {
        return Ok(None);
    }
    let exact: Option<String> = conn
        .query_row(
            "SELECT id FROM sessions WHERE id = ?1",
            rusqlite::params![refer],
            |row| row.get(0),
        )
        .optional()?;
    if exact.is_some() {
        return Ok(exact);
    }
    let mut stmt = conn.prepare("SELECT id FROM sessions WHERE id LIKE ?1 OR id LIKE ?2")?;
    let pattern_prefix = format!("{refer}%");
    let pattern_suffix = format!("%{refer}");
    let rows = stmt.query_map(rusqlite::params![pattern_prefix, pattern_suffix], |row| {
        row.get::<_, String>(0)
    })?;
    let mut matches = Vec::new();
    for row in rows {
        matches.push(row?);
    }
    match matches.len() {
        1 => Ok(Some(matches.remove(0))),
        0 => Ok(None),
        _ => Err(LitecodeError::Config(format!(
            "ambiguous session ref '{refer}'"
        ))),
    }
}

fn surface_seqs(
    conn: &Connection,
    session_id: &str,
    data_root: &std::path::Path,
) -> Result<Vec<i64>> {
    let events = load_events(conn, session_id, data_root)?;
    let surface = fold_surface(&events)?;
    Ok(surface.nodes.into_iter().map(|s| s as i64).collect())
}

fn user_detail_count(conn: &Connection, session_id: &str) -> Result<i64> {
    conn.query_row(
        session::SQL_USER_DETAIL_COUNT,
        rusqlite::params![session_id],
        |row| row.get(0),
    )
    .map_err(Into::into)
}

fn user_anchor_stem(conn: &Connection, session_id: &str, seq: i64) -> Result<i64> {
    session::require_user_anchor(conn, session_id, seq)?;
    seq.checked_add(1)
        .ok_or_else(|| LitecodeError::InvalidRevertAnchor(format!("seq={seq} overflow")))
}

/// Kinds the derived index can ever hold.
///
/// `compacted` is deliberately absent: a compaction summary is model-distilled
/// text, not something the session authored, and it describes a range the
/// original rows already cover. The reader-facing projection still shows it —
/// see [`PROJECTED_KINDS`]; the two views answer different questions.
const INDEXED_KINDS: &str = "('item/user', 'item/assistant', 'item/tool_call', 'item/tool_result')";

/// Kinds the reader-facing transcript projection renders: the indexed kinds plus
/// the compaction summary, which a reader should see even though search skips it.
const PROJECTED_KINDS: &str =
    "('item/user', 'item/assistant', 'item/tool_call', 'item/tool_result', 'compacted')";

/// A row is searchable when its own content can no longer change.
///
/// The condition is deliberately row-local: the row itself is not
/// `in_progress`. Nothing earlier in the session can hold a final row back —
/// call-before-result ordering is a session write invariant, so a final row is
/// never stuck behind an unfinished one. A row that arrives in flight becomes
/// visible the moment it is sealed.
fn searchable_sql(select: &str, kinds: &str, scoped: bool) -> String {
    let order = if scoped {
        " ORDER BY t.seq"
    } else {
        " ORDER BY t.session_id, t.seq"
    };
    let scope = if scoped { " AND t.session_id = ?1" } else { "" };
    format!(
        "{select}
         FROM transcript_items t
         WHERE t.kind IN {kinds}
           AND t.state != 'in_progress'{scope}{order}"
    )
}

/// `(session_id, seq)` of every searchable row. Integers only — this is the
/// cheap reconciliation key, never a row body.
pub fn searchable_keys(conn: &Connection, session_id: Option<&str>) -> Result<Vec<(String, i64)>> {
    let sql = searchable_sql(
        "SELECT t.session_id, t.seq",
        INDEXED_KINDS,
        session_id.is_some(),
    );
    let mut stmt = conn.prepare(&sql)?;
    let map_row = |row: &rusqlite::Row<'_>| Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?));
    let keys = if let Some(sid) = session_id {
        stmt.query_map(rusqlite::params![sid], map_row)?
            .collect::<std::result::Result<Vec<_>, _>>()?
    } else {
        stmt.query_map([], map_row)?
            .collect::<std::result::Result<Vec<_>, _>>()?
    };
    Ok(keys)
}

/// Bodies for a specific set of searchable rows. Used by the incremental refresh
/// so it reads and decodes only what actually changed.
///
/// `state != 'in_progress'` is required here too: a key may be named while its
/// row is still settling, so the body read must never hand back a row that is
/// not yet final.
pub fn searchable_rows_for(
    conn: &Connection,
    keys: &[(String, i64)],
) -> Result<Vec<SearchableRow>> {
    const CHUNK: usize = 200;
    let mut out = Vec::with_capacity(keys.len());
    for chunk in keys.chunks(CHUNK) {
        let placeholders = std::iter::repeat_n("(?, ?)", chunk.len())
            .collect::<Vec<_>>()
            .join(",");
        let sql = format!(
            "SELECT session_id, seq, kind, item_type, body, body_ref FROM transcript_items
             WHERE kind IN {INDEXED_KINDS}
               AND state != 'in_progress'
               AND (session_id, seq) IN (VALUES {placeholders})"
        );
        let params: Vec<rusqlite::types::Value> = chunk
            .iter()
            .flat_map(|(sid, seq)| {
                [
                    rusqlite::types::Value::Text(sid.clone()),
                    rusqlite::types::Value::Integer(*seq),
                ]
            })
            .collect();
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(rusqlite::params_from_iter(params), |row| {
            Ok(SearchableRow {
                session_id: row.get(0)?,
                seq: row.get(1)?,
                kind: row.get(2)?,
                item_type: row.get(3)?,
                body: row.get(4)?,
                body_ref: row.get(5)?,
            })
        })?;
        out.extend(rows.collect::<std::result::Result<Vec<_>, _>>()?);
    }
    out.sort_by(|a, b| (&a.session_id, a.seq).cmp(&(&b.session_id, b.seq)));
    Ok(out)
}

fn searchable_rows(conn: &Connection, session_id: Option<&str>) -> Result<Vec<SearchableRow>> {
    let sql = searchable_sql(
        "SELECT t.session_id, t.seq, t.kind, t.item_type, t.body, t.body_ref",
        PROJECTED_KINDS,
        session_id.is_some(),
    );
    let mut stmt = conn.prepare(&sql)?;
    let map_row = |row: &rusqlite::Row<'_>| {
        Ok(SearchableRow {
            session_id: row.get(0)?,
            seq: row.get(1)?,
            kind: row.get(2)?,
            item_type: row.get(3)?,
            body: row.get(4)?,
            body_ref: row.get(5)?,
        })
    };
    let rows = if let Some(sid) = session_id {
        stmt.query_map(rusqlite::params![sid], map_row)?
            .collect::<std::result::Result<Vec<_>, _>>()?
    } else {
        stmt.query_map([], map_row)?
            .collect::<std::result::Result<Vec<_>, _>>()?
    };
    Ok(rows)
}

fn dirty_sessions_since(conn: &Connection, last_change_id: i64) -> Result<Vec<DirtySession>> {
    let mut stmt = conn.prepare(
        "SELECT change_id, session_id
         FROM session_dirty
         WHERE change_id > ?1
         ORDER BY change_id ASC",
    )?;
    let rows = stmt.query_map(rusqlite::params![last_change_id], |row| {
        Ok(DirtySession {
            change_id: row.get(0)?,
            session_id: row.get(1)?,
        })
    })?;
    rows.collect::<std::result::Result<Vec<_>, _>>()
        .map_err(Into::into)
}

fn latest_change_id(conn: &Connection) -> Result<i64> {
    conn.query_row(
        "SELECT last_change_id FROM session_change_clock WHERE singleton = 1",
        [],
        |row| row.get(0),
    )
    .map_err(Into::into)
}

trait OptionalExt<T> {
    fn optional(self) -> rusqlite::Result<Option<T>>;
}

impl<T> OptionalExt<T> for rusqlite::Result<T> {
    fn optional(self) -> rusqlite::Result<Option<T>> {
        match self {
            Ok(v) => Ok(Some(v)),
            Err(rusqlite::Error::QueryReturnedNoRows) => Ok(None),
            Err(e) => Err(e),
        }
    }
}

#[cfg(test)]
mod workspace_usage_tests {
    use std::collections::BTreeMap;
    use std::path::Path;
    use std::sync::Arc;

    use tempfile::TempDir;

    use super::workspace_usage;
    use crate::config::TurnGuard;
    use crate::session::data::command::{MutationId, SessionMutation};
    use crate::session::data::sqlite::conn::open_readonly;
    use crate::session::manager::SessionManager;
    use crate::session::store::{ProviderUsage, WorkspaceUsageProvider};
    use crate::types::user_text;

    fn usage(prompt: u64, hit: u64, completion: u64) -> ProviderUsage {
        ProviderUsage {
            prompt_tokens: prompt,
            completion_tokens: completion,
            cache_hit_tokens: hit,
            cache_miss_tokens: prompt - hit,
        }
    }

    fn manager_fixture() -> (TempDir, SessionManager, String) {
        let dir = TempDir::new().expect("tempdir");
        let db_path = dir
            .path()
            .join("sessions.db")
            .to_string_lossy()
            .into_owned();
        let manager = SessionManager::new_for_test(Arc::new(TurnGuard::new()), db_path.clone());
        (dir, manager, db_path)
    }

    async fn bill(manager: &SessionManager, session_id: &str, provider_id: &str, amount: u64) {
        let header = manager
            .append_request_origin(
                session_id,
                &serde_json::json!({
                    "schema": 1,
                    "provider_id": provider_id,
                    "model_ref": "test/model",
                }),
            )
            .await
            .expect("request header");
        manager
            .record_provider_usage(session_id, header, &usage(amount, amount / 2, 10))
            .await
            .expect("request bill");
    }

    async fn compact_as(
        manager: &SessionManager,
        session_id: &str,
        provider_id: Option<&str>,
        amount: u64,
    ) {
        // Async writer seam: the writer has no Tokio bridge any more, so a test
        // running on a worker must await instead of blocking it.
        manager
            .insert_detail_rows(session_id, &[user_text("seed")])
            .await
            .expect("seed row");
        let rows = manager
            .data()
            .working_set_blocking(session_id)
            .expect("working set");
        let expected_from = rows.first().and_then(|row| row.log_seq).expect("seed row");
        manager
            .mutate(SessionMutation::Compact {
                session_id: session_id.to_string(),
                operation_id: MutationId::new(),
                summary: format!("summary-{}", provider_id.unwrap_or("unknown")),
                token_estimate: 1,
                kept_from: None,
                at: None,
                expected_prior_checkpoint: None,
                expected_from,
                usage: Some(usage(amount, amount / 2, 5)),
                provider_id: provider_id.map(str::to_string),
            })
            .await
            .expect("compact bill");
    }

    fn provider_prompt(provider: &WorkspaceUsageProvider) -> u64 {
        provider.days.iter().map(|day| day.prompt).sum()
    }

    #[tokio::test]
    async fn groups_request_and_compaction_bills_by_provider_and_reconciles_totals() {
        let (_dir, manager, db_path) = manager_fixture();
        let first = manager.open_session("/p", "default", None).await.unwrap();
        let second = manager.open_session("/p", "default", None).await.unwrap();

        bill(&manager, &first, "alpha", 100).await;
        bill(&manager, &first, "beta", 200).await;
        bill(&manager, &second, "alpha", 50).await;
        compact_as(&manager, &first, Some("alpha"), 10).await;
        compact_as(&manager, &second, None, 500).await;

        let conn = open_readonly(Path::new(&db_path)).expect("read connection");
        let workspace = workspace_usage(&conn).expect("workspace usage");
        assert_eq!(
            workspace.requests, 5,
            "three requests plus two summary calls"
        );
        assert_eq!(workspace.totals.prompt_tokens, 860);
        assert_eq!(workspace.totals.completion_tokens, 40);
        assert_eq!(
            workspace.providers.iter().map(provider_prompt).sum::<u64>(),
            workspace.totals.prompt_tokens,
            "named and unknown provider buckets must reconcile with the header"
        );
        assert_eq!(
            workspace
                .providers
                .iter()
                .flat_map(|provider| provider.days.iter())
                .map(|day| day.requests)
                .sum::<u64>(),
            workspace.requests
        );
        assert_eq!(
            workspace
                .providers
                .iter()
                .flat_map(|provider| provider.hours.iter())
                .map(|hour| hour.prompt)
                .sum::<u64>(),
            workspace.totals.prompt_tokens,
            "today's provider slices must reconcile with the same total"
        );

        let by_provider: BTreeMap<Option<String>, u64> = workspace
            .providers
            .iter()
            .map(|provider| (provider.provider_id.clone(), provider_prompt(provider)))
            .collect();
        assert_eq!(by_provider.get(&Some("alpha".into())), Some(&160));
        assert_eq!(by_provider.get(&Some("beta".into())), Some(&200));
        assert_eq!(by_provider.get(&None), Some(&500));
        assert_eq!(
            workspace
                .providers
                .last()
                .and_then(|provider| provider.provider_id.clone()),
            None,
            "unknown must stay last even when it billed more than every named provider"
        );
    }

    #[tokio::test]
    async fn invalid_body_degrades_to_unknown_instead_of_failing_the_read() {
        let (_dir, manager, db_path) = manager_fixture();
        let session_id = manager.open_session("/p", "default", None).await.unwrap();
        bill(&manager, &session_id, "alpha", 42).await;

        let write = rusqlite::Connection::open(&db_path).expect("write connection");
        write
            .busy_timeout(std::time::Duration::from_secs(5))
            .expect("busy timeout");
        write
            .execute(
                "UPDATE transcript_items SET body = '{not-json' WHERE session_id = ?1",
                rusqlite::params![session_id],
            )
            .expect("poison body");

        let conn = open_readonly(Path::new(&db_path)).expect("read connection");
        let workspace = workspace_usage(&conn).expect("invalid bodies must not fail the read");
        assert_eq!(workspace.requests, 1);
        assert_eq!(workspace.totals.prompt_tokens, 42);
        assert_eq!(workspace.providers.len(), 1);
        assert_eq!(workspace.providers[0].provider_id, None);
        assert_eq!(provider_prompt(&workspace.providers[0]), 42);
    }

    #[tokio::test]
    async fn non_text_provider_id_degrades_to_unknown_instead_of_failing_the_read() {
        let (_dir, manager, db_path) = manager_fixture();
        let session_id = manager.open_session("/p", "default", None).await.unwrap();
        bill(&manager, &session_id, "alpha", 42).await;

        let write = rusqlite::Connection::open(&db_path).expect("write connection");
        write
            .busy_timeout(std::time::Duration::from_secs(5))
            .expect("busy timeout");
        write
            .execute(
                "UPDATE transcript_items SET body = '{\"provider_id\": 7}' WHERE session_id = ?1",
                rusqlite::params![session_id],
            )
            .expect("poison provider id type");

        let conn = open_readonly(Path::new(&db_path)).expect("read connection");
        let workspace =
            workspace_usage(&conn).expect("non-text provider ids must not fail the read");
        assert_eq!(workspace.requests, 1);
        assert_eq!(workspace.providers.len(), 1);
        assert_eq!(workspace.providers[0].provider_id, None);
        assert_eq!(provider_prompt(&workspace.providers[0]), 42);
    }
}

#[cfg(test)]
mod producer_window_tests {
    use tempfile::TempDir;

    use super::request_origins;
    use crate::runtime::llm_resolve::{item_seq_window, producers_from_origins};
    use crate::session::{SessionData, WorkspaceWriteLease};

    fn header(provider: &str, model: &str) -> String {
        serde_json::json!({
            "schema": 1,
            "provider_id": provider,
            "endpoint_type": "responses",
            "model_ref": model,
            "instructions_digest": format!("{provider}-instructions"),
            "tools_digest": format!("{provider}-tools"),
        })
        .to_string()
    }

    fn insert_row(
        conn: &rusqlite::Connection,
        session_id: &str,
        seq: i64,
        event_type: &str,
        body: &str,
    ) {
        conn.execute(
            "INSERT INTO transcript_items
                (session_id, seq, item_type, kind, body, token_estimate, created_at, event_type, surface_op)
             VALUES (?1, ?2, ?3, ?3, ?4, 0, 0, ?3, '')",
            rusqlite::params![session_id, seq, event_type, body],
        )
        .expect("row");
    }

    /// The query this window replaces: every header of the session.
    fn full_origins(
        conn: &rusqlite::Connection,
        session_id: &str,
    ) -> Vec<(i64, serde_json::Value)> {
        let mut stmt = conn
            .prepare(
                "SELECT seq, body FROM transcript_items
                 WHERE session_id = ?1 AND event_type = 'request/header'
                 ORDER BY seq ASC",
            )
            .expect("prepare");
        let rows = stmt
            .query_map(rusqlite::params![session_id], |row| {
                Ok((row.get::<_, i64>(0)?, row.get::<_, Option<String>>(1)?))
            })
            .expect("query");
        rows.map(|row| {
            let (seq, body) = row.expect("row");
            let value = body
                .as_deref()
                .and_then(|text| serde_json::from_str::<serde_json::Value>(text).ok())
                .unwrap_or(serde_json::Value::Null);
            (seq, value)
        })
        .collect()
    }

    fn mapped(
        origins: &[(i64, serde_json::Value)],
        seqs: &[Option<u64>],
    ) -> Vec<Option<crate::llm::ItemProducer>> {
        producers_from_origins(
            origins
                .iter()
                .map(|(seq, body)| (*seq as u64, body.clone()))
                .collect(),
            seqs,
        )
    }

    #[test]
    fn the_window_maps_every_item_exactly_like_the_full_history() {
        let dir = TempDir::new().expect("tempdir");
        let lease = WorkspaceWriteLease::acquire(dir.path()).expect("lease");
        let db = dir.path().join("sessions.db");
        let (sid, bare) = {
            let data = SessionData::open(&lease, &db).expect("open");
            let sid = data.create_session("/p", "default", None).expect("create");
            let bare = data
                .create_session("/p", "default", None)
                .expect("create bare");
            data.shutdown();
            (sid, bare)
        };

        let conn = rusqlite::Connection::open(&db).expect("rw");
        // Three producers in one session: model switches sit between them.
        insert_row(&conn, &sid, 5, "request/header", &header("alpha", "a/one"));
        insert_row(&conn, &sid, 15, "request/header", &header("beta", "b/two"));
        insert_row(
            &conn,
            &sid,
            40,
            "request/header",
            &header("alpha", "a/three"),
        );
        for seq in [6, 10, 14, 16, 20, 39, 41, 45, 60] {
            insert_row(&conn, &sid, seq, "item/user", "{}");
        }
        // A session with no headers at all: an old log.
        for seq in [1, 2, 3] {
            insert_row(&conn, &bare, seq, "item/user", "{}");
        }

        let seqs: Vec<Option<u64>> = [6, 10, 14, 16, 20, 39, 41, 45, 60]
            .into_iter()
            .map(Some)
            .collect();
        assert_eq!(item_seq_window(&seqs), Some((6, 60)));

        // Every window a caller can hand over: a single step, a span with no
        // header inside (relies on the predecessor), a compaction boundary that
        // starts inside the previous producer span, and the whole log.
        for (from, through) in [
            (6u64, 6u64),
            (14, 20),
            (16, 39),
            (30, 45),
            (41, 60),
            (6, 60),
        ] {
            let in_window: Vec<Option<u64>> = seqs
                .iter()
                .copied()
                .filter(|seq| seq.is_some_and(|seq| seq >= from && seq <= through))
                .collect();
            let full = mapped(&full_origins(&conn, &sid), &in_window);
            let windowed = mapped(
                &request_origins(&conn, &sid, from as i64, through as i64).expect("window read"),
                &in_window,
            );
            assert_eq!(
                windowed, full,
                "window {from}..={through} must map every item exactly like the full history"
            );
        }

        // The window is bounded: one predecessor, plus the headers inside it.
        assert_eq!(full_origins(&conn, &sid).len(), 3);
        assert_eq!(request_origins(&conn, &sid, 16, 39).expect("read").len(), 1);
        assert_eq!(request_origins(&conn, &sid, 30, 45).expect("read").len(), 2);
        assert_eq!(request_origins(&conn, &sid, 41, 60).expect("read").len(), 1);

        // A log with no headers maps every item to none instead of failing.
        assert!(
            request_origins(&conn, &bare, 1, 3)
                .expect("bare read")
                .is_empty()
        );
        assert_eq!(
            mapped(&[], &[Some(1), Some(3)]),
            vec![None, None],
            "no header means no producer, not an error"
        );
        // No durable seqs means no window and no read at all.
        assert_eq!(item_seq_window(&[None, None]), None);
    }
}

#[cfg(test)]
mod provider_usage_series_tests {
    use std::sync::Arc;

    use tempfile::TempDir;

    use super::provider_usage_series;
    use crate::config::TurnGuard;
    use crate::session::data::sqlite::conn::open_readonly;
    use crate::session::manager::SessionManager;
    use crate::session::store::{
        ProviderUsage, ProviderUsageKind, ProviderUsageSample, ProviderUsageSeries,
    };

    fn usage(prompt: u64) -> ProviderUsage {
        ProviderUsage {
            prompt_tokens: prompt,
            completion_tokens: 1,
            cache_hit_tokens: 0,
            cache_miss_tokens: prompt,
        }
    }

    /// The migrated meter row: totals are Σ bills, so seeding them here makes
    /// the fixture look like a database the v9 backfill already touched.
    fn seed_meter(conn: &rusqlite::Connection, sid: &str, prompt: u64, completion: u64) {
        conn.execute(
            "INSERT INTO session_context_meter
                (session_id, cum_prompt_tokens, cum_completion_tokens,
                 cum_cache_hit_tokens, cum_cache_miss_tokens)
             VALUES (?1, ?2, ?3, 0, ?2)",
            rusqlite::params![sid, prompt as i64, completion as i64],
        )
        .expect("meter row");
    }

    fn insert_bill(conn: &rusqlite::Connection, sid: &str, seq: i64, kind: &str, prompt: u64) {
        let body = if kind == "request/header" {
            serde_json::json!({ "model": "test/model" })
        } else {
            serde_json::json!({ "summary": "s" })
        };
        conn.execute(
            "INSERT INTO transcript_items
                (session_id, seq, item_type, kind, body, token_estimate, created_at, event_type, surface_op, provider_usage)
             VALUES (?1, ?2, ?3, ?3, ?4, 0, ?2, ?3, '', ?5)",
            rusqlite::params![
                sid,
                seq,
                kind,
                body.to_string(),
                serde_json::to_string(&usage(prompt)).unwrap()
            ],
        )
        .expect("bill row");
    }

    /// The implementation this change replaces: read every bill, fold the totals,
    /// keep the last sample window. Rebuilt here so the test compares two
    /// algorithms instead of restating one.
    fn old_series(conn: &rusqlite::Connection, sid: &str, limit: i64) -> ProviderUsageSeries {
        let limit = limit.clamp(1, 400) as usize;
        let mut stmt = conn
            .prepare(
                "SELECT seq, turn_id, created_at, body, event_type, provider_usage
                 FROM transcript_items
                 WHERE session_id = ?1
                   AND event_type IN ('request/header', 'compacted')
                   AND provider_usage IS NOT NULL
                 ORDER BY seq ASC",
            )
            .unwrap();
        let rows = stmt
            .query_map(rusqlite::params![sid], |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, Option<String>>(1)?,
                    row.get::<_, i64>(2)?,
                    row.get::<_, Option<String>>(3)?,
                    row.get::<_, String>(4)?,
                    row.get::<_, String>(5)?,
                ))
            })
            .unwrap();
        let mut bills = Vec::new();
        let mut totals = ProviderUsage::default();
        for row in rows {
            let (seq, turn_id, at_ms, body, event_type, raw) = row.unwrap();
            let Ok(usage) = serde_json::from_str::<ProviderUsage>(&raw) else {
                continue;
            };
            totals.prompt_tokens = totals.prompt_tokens.saturating_add(usage.prompt_tokens);
            totals.completion_tokens = totals
                .completion_tokens
                .saturating_add(usage.completion_tokens);
            totals.cache_hit_tokens = totals
                .cache_hit_tokens
                .saturating_add(usage.cache_hit_tokens);
            totals.cache_miss_tokens = totals
                .cache_miss_tokens
                .saturating_add(usage.cache_miss_tokens);
            let kind = if event_type == "compacted" {
                ProviderUsageKind::Compaction
            } else {
                ProviderUsageKind::Request
            };
            bills.push((seq, turn_id.unwrap_or_default(), at_ms, body, kind, usage));
        }
        let requests = bills.len() as u64;
        let truncated = bills.len() > limit;
        if truncated {
            bills.drain(0..bills.len() - limit);
        }
        let samples = bills
            .into_iter()
            .map(
                |(seq, turn_id, at_ms, body, kind, usage)| ProviderUsageSample {
                    seq,
                    turn_id,
                    at_ms,
                    prompt: usage.prompt_tokens,
                    completion: usage.completion_tokens,
                    hit: usage.cache_hit_tokens,
                    miss: usage.cache_miss_tokens,
                    kind,
                    model: match kind {
                        ProviderUsageKind::Request => {
                            body.as_deref().and_then(super::request_model)
                        }
                        ProviderUsageKind::Compaction => None,
                    },
                },
            )
            .collect();
        let mut mark_stmt = conn
            .prepare(
                "SELECT seq, created_at FROM transcript_items
                 WHERE session_id = ?1 AND event_type = 'compacted'
                 ORDER BY seq ASC",
            )
            .unwrap();
        let compactions = mark_stmt
            .query_map(rusqlite::params![sid], |row| {
                Ok(crate::session::store::ProviderUsageMark {
                    seq: row.get(0)?,
                    at_ms: row.get(1)?,
                })
            })
            .unwrap()
            .map(|row| row.unwrap())
            .collect();
        ProviderUsageSeries {
            samples,
            compactions,
            truncated,
            totals,
            requests,
        }
    }

    #[test]
    fn the_tail_sample_and_totals_match_the_full_history_for_every_limit() {
        let dir = TempDir::new().expect("tempdir");
        let db = dir.path().join("sessions.db");
        let db_path = db.to_string_lossy().into_owned();
        let manager = SessionManager::new_for_test(Arc::new(TurnGuard::new()), db_path.clone());
        let interleaved = manager
            .open_session_sync("/p", "default", None)
            .expect("session");
        let plain = manager
            .open_session_sync("/p", "default", None)
            .expect("session");
        let empty = manager
            .open_session_sync("/p", "default", None)
            .expect("session");

        let conn = rusqlite::Connection::open(&db).expect("rw");
        // Request and summarizer bills interleaved, so a tail limit can split a pair.
        for (seq, kind, prompt) in [
            (1, "request/header", 100),
            (2, "compacted", 10),
            (3, "request/header", 200),
            (4, "compacted", 20),
            (5, "request/header", 300),
            (6, "compacted", 30),
        ] {
            insert_bill(&conn, &interleaved, seq, kind, prompt);
        }
        // An old session that never compacted.
        for (seq, prompt) in [(1, 7), (2, 11), (3, 13)] {
            insert_bill(&conn, &plain, seq, "request/header", prompt);
        }
        // Totals are the meter's; Σ bills is what the backfill writes there.
        seed_meter(&conn, &interleaved, 660, 6);
        seed_meter(&conn, &plain, 31, 3);
        drop(conn);

        let ro = open_readonly(&db).expect("readonly");
        for sid in [&interleaved, &plain, &empty] {
            for limit in [1i64, 2, 3, 4, 5, 6, 7, 400] {
                assert_eq!(
                    provider_usage_series(&ro, sid, limit).expect("series"),
                    old_series(&ro, sid, limit),
                    "session {sid} limit {limit}"
                );
            }
        }

        // The tail is the newest bills, drawn oldest-first, with totals still
        // covering every bill.
        let series = provider_usage_series(&ro, &interleaved, 2).expect("series");
        assert_eq!(
            series.samples.iter().map(|s| s.seq).collect::<Vec<_>>(),
            vec![5, 6]
        );
        assert_eq!(series.samples[0].kind, ProviderUsageKind::Request);
        assert_eq!(series.samples[1].kind, ProviderUsageKind::Compaction);
        assert!(series.truncated);
        assert_eq!(series.requests, 6);
        assert_eq!(series.totals.prompt_tokens, 660);
        assert_eq!(series.compactions.len(), 3);
    }
}
