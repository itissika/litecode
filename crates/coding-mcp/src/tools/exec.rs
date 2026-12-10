use serde::Serialize;
use serde_json::{Value, json};

use crate::fs_util::{display_path, resolve_path};
use crate::jobs::ExecOutcome;
use crate::mcp::protocol::{
    ElicitationDecision, ToolAnnotations, ToolCallOutcome, ToolDefinition,
};
use crate::mcp::server::Policy;
use crate::safety;
use crate::tools::{ClampNote, ToolContext, clamp_i64};

pub const MIN_TIMEOUT_MS: i64 = 100;
pub const MAX_TIMEOUT_MS: i64 = 300_000;
pub const DEFAULT_TIMEOUT_MS: u64 = 60_000;

#[derive(Serialize)]
struct ExecOutput {
    status: &'static str,
    exit_code: Option<i32>,
    output: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    job_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    output_file: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    clamped: Vec<ClampNote>,
}

pub fn definition() -> ToolDefinition {
    ToolDefinition {
        name: "exec".into(),
        title: "Execute Shell Command".into(),
        description: "Run a stateless non-interactive shell command (stdin is /dev/null). Waits up to timeout_ms (default 60s), automatically promoting long-running commands to background and returning job_id + output_file.".into(),
        input_schema: json!({
            "type": "object",
            "properties": {
                "cmd": {
                    "type": "string",
                    "minLength": 1,
                    "description": "Shell command to execute."
                },
                "workdir": {
                    "type": "string",
                    "description": "Working directory (default: workspace root)."
                },
                "timeout_ms": {
                    "type": "integer",
                    "minimum": MIN_TIMEOUT_MS,
                    "maximum": MAX_TIMEOUT_MS,
                    "description": "Foreground wait timeout in milliseconds before auto-promoting to background (default: 60000)."
                },
                "background": {
                    "type": "boolean",
                    "description": "Start directly in background after a 250ms initial output capture (default: false)."
                }
            },
            "required": ["cmd"],
            "additionalProperties": false
        }),
        output_schema: json!({
            "type": "object",
            "properties": {
                "status": { "type": "string", "enum": ["exited", "running"] },
                "exit_code": { "type": ["integer", "null"] },
                "output": { "type": "string" },
                "job_id": { "type": "string" },
                "output_file": { "type": "string" },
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
            "required": ["status", "exit_code", "output"],
            "additionalProperties": false
        }),
        annotations: ToolAnnotations {
            read_only_hint: false,
            destructive_hint: true,
            idempotent_hint: false,
            open_world_hint: true,
        },
    }
}

pub async fn execute(args: Value, ctx: ToolContext) -> ToolCallOutcome {
    let cmd = match args.get("cmd").and_then(Value::as_str) {
        Some(s) if !s.trim().is_empty() => s.trim().to_string(),
        _ => return ToolCallOutcome::err("parameter 'cmd' must be a non-empty string"),
    };
    let background = match args.get("background") {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        _ => return ToolCallOutcome::err("parameter 'background' must be a boolean"),
    };
    let mut clamped = Vec::new();
    let timeout_ms = match clamp_i64(&args, "timeout_ms", MIN_TIMEOUT_MS, MAX_TIMEOUT_MS, &mut clamped) {
        Ok(Some(v)) => v as u64,
        Ok(None) => DEFAULT_TIMEOUT_MS,
        Err(e) => return ToolCallOutcome::err(e),
    };

    let cwd = match args.get("workdir") {
        None | Some(Value::Null) => ctx.workspace_root.clone(),
        Some(Value::String(s)) if s.trim().is_empty() => ctx.workspace_root.clone(),
        Some(Value::String(s)) => match resolve_path(&ctx.workspace_root, s) {
            Ok(p) => p,
            Err(e) => return ToolCallOutcome::err(e),
        },
        _ => return ToolCallOutcome::err("parameter 'workdir' must be a string"),
    };
    if !cwd.exists() {
        return ToolCallOutcome::err(format!("workdir does not exist: {}", cwd.display()));
    }
    if !cwd.is_dir() {
        return ToolCallOutcome::err(format!("workdir is not a directory: {}", cwd.display()));
    }

    if ctx.policy == Policy::Safe && !safety::is_readonly_command(&cmd) {
        let shown_dir = display_path(&ctx.workspace_root, &cwd);
        match ctx
            .client
            .elicit_command_approval(&cmd, &shown_dir, ctx.session_id.as_deref(), &ctx.cancel)
            .await
        {
            ElicitationDecision::Accepted => {}
            ElicitationDecision::Declined => {
                return ToolCallOutcome::err("command execution declined by user");
            }
            ElicitationDecision::Unsupported => {
                return ToolCallOutcome::err(
                    "command requires confirmation under --policy=safe, but client does not support elicitation",
                );
            }
        }
    }

    match ctx
        .jobs
        .run_command(
            &cmd,
            &cwd,
            timeout_ms,
            background,
            ctx.session_id.clone(),
            ctx.cancel.clone(),
        )
        .await
    {
        Ok(ExecOutcome::Exited { exit_code, output }) => {
            let summary = format!(
                "exit_code: {}\n{}",
                exit_code
                    .map(|c| c.to_string())
                    .unwrap_or_else(|| "null".into()),
                output
            );
            let out = ExecOutput {
                status: "exited",
                exit_code,
                output,
                job_id: None,
                output_file: None,
                clamped,
            };
            ToolCallOutcome::ok(summary.trim_end_matches('\n'), serde_json::to_value(out).unwrap())
        }
        Ok(ExecOutcome::Running {
            job_id,
            output_file,
            output,
        }) => {
            let summary = format!(
                "Command promoted to background (job_id: {job_id}, output_file: {output_file}).\n{output}"
            );
            let out = ExecOutput {
                status: "running",
                exit_code: None,
                output,
                job_id: Some(job_id),
                output_file: Some(output_file),
                clamped,
            };
            ToolCallOutcome::ok(summary.trim_end_matches('\n'), serde_json::to_value(out).unwrap())
        }
        Ok(ExecOutcome::Cancelled) => ToolCallOutcome::err("exec cancelled"),
        Err(e) => ToolCallOutcome::err(e),
    }
}
