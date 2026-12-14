use serde::Serialize;
use serde_json::{Value, json};

use crate::mcp::protocol::{ToolAnnotations, ToolCallOutcome, ToolDefinition};
use crate::tools::ToolContext;

#[derive(Serialize)]
struct StopOutput {
    job_id: String,
    stopped: bool,
    already_exited: bool,
    exit_code: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    output_file: Option<String>,
}

pub fn definition() -> ToolDefinition {
    ToolDefinition {
        name: "stop".into(),
        title: "Stop Background Job".into(),
        description: "Terminate a background command job and its entire process tree by job_id.".into(),
        input_schema: json!({
            "type": "object",
            "properties": {
                "job_id": {
                    "type": "string",
                    "minLength": 1,
                    "description": "Background job identifier returned by exec."
                }
            },
            "required": ["job_id"],
            "additionalProperties": false
        }),
        output_schema: Some(json!({
            "type": "object",
            "properties": {
                "job_id": { "type": "string" },
                "stopped": { "type": "boolean" },
                "already_exited": { "type": "boolean" },
                "exit_code": { "type": ["integer", "null"] },
                "output_file": { "type": "string" }
            },
            "required": ["job_id", "stopped", "already_exited", "exit_code"],
            "additionalProperties": false
        })),
        annotations: ToolAnnotations {
            read_only_hint: false,
            destructive_hint: true,
            idempotent_hint: true,
            open_world_hint: false,
        },
    }
}

pub async fn execute(args: Value, ctx: ToolContext) -> ToolCallOutcome {
    let job_id = match args.get("job_id").and_then(Value::as_str) {
        Some(s) if !s.trim().is_empty() => s.trim().to_string(),
        _ => return ToolCallOutcome::err("parameter 'job_id' must be a non-empty string"),
    };

    match ctx.jobs.stop_job(&job_id).await {
        Ok(res) => {
            let summary = if res.stopped {
                format!("Stopped background job {}.", res.job_id)
            } else {
                format!("Background job {} had already exited.", res.job_id)
            };
            let out = StopOutput {
                job_id: res.job_id,
                stopped: res.stopped,
                already_exited: res.already_exited,
                exit_code: res.exit_code,
                output_file: res.output_file,
            };
            ToolCallOutcome::ok(summary, serde_json::to_value(out).unwrap())
        }
        Err(e) => ToolCallOutcome::err(e),
    }
}

