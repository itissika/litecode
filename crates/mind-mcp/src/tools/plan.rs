use std::path::Path;
use std::time::Duration;

use petname::{Generator, Petnames};
use serde_json::{Value, json};

use crate::mcp::protocol::{
    ElicitationResponse, ToolAnnotations, ToolCallOutcome, ToolDefinition,
};
use crate::state::{PlanRef, plan_content_revision};
use crate::tools::ToolContext;

const PLAN_STUB: &str = "# Plan\n";

pub fn definitions() -> Vec<ToolDefinition> {
    vec![
        ToolDefinition {
            name: "plan_create".into(),
            title: "Create Workspace Plan".into(),
            description: "Request user approval (via MCP elicitation/create) and atomically create a workspace plan markdown file under .litecode/plan/<slug>.md, updating mind://plan/active.".into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "summary": {
                        "type": "string",
                        "minLength": 1,
                        "description": "Concise summary of the plan to propose to the user."
                    }
                },
                "required": ["summary"],
                "additionalProperties": false
            }),
            output_schema: json!({
                "type": "object",
                "properties": {
                    "approved": { "type": "boolean" },
                    "plan_path": { "type": "string" },
                    "revision": { "type": "string" },
                    "opinion": { "type": "string" },
                    "fallback": { "type": "string" }
                },
                "required": ["approved"]
            }),
            annotations: ToolAnnotations {
                read_only_hint: false,
                destructive_hint: false,
                idempotent_hint: false,
                open_world_hint: true,
            },
        },
        ToolDefinition {
            name: "plan_finish".into(),
            title: "Finish Active Plan".into(),
            description: "Clear the active workspace plan pointer and notify mind://plan/active subscribers.".into(),
            input_schema: json!({
                "type": "object",
                "properties": {},
                "additionalProperties": false
            }),
            output_schema: json!({
                "type": "object",
                "properties": {
                    "cleared": { "type": "boolean" }
                },
                "required": ["cleared"]
            }),
            annotations: ToolAnnotations {
                read_only_hint: false,
                destructive_hint: false,
                idempotent_hint: true,
                open_world_hint: false,
            },
        },
    ]
}

fn generate_slug(plan_root: &Path) -> String {
    let petnames = Petnames::default();
    for _ in 0..16 {
        let slug = petnames.generate_one(2, "-").unwrap_or_default();
        if !slug.is_empty() && !plan_root.join(format!("{slug}.md")).exists() {
            return slug;
        }
    }
    format!(
        "{}-{}",
        petnames
            .generate_one(2, "-")
            .unwrap_or_else(|| "plan".into()),
        ulid::Ulid::new()
    )
}

pub async fn run_create(args: Value, ctx: ToolContext) -> ToolCallOutcome {
    let Some(summary) = args
        .get("summary")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return ToolCallOutcome::err("'summary' must be a non-empty string");
    };

    let schema = json!({
        "type": "object",
        "properties": {
            "approved": {
                "type": "boolean",
                "title": "Approve plan creation",
                "description": "Allow creating a workspace plan file for this summary.",
                "default": true
            },
            "opinion": {
                "type": "string",
                "title": "Opinion (optional)",
                "description": "Optional guidance or feedback for the agent."
            }
        },
        "required": ["approved"]
    });
    let message = format!("Approve creating a plan?\n\nSummary: {summary}");

    let mut opinion: Option<String> = None;
    let mut fallback: Option<&'static str> = None;

    match ctx
        .client
        .elicit(message, schema, ctx.active_session_id.as_deref(), &ctx.cancel, Some(Duration::from_secs(300)))
        .await
    {
        ElicitationResponse::Aborted => {
            return ToolCallOutcome::err("plan_create aborted (cancelled)");
        }
        ElicitationResponse::Declined | ElicitationResponse::Cancelled => {
            return ToolCallOutcome::ok(
                "Plan create rejected by the user. No plan file was created.",
                json!({ "approved": false }),
            );
        }
        ElicitationResponse::Accepted(content) => {
            opinion = content
                .get("opinion")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string);
            let approved = content
                .get("approved")
                .and_then(Value::as_bool)
                .unwrap_or(true);
            if !approved {
                let mut msg =
                    "Plan create rejected by the user. No plan file was created.".to_string();
                let mut data = serde_json::Map::new();
                data.insert("approved".into(), Value::Bool(false));
                if let Some(op) = opinion.as_deref() {
                    msg.push_str("\nUser opinion: ");
                    msg.push_str(op);
                    data.insert("opinion".into(), Value::String(op.to_string()));
                }
                return ToolCallOutcome::ok(msg, Value::Object(data));
            }
        }
        ElicitationResponse::Unsupported => {
            fallback = Some("no_elicitation");
        }
        ElicitationResponse::Error(err) => {
            return ToolCallOutcome::err(format!("plan_create elicitation failed: {err}"));
        }
    }

    let plan_root = ctx.workspace_root.join(".litecode").join("plan");
    if let Err(e) = std::fs::create_dir_all(&plan_root) {
        return ToolCallOutcome::err(format!("failed to create plan directory: {e}"));
    }

    let slug = generate_slug(&plan_root);
    let relative = format!(".litecode/plan/{slug}.md");
    let file_path = plan_root.join(format!("{slug}.md"));
    let tmp_path = plan_root.join(format!(".{slug}.md.tmp"));

    if let Err(e) = std::fs::write(&tmp_path, PLAN_STUB) {
        return ToolCallOutcome::err(format!("failed to stage plan file: {e}"));
    }
    let revision = plan_content_revision(PLAN_STUB.as_bytes());
    let plan_ref = PlanRef::with_revision(&slug, Some(revision.clone()));

    if let Err(e) = ctx
        .store
        .update(&ctx.workspace_root, &ctx.state_session_id, |state| {
            state.active_plan = Some(plan_ref);
        })
    {
        let _ = std::fs::remove_file(&tmp_path);
        return ToolCallOutcome::err(format!("failed to persist active plan: {e}"));
    }

    if let Err(e) = std::fs::rename(&tmp_path, &file_path) {
        let _ = ctx
            .store
            .update(&ctx.workspace_root, &ctx.state_session_id, |state| {
                state.active_plan = None;
            });
        let _ = std::fs::remove_file(&tmp_path);
        return ToolCallOutcome::err(format!("failed to commit plan file: {e}"));
    }

    ctx.notifier.notify_session_updated(&ctx.state_session_id, "plan");

    let mut out = if fallback.is_some() {
        format!(
            "Created plan at {relative} (client lacks elicitation capability; proceeding without interactive approval). The file contains only `# Plan`. Replace that heading with the full plan body, then present it and ask the user to confirm before implementing."
        )
    } else {
        format!(
            "Created plan at {relative}\nUser approved. The file contains only `# Plan`. Replace that heading with the full plan body, then present it and ask the user to confirm before implementing."
        )
    };
    let mut data = serde_json::Map::new();
    data.insert("approved".into(), Value::Bool(true));
    data.insert("plan_path".into(), Value::String(relative));
    data.insert("revision".into(), Value::String(revision));
    if let Some(op) = opinion.as_deref() {
        out.push_str("\nUser opinion: ");
        out.push_str(op);
        data.insert("opinion".into(), Value::String(op.to_string()));
    }
    if let Some(fb) = fallback {
        data.insert("fallback".into(), Value::String(fb.to_string()));
    }
    ToolCallOutcome::ok(out, Value::Object(data))
}

pub async fn run_finish(_args: Value, ctx: ToolContext) -> ToolCallOutcome {
    if let Err(e) = ctx
        .store
        .update(&ctx.workspace_root, &ctx.state_session_id, |state| {
            state.active_plan = None;
        })
    {
        return ToolCallOutcome::err(format!("failed to clear active plan: {e}"));
    }
    ctx.notifier.notify_session_updated(&ctx.state_session_id, "plan");
    ToolCallOutcome::ok("Active plan cleared.", json!({ "cleared": true }))
}
