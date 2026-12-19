//! Snapshot barrier over child Session turns.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

use serde_json::Value;
use tokio_util::sync::CancellationToken;

use crate::session::SessionService;
use crate::session::live::LifecycleEvent;
use crate::tool::Tool;
use crate::tool::trait_::ToolExecutionContext;
use crate::types::ToolCallResult;

use super::hub::{SubagentHub, retract_child_turn_events};
use super::jobs::CompletionRef;
use super::status;

pub struct SubagentWaitTool {
    service: Option<Arc<SessionService>>,
    hub: Option<Arc<SubagentHub>>,
    cancel: CancellationToken,
    session_id: Mutex<String>,
}

impl SubagentWaitTool {
    pub fn new(service: Arc<SessionService>) -> Self {
        Self {
            service: Some(service),
            hub: None,
            cancel: CancellationToken::new(),
            session_id: Mutex::new(String::new()),
        }
    }

    pub fn with_hub(mut self, hub: Arc<SubagentHub>) -> Self {
        self.hub = Some(hub);
        self
    }

    pub fn cold() -> Self {
        Self {
            service: None,
            hub: None,
            cancel: CancellationToken::new(),
            session_id: Mutex::new(String::new()),
        }
    }

    fn session_id(&self) -> String {
        self.session_id.lock().unwrap().clone()
    }

    /// `turn/end.cancelled_by` for `turn_id` when it is the child's latest turn end.
    fn latest_cancelled_by(
        &self,
        child_id: &str,
        turn_id: &str,
    ) -> Option<crate::types::StopOrigin> {
        let service = self.service.as_ref()?;
        match service.latest_turn_end(child_id) {
            Ok(Some((tid, _, by))) if tid == turn_id => by,
            _ => None,
        }
    }

    async fn call_wait(&self, input: Value) -> ToolCallResult {
        let Some(service) = self.service.as_ref() else {
            return ToolCallResult::error("subagent.wait requires an active session service");
        };
        let parent = self.session_id();
        if parent.is_empty() {
            return ToolCallResult::error(
                "subagent_wait requires an active session execution context",
            );
        }

        // Subscribe before freezing the running-turn snapshot so no completion
        // can fall between selection and observation.
        let mut lifecycle = service.subscribe_lifecycle();
        let descendants: HashSet<String> = service
            .descendant_session_ids(&parent)
            .into_iter()
            .collect();
        let requested = input
            .get("ids")
            .and_then(Value::as_array)
            .map(|ids| {
                ids.iter()
                    .filter_map(Value::as_str)
                    .filter(|id| !id.is_empty())
                    .map(str::to_string)
                    .collect::<Vec<_>>()
            })
            .filter(|ids| !ids.is_empty());
        let explicit_ids = requested.is_some();
        let ids = requested.unwrap_or_else(|| descendants.iter().cloned().collect());
        let mut selected = HashMap::<String, String>::new();
        let mut completed = Vec::new();
        let mut skipped = Vec::<(String, String)>::new();
        for child_id in ids {
            if !descendants.contains(&child_id) {
                if explicit_ids {
                    skipped.push((child_id, "not a child of this session".into()));
                }
                continue;
            }
            if let Some(progress) = service.cached_progress(&child_id) {
                selected.insert(child_id, progress.turn_id);
                continue;
            }
            if !explicit_ids {
                continue;
            }
            match service.latest_turn_result(&child_id) {
                Ok(Some(result)) => {
                    let cancelled_by = self.latest_cancelled_by(&child_id, &result.turn_id);
                    completed.push(CompletionRef {
                        parent_session_id: parent.clone(),
                        child_session_id: child_id,
                        cancelled: result.reason == "cancelled",
                        turn_id: result.turn_id,
                        cancelled_by,
                    })
                }
                Ok(None) => skipped.push((child_id, "no completed turn".into())),
                Err(error) => skipped.push((child_id, format!("result unavailable: {error}"))),
            }
        }
        if selected.is_empty() && completed.is_empty() {
            let text = status::format_wait_outcome(service, &completed, &skipped);
            let (data, metadata) = status::format_wait_outcome_data(service, &completed, &skipped);
            let mut res = ToolCallResult::ok(text).with_data(data);
            res.metadata = metadata;
            return res;
        }
        let target = selected.len() + completed.len();

        loop {
            if completed.len() >= target {
                completed.truncate(target);
                for item in &completed {
                    if let Some(hub) = &self.hub {
                        hub.consume_child_turn(&parent, &item.child_session_id, &item.turn_id);
                    } else {
                        retract_child_turn_events(
                            service,
                            &parent,
                            &item.child_session_id,
                            &item.turn_id,
                        );
                    }
                }
                let text = status::format_wait_outcome(service, &completed, &skipped);
                let (data, metadata) =
                    status::format_wait_outcome_data(service, &completed, &skipped);
                let mut res = ToolCallResult::ok(text).with_data(data);
                res.metadata = metadata;
                return res;
            }
            tokio::select! {
                _ = self.cancel.cancelled() => {
                    return ToolCallResult::error("subagent_wait cancelled");
                }
                event = lifecycle.recv() => {
                    match event {
                        Ok(LifecycleEvent::TurnFinished { session_id, progress, reason, cancelled_by }) => {
                            if selected.get(&session_id) == Some(&progress.turn_id) {
                                selected.remove(&session_id);
                                completed.push(CompletionRef {
                                    parent_session_id: parent.clone(),
                                    child_session_id: session_id,
                                    turn_id: progress.turn_id,
                                    cancelled: reason.as_deref() == Some("cancelled"),
                                    cancelled_by,
                                });
                            }
                        }
                        Ok(LifecycleEvent::SessionRemoved { session_id, .. }) if selected.contains_key(&session_id) => {
                            return ToolCallResult::error(format!(
                                "subagent '{session_id}' was removed while waiting"
                            ));
                        }
                        Ok(_) => {}
                        Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                            let settled = selected
                                .iter()
                                .filter_map(|(child_id, turn_id)| {
                                    service
                                        .turn_result(child_id, turn_id)
                                        .ok()
                                        .map(|_| (child_id.clone(), turn_id.clone()))
                                })
                                .collect::<Vec<_>>();
                            for (child_id, turn_id) in settled {
                                selected.remove(&child_id);
                                let cancelled_by = self.latest_cancelled_by(&child_id, &turn_id);
                                completed.push(CompletionRef {
                                    parent_session_id: parent.clone(),
                                    child_session_id: child_id,
                                    turn_id,
                                    cancelled: cancelled_by.is_some(),
                                    cancelled_by,
                                });
                            }
                        }
                        Err(tokio::sync::broadcast::error::RecvError::Closed) => {
                            return ToolCallResult::error("session lifecycle stream closed while waiting");
                        }
                    }
                }
            }
        }
    }
}

impl Tool for SubagentWaitTool {
    fn name(&self) -> &str {
        "subagent.wait"
    }

    fn dynamic_code_spec(&self) -> Option<crate::tool::DynamicCodeSpec> {
        Some(crate::tool::DynamicCodeSpec {
            description: "Wait for child subagents to settle and return their summaries.".into(),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "ids": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "Optional child session IDs to wait for (defaults to all running children)."
                    }
                }
            }),
            output_schema: Some(serde_json::json!({
                "type": "object",
                "required": ["settled"],
                "properties": {
                    "settled": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "required": ["id", "reason", "output"],
                            "properties": {
                                "id": { "type": "string" },
                                "reason": { "type": "string" },
                                "output": { "type": "string" },
                                "responsibility": { "type": "string" }
                            },
                            "additionalProperties": false
                        }
                    },
                    "skipped": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "required": ["id", "reason"],
                            "properties": {
                                "id": { "type": "string" },
                                "reason": { "type": "string" }
                            },
                            "additionalProperties": false
                        }
                    }
                },
                "additionalProperties": false
            })),
        })
    }

    fn execute(
        &self,
        input: Value,
        execution: ToolExecutionContext,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = ToolCallResult> + Send + '_>> {
        let tool = SubagentWaitTool {
            service: self.service.clone(),
            hub: self.hub.clone(),
            cancel: execution.cancel,
            session_id: Mutex::new(execution.session_id),
        };
        Box::pin(async move { tool.call_wait(input).await })
    }

    fn call_inner(&self, _input: Value) -> ToolCallResult {
        ToolCallResult::error("subagent_wait must be invoked via execute (async tool path)")
    }

    fn timeout(&self) -> Option<std::time::Duration> {
        None
    }

    fn is_concurrency_safe(&self, _input: &Value) -> bool {
        false
    }


    fn validate_input(&self, input: &Value) -> std::result::Result<(), String> {
        let object = input
            .as_object()
            .ok_or_else(|| crate::tool::expected_type("input", "object", input))?;
        if let Some(key) = object.keys().find(|key| *key != "ids") {
            return Err(format!(
                "unsupported field '{key}'; subagent_wait accepts only ids"
            ));
        }
        if let Some(ids) = input.get("ids") {
            let ids = ids
                .as_array()
                .ok_or_else(|| crate::tool::expected_type("ids", "array", ids))?;
            if ids
                .iter()
                .any(|id| id.as_str().map(|value| value.is_empty()).unwrap_or(true))
            {
                return Err("ids must contain only non-empty strings".into());
            }
        }
        Ok(())
    }
}
