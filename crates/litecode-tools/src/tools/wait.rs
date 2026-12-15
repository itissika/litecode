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
        description: "Synchronously block for timeout_ms or until background job(s) exit, returning current job status and log tail.".into(),
        input_schema: json!({
            "type": "object",
            "properties": {
                "job_ids": {
                    "type": "array",
                    "items": { "type": "string", "minLength": 1 },
                    "description": "Optional list of background job_id values returned by exec. If omitted or empty, sleeps for timeout_ms."
                },
                "timeout_ms": {
                    "type": "integer",
                    "description": "Maximum wait time in ms (default: 30000 with job_ids, 1000 for sleep; clamped to 0..=300000)."
                },
                "mode": {
                    "type": "string",
                    "enum": ["any", "all"],
                    "description": "For multiple job_ids: 'any' returns on first exit (default); 'all' waits until all exit or timeout."
                },
                "tail_bytes": {
                    "type": "integer",
                    "description": "Max trailing log bytes per job (default: 8192, clamped to 0..=65536; 0 omits tail)."
                }
            },
            "additionalProperties": false
        }),
        output_schema: Some(json!({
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
        })),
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
    let timeout_ms: u64 = match clamp_i64(&args, "timeout_ms", 0, MAX_WAIT_MS, &mut clamped) {
        Ok(Some(v)) => v as u64,
        Ok(None) if job_ids.is_empty() => DEFAULT_SLEEP_WAIT_MS,
        Ok(None) => DEFAULT_JOB_WAIT_MS,
        Err(e) => return ToolCallOutcome::err(e),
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

