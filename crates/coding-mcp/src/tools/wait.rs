use serde::Serialize;
use serde_json::{Value, json};

use crate::jobs::WaitJobResult;
use crate::mcp::protocol::{ToolAnnotations, ToolCallOutcome, ToolDefinition};
use crate::tools::{ClampNote, ToolContext, clamp_i64};

pub const MAX_WAIT_MS: i64 = 300_000;
pub const DEFAULT_JOB_WAIT_MS: u64 = 30_000;
pub const DEFAULT_SLEEP_WAIT_MS: u64 = 1_000;
pub const DEFAULT_TAIL_BYTES: i64 = 8_192;
pub const MAX_TAIL_BYTES: i64 = 65_536;

#[derive(Serialize)]
struct WaitOutput {
    waited_ms: u64,
    timed_out: bool,
    cancelled: bool,
    jobs: Vec<WaitJobResult>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    clamped: Vec<ClampNote>,
}

pub fn definition() -> ToolDefinition {
    ToolDefinition {
        name: "wait".into(),
        title: "Wait for Background Jobs or Delay".into(),
        description: "Synchronously block for a duration (seconds/timeout_ms) or until background job(s) exit, returning current job status and log tail.".into(),
        input_schema: json!({
            "type": "object",
            "properties": {
                "job_ids": {
                    "type": "array",
                    "items": { "type": "string", "minLength": 1 },
                    "description": "Optional list of background job_id values returned by exec. If omitted or empty, sleeps for the requested duration."
                },
                "seconds": {
                    "type": "number",
                    "minimum": 0,
                    "description": "Convenience wait duration in seconds (clamped to 300s). Overrides default timeout when provided."
                },
                "timeout_ms": {
                    "type": "integer",
                    "minimum": 0,
                    "description": "Maximum wait time in milliseconds (default: 30000 when job_ids given, 1000 for pure sleep; clamped to 300000)."
                },
                "mode": {
                    "type": "string",
                    "enum": ["any", "all"],
                    "description": "When multiple job_ids are passed: 'any' returns as soon as any job exits (default); 'all' waits until all exit or timeout."
                },
                "tail_bytes": {
                    "type": "integer",
                    "minimum": 0,
                    "description": "Maximum trailing log bytes to include per job (default: 8192, clamped to 65536; 0 omits tail)."
                }
            },
            "additionalProperties": false
        }),
        output_schema: json!({
            "type": "object",
            "properties": {
                "waited_ms": { "type": "integer", "minimum": 0, "description": "Elapsed wait time in milliseconds." },
                "timed_out": { "type": "boolean", "description": "True if job_ids wait reached timeout before satisfying mode." },
                "cancelled": { "type": "boolean", "description": "True if the wait was interrupted by cancellation." },
                "jobs": {
                    "type": "array",
                    "description": "Status and log tail for each requested job_id (empty for pure sleep).",
                    "items": {
                        "type": "object",
                        "properties": {
                            "job_id": { "type": "string" },
                            "status": { "type": "string", "enum": ["running", "exited", "not_found"] },
                            "exit_code": { "type": ["integer", "null"] },
                            "output_file": { "type": "string" },
                            "tail": { "type": "string" },
                            "truncated_on_disk": { "type": "boolean" }
                        },
                        "required": ["job_id", "status", "exit_code"],
                        "additionalProperties": false
                    }
                },
                "clamped": {
                    "type": "array",
                    "items": {
                        "type": "object",
                        "properties": {
                            "parameter": { "type": "string" },
                            "requested": { "type": "integer" },
                            "applied": { "type": "integer" }
                        },
                        "required": ["parameter", "requested", "applied"],
                        "additionalProperties": false
                    }
                }
            },
            "required": ["waited_ms", "timed_out", "cancelled", "jobs"],
            "additionalProperties": false
        }),
        annotations: ToolAnnotations {
            read_only_hint: true,
            destructive_hint: false,
            idempotent_hint: true,
            open_world_hint: false,
        },
    }
}

pub async fn execute(args: Value, ctx: ToolContext) -> ToolCallOutcome {
    let job_ids: Vec<String> = match args.get("job_ids") {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::Array(arr)) => {
            let mut ids = Vec::with_capacity(arr.len());
            for item in arr {
                match item.as_str() {
                    Some(s) if !s.trim().is_empty() => ids.push(s.trim().to_string()),
                    _ => return ToolCallOutcome::err("every entry in 'job_ids' must be a non-empty string"),
                }
            }
            ids
        }
        _ => return ToolCallOutcome::err("parameter 'job_ids' must be an array of strings"),
    };

    let wait_all = match args.get("mode") {
        None | Some(Value::Null) => false,
        Some(Value::String(s)) if s == "any" => false,
        Some(Value::String(s)) if s == "all" => true,
        _ => return ToolCallOutcome::err("parameter 'mode' must be 'any' or 'all'"),
    };

    let mut clamped = Vec::new();
    let timeout_ms: u64 = if let Some(v) = args.get("timeout_ms").filter(|v| !v.is_null()) {
        let Some(raw) = v.as_i64() else {
            return ToolCallOutcome::err("parameter 'timeout_ms' must be an integer");
        };
        let applied = raw.clamp(0, MAX_WAIT_MS);
        if applied != raw {
            clamped.push(ClampNote {
                parameter: "timeout_ms".into(),
                requested: raw,
                applied,
            });
        }
        applied as u64
    } else if let Some(v) = args.get("seconds").filter(|v| !v.is_null()) {
        let Some(secs) = v.as_f64().filter(|n| n.is_finite()) else {
            return ToolCallOutcome::err("parameter 'seconds' must be a finite number");
        };
        let raw_ms = (secs * 1000.0).round() as i64;
        let applied = raw_ms.clamp(0, MAX_WAIT_MS);
        if applied != raw_ms {
            clamped.push(ClampNote {
                parameter: "timeout_ms".into(),
                requested: raw_ms,
                applied,
            });
        }
        applied as u64
    } else if job_ids.is_empty() {
        DEFAULT_SLEEP_WAIT_MS
    } else {
        DEFAULT_JOB_WAIT_MS
    };

    let tail_bytes = match clamp_i64(&args, "tail_bytes", 0, MAX_TAIL_BYTES, &mut clamped) {
        Ok(Some(v)) => v as usize,
        Ok(None) => DEFAULT_TAIL_BYTES as usize,
        Err(e) => return ToolCallOutcome::err(e),
    };

    let outcome = ctx
        .jobs
        .wait_jobs(&job_ids, timeout_ms, wait_all, tail_bytes, ctx.cancel.clone())
        .await;

    let summary = if outcome.jobs.is_empty() {
        if outcome.cancelled {
            format!("Wait cancelled after {}ms.", outcome.waited_ms)
        } else {
            format!("Waited {}ms.", outcome.waited_ms)
        }
    } else {
        let mut lines = vec![format!(
            "Waited {}ms (timed_out={}, cancelled={}):",
            outcome.waited_ms, outcome.timed_out, outcome.cancelled
        )];
        for j in &outcome.jobs {
            lines.push(format!(
                "- {} status={} exit_code={:?}",
                j.job_id, j.status, j.exit_code
            ));
        }
        lines.join("\n")
    };

    let out = WaitOutput {
        waited_ms: outcome.waited_ms,
        timed_out: outcome.timed_out,
        cancelled: outcome.cancelled,
        jobs: outcome.jobs,
        clamped,
    };
    ToolCallOutcome::ok(summary, serde_json::to_value(out).unwrap())
}
