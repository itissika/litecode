use std::collections::{HashMap, HashSet};

use serde_json::{Map, Value, json};

use crate::tools::internal_mind::protocol::{
    ElicitationResponse, ToolAnnotations, ToolCallOutcome, ToolDefinition,
};
use crate::tools::internal_mind::tools::ToolContext;

const OTHER_SENTINEL: &str = "__other__";

#[derive(Debug, Clone)]
struct AskOption {
    id: String,
    label: String,
}

#[derive(Debug, Clone)]
struct AskQuestion {
    id: String,
    prompt: String,
    options: Vec<AskOption>,
    multi_select: bool,
}

#[derive(Debug, Clone, Default)]
struct AskAnswer {
    selected: Vec<String>,
    free_text: Option<String>,
}

pub fn definitions() -> Vec<ToolDefinition> {
    vec![ToolDefinition {
        name: "ask_user".into(),
        title: "Ask User Structured Questions".into(),
        description: "Ask the human one or more structured multiple-choice questions (every question also allows custom free-text input).".into(),
        input_schema: json!({
            "type": "object",
            "properties": {
                "summary": {
                    "type": "string",
                    "description": "Optional context summary displayed above the questions."
                },
                "questions": {
                    "type": "array",
                    "minItems": 1,
                    "items": {
                        "type": "object",
                        "properties": {
                            "id": { "type": "string", "minLength": 1 },
                            "prompt": { "type": "string", "minLength": 1 },
                            "multi_select": { "type": "boolean" },
                            "options": {
                                "type": "array",
                                "minItems": 2,
                                "items": {
                                    "type": "object",
                                    "properties": {
                                        "id": { "type": "string", "minLength": 1 },
                                        "label": { "type": "string", "minLength": 1 }
                                    },
                                    "required": ["id", "label"],
                                    "additionalProperties": false
                                }
                            }
                        },
                        "required": ["id", "prompt", "options"],
                        "additionalProperties": false
                    }
                }
            },
            "required": ["questions"],
            "additionalProperties": false
        }),
        output_schema: json!({
            "type": "object",
            "properties": {
                "outcome": {
                    "type": "string",
                    "enum": ["answered", "skipped", "cancelled", "unsupported", "no_foreground_session"]
                },
                "answers": {
                    "type": "array",
                    "items": {
                        "type": "object",
                        "properties": {
                            "id": { "type": "string" },
                            "selected": { "type": "array", "items": { "type": "string" } },
                            "free_text": { "type": "string" }
                        },
                        "required": ["id", "selected"],
                        "additionalProperties": false
                    }
                },
                "notice": { "type": "string" }
            },
            "required": ["outcome", "answers"],
            "additionalProperties": false
        }),
        annotations: ToolAnnotations {
            read_only_hint: true,
            destructive_hint: false,
            idempotent_hint: false,
            open_world_hint: true,
        },
    }]
}

fn parse_option(opt: &Value, path: &str) -> Result<AskOption, String> {
    let id = opt
        .get("id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| format!("{path}.id must be a non-empty string"))?;
    let label = opt
        .get("label")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| format!("{path}.label must be a non-empty string"))?;
    Ok(AskOption {
        id: id.to_string(),
        label: label.to_string(),
    })
}

fn parse_options(arr: &[Value], path: &str) -> Result<Vec<AskOption>, String> {
    if arr.len() < 2 {
        return Err(format!("{path} must contain at least 2 choices"));
    }
    let mut ids = HashSet::new();
    let mut out = Vec::with_capacity(arr.len());
    for (i, opt) in arr.iter().enumerate() {
        let parsed = parse_option(opt, &format!("{path}[{i}]"))?;
        if !ids.insert(parsed.id.clone()) {
            return Err(format!("{path}[{i}].id `{}` is duplicated", parsed.id));
        }
        out.push(parsed);
    }
    Ok(out)
}

fn parse_questions(input: &Value) -> Result<Vec<AskQuestion>, String> {
    let arr = input
        .get("questions")
        .and_then(Value::as_array)
        .ok_or_else(|| "questions is required and must be a non-empty array".to_string())?;
    if arr.is_empty() {
        return Err("questions must contain at least 1 question".into());
    }
    let mut qids = HashSet::new();
    let mut out = Vec::with_capacity(arr.len());
    for (i, q) in arr.iter().enumerate() {
        let id = q
            .get("id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| format!("questions[{i}].id must be a non-empty string"))?;
        if !qids.insert(id.to_string()) {
            return Err(format!("questions[{i}].id `{id}` is duplicated"));
        }
        let prompt = q
            .get("prompt")
            .or_else(|| q.get("question"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| format!("questions[{i}].prompt must be a non-empty string"))?;
        let options_arr = q
            .get("options")
            .and_then(Value::as_array)
            .ok_or_else(|| format!("questions[{i}].options is required"))?;
        let options = parse_options(options_arr, &format!("questions[{i}].options"))?;
        let multi_select = q
            .get("multi_select")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        out.push(AskQuestion {
            id: id.to_string(),
            prompt: prompt.to_string(),
            options,
            multi_select,
        });
    }
    Ok(out)
}

fn build_elicitation_message(summary: &str, questions: &[AskQuestion]) -> String {
    let mut lines = Vec::new();
    if !summary.is_empty() {
        lines.push(summary.to_string());
        lines.push(String::new());
    }
    for (idx, q) in questions.iter().enumerate() {
        let mode = if q.multi_select {
            "multi-select"
        } else {
            "single-select"
        };
        lines.push(format!("{}. [{}] {} ({mode})", idx + 1, q.id, q.prompt));
        for opt in &q.options {
            lines.push(format!("   - {} ({})", opt.label, opt.id));
        }
    }
    lines.join("\n")
}

/// Standard MCP 2025-06-18 flat primitive schema for elicitation/create.
fn build_elicitation_schema(questions: &[AskQuestion]) -> Value {
    let mut props = Map::new();
    for q in questions {
        if q.multi_select {
            for opt in &q.options {
                let field = format!("{}__{}", q.id, opt.id);
                props.insert(
                    field,
                    json!({
                        "type": "boolean",
                        "title": format!("{}: {}", q.prompt, opt.label),
                        "default": false
                    }),
                );
            }
        } else {
            let mut enum_vals: Vec<Value> = q
                .options
                .iter()
                .map(|o| Value::String(o.id.clone()))
                .collect();
            enum_vals.push(Value::String(OTHER_SENTINEL.into()));
            let mut enum_names: Vec<Value> = q
                .options
                .iter()
                .map(|o| Value::String(o.label.clone()))
                .collect();
            enum_names.push(Value::String("Other (custom free text)".into()));
            props.insert(
                q.id.clone(),
                json!({
                    "type": "string",
                    "title": q.prompt,
                    "enum": enum_vals,
                    "enumNames": enum_names
                }),
            );
        }
        props.insert(
            format!("{}__free_text", q.id),
            json!({
                "type": "string",
                "title": format!("{} (custom free text)", q.prompt),
                "description": "Optional custom response or additional context."
            }),
        );
    }
    json!({
        "type": "object",
        "properties": props
    })
}

fn extract_answers(questions: &[AskQuestion], content: &Value) -> HashMap<String, AskAnswer> {
    let mut out = HashMap::new();
    let structured_answers = content.get("answers").and_then(Value::as_object);

    for q in questions {
        let mut ans = AskAnswer::default();

        if let Some(map) = structured_answers
            && let Some(entry) = map.get(&q.id).and_then(Value::as_object)
        {
            if let Some(arr) = entry.get("selected").and_then(Value::as_array) {
                for v in arr {
                    if let Some(s) = v.as_str().map(str::trim).filter(|s| !s.is_empty()) {
                        ans.selected.push(s.to_string());
                    }
                }
            }
            ans.free_text = entry
                .get("free_text")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string);
            out.insert(q.id.clone(), ans);
            continue;
        }

        if q.multi_select {
            if let Some(arr) = content.get(&q.id).and_then(Value::as_array) {
                for v in arr {
                    if let Some(s) = v.as_str().map(str::trim).filter(|s| !s.is_empty())
                        && s != OTHER_SENTINEL
                    {
                        ans.selected.push(s.to_string());
                    }
                }
            } else {
                for opt in &q.options {
                    let key = format!("{}__{}", q.id, opt.id);
                    if content.get(&key).and_then(Value::as_bool) == Some(true) {
                        ans.selected.push(opt.id.clone());
                    }
                }
            }
        } else if let Some(val) = content.get(&q.id) {
            if let Some(s) = val.as_str().map(str::trim).filter(|s| !s.is_empty()) {
                if s != OTHER_SENTINEL {
                    ans.selected.push(s.to_string());
                }
            } else if let Some(arr) = val.as_array() {
                for v in arr {
                    if let Some(s) = v.as_str().map(str::trim).filter(|s| !s.is_empty())
                        && s != OTHER_SENTINEL
                    {
                        ans.selected.push(s.to_string());
                    }
                }
            }
        }

        let ft_key = format!("{}__free_text", q.id);
        ans.free_text = content
            .get(&ft_key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);

        out.insert(q.id.clone(), ans);
    }

    out
}

fn format_answers(questions: &[AskQuestion], answers: &HashMap<String, AskAnswer>) -> String {
    let mut lines = Vec::new();
    for q in questions {
        let Some(ans) = answers.get(&q.id) else {
            lines.push(format!("[{}] (no answer)", q.id));
            continue;
        };
        if ans.selected.is_empty() {
            if ans.free_text.is_some() {
                lines.push(format!(
                    "[{}] selected: (none) — answered via custom free text",
                    q.id
                ));
            } else {
                lines.push(format!("[{}] selected: (none)", q.id));
            }
        } else {
            let labels: Vec<String> = ans
                .selected
                .iter()
                .map(|id| {
                    q.options
                        .iter()
                        .find(|o| o.id == *id)
                        .map(|o| format!("{} ({})", o.label, o.id))
                        .unwrap_or_else(|| id.clone())
                })
                .collect();
            lines.push(format!("[{}] selected: {}", q.id, labels.join(", ")));
            lines.push(format!(
                "[{}] selected_ids: {}",
                q.id,
                ans.selected.join(",")
            ));
        }
        if let Some(text) = ans.free_text.as_deref() {
            lines.push(format!("[{}] free_text: {text}", q.id));
        }
    }
    if lines.is_empty() {
        "User submitted with no answers.".to_string()
    } else {
        lines.join("\n")
    }
}

pub async fn run_ask_user(args: Value, ctx: ToolContext) -> ToolCallOutcome {
    let questions = match parse_questions(&args) {
        Ok(q) => q,
        Err(e) => return ToolCallOutcome::err(e),
    };
    let summary = args
        .get("summary")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");

    let message = build_elicitation_message(summary, &questions);
    let schema = build_elicitation_schema(&questions);

    // No hard timeout: humans may take minutes to answer; notifications/cancelled aborts cleanly.
    match ctx.client.elicit(message, schema, ctx.active_session_id.as_deref(), &ctx.cancel, None).await {
        ElicitationResponse::Aborted => ToolCallOutcome::err("ask_user aborted (cancelled)"),
        ElicitationResponse::Unsupported => {
            let notice = "Client does not support MCP elicitation; ask the user directly in your next message.".to_string();
            ToolCallOutcome::ok(
                notice.clone(),
                json!({
                    "outcome": "unsupported",
                    "answers": [],
                    "notice": notice,
                }),
            )
        }
        ElicitationResponse::Declined => {
            let notice = "User skipped the question(s) (no answer).".to_string();
            ToolCallOutcome::ok(
                notice.clone(),
                json!({
                    "outcome": "skipped",
                    "answers": [],
                    "notice": notice,
                }),
            )
        }
        ElicitationResponse::Cancelled => {
            let notice = "User cancelled the question prompt.".to_string();
            ToolCallOutcome::ok(
                notice.clone(),
                json!({
                    "outcome": "cancelled",
                    "answers": [],
                    "notice": notice,
                }),
            )
        }
        ElicitationResponse::Error(err) => {
            let notice = format!("User did not answer (no foreground session: {err}).");
            ToolCallOutcome::ok(
                notice.clone(),
                json!({
                    "outcome": "no_foreground_session",
                    "answers": [],
                    "notice": notice,
                }),
            )
        }
        ElicitationResponse::Accepted(content) => {
            let parsed = extract_answers(&questions, &content);
            let text = format_answers(&questions, &parsed);
            let answers: Vec<Value> = questions
                .iter()
                .map(|q| {
                    let ans = parsed.get(&q.id);
                    let mut entry = Map::new();
                    entry.insert("id".into(), Value::String(q.id.clone()));
                    entry.insert(
                        "selected".into(),
                        Value::Array(
                            ans.map(|a| {
                                a.selected
                                    .iter()
                                    .map(|s| Value::String(s.clone()))
                                    .collect()
                            })
                            .unwrap_or_default(),
                        ),
                    );
                    if let Some(ft) = ans.and_then(|a| a.free_text.as_deref()) {
                        entry.insert("free_text".into(), Value::String(ft.to_string()));
                    }
                    Value::Object(entry)
                })
                .collect();
            ToolCallOutcome::ok(
                text,
                json!({
                    "outcome": "answered",
                    "answers": answers,
                }),
            )
        }
    }
}
