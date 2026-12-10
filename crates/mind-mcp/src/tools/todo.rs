use serde_json::{Value, json};

use crate::mcp::protocol::{ToolAnnotations, ToolCallOutcome, ToolDefinition};
use crate::mcp::resources::URI_TODO_CURRENT;
use crate::state::{TodoItem, TodoStatus};
use crate::tools::ToolContext;

pub fn definitions() -> Vec<ToolDefinition> {
    vec![ToolDefinition {
        name: "todo_write".into(),
        title: "Write Session Todo List".into(),
        description: "Replace the current session's task checklist. Auto-clears when all items are completed, and pushes updates to mind://todo/current subscribers.".into(),
        input_schema: json!({
            "type": "object",
            "properties": {
                "todos": {
                    "type": "array",
                    "items": {
                        "type": "object",
                        "properties": {
                            "content": { "type": "string", "minLength": 1 },
                            "status": {
                                "type": "string",
                                "enum": ["pending", "in_progress", "completed"]
                            },
                            "priority": { "type": "string" }
                        },
                        "required": ["content", "status"],
                        "additionalProperties": false
                    }
                }
            },
            "required": ["todos"],
            "additionalProperties": false
        }),
        output_schema: json!({
            "type": "object",
            "properties": {
                "total": { "type": "integer", "minimum": 0 },
                "pending": { "type": "integer", "minimum": 0 },
                "in_progress": { "type": "integer", "minimum": 0 },
                "completed": { "type": "integer", "minimum": 0 },
                "cleared": { "type": "boolean" }
            },
            "required": ["total", "pending", "in_progress", "completed", "cleared"]
        }),
        annotations: ToolAnnotations {
            read_only_hint: false,
            destructive_hint: false,
            idempotent_hint: true,
            open_world_hint: false,
        },
    }]
}

pub async fn run_write(args: Value, ctx: ToolContext) -> ToolCallOutcome {
    let Some(items) = args.get("todos").and_then(Value::as_array) else {
        return ToolCallOutcome::err("'todos' is required and must be an array");
    };

    let mut todos = Vec::with_capacity(items.len());
    for (i, item) in items.iter().enumerate() {
        let Some(content) = item.get("content").and_then(Value::as_str) else {
            return ToolCallOutcome::err(format!("todos[{i}].content must be a string"));
        };
        if content.trim().is_empty() {
            return ToolCallOutcome::err(format!("todos[{i}].content must be a non-empty string"));
        }
        let Some(status_raw) = item.get("status").and_then(Value::as_str) else {
            return ToolCallOutcome::err(format!("todos[{i}].status must be a string"));
        };
        let status = match status_raw {
            "pending" => TodoStatus::Pending,
            "in_progress" => TodoStatus::InProgress,
            "completed" => TodoStatus::Completed,
            other => {
                return ToolCallOutcome::err(format!(
                    "todos[{i}].status `{other}` must be one of: pending, in_progress, completed"
                ));
            }
        };
        let priority = item
            .get("priority")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        todos.push(TodoItem {
            id: format!("t{}", i + 1),
            content: content.to_string(),
            status,
            priority,
        });
    }

    let pending = todos
        .iter()
        .filter(|t| t.status == TodoStatus::Pending)
        .count();
    let in_progress = todos
        .iter()
        .filter(|t| t.status == TodoStatus::InProgress)
        .count();
    let completed = todos
        .iter()
        .filter(|t| t.status == TodoStatus::Completed)
        .count();

    let committed = match ctx
        .store
        .update(&ctx.workspace_root, &ctx.state_session_id, |state| {
            state.todos = todos.clone();
            state.normalize_todos();
            state.todos.clone()
        }) {
        Ok((_, committed)) => committed,
        Err(e) => return ToolCallOutcome::err(format!("failed to persist todos: {e}")),
    };

    ctx.notifier.notify_updated(URI_TODO_CURRENT);

    let cleared = committed.is_empty() && completed > 0;
    let data = json!({
        "total": todos.len(),
        "pending": pending,
        "in_progress": in_progress,
        "completed": completed,
        "cleared": cleared,
    });
    let text = if cleared {
        format!("OK. All {completed} todos completed; task list cleared.")
    } else {
        format!("OK. Status — pending: {pending}, in_progress: {in_progress}, completed: {completed}")
    };
    ToolCallOutcome::ok(text, data)
}
