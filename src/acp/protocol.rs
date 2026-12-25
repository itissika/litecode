use serde::{Deserialize, Serialize};
use serde_json::Value;
use ts_rs::TS;

pub const ACP_PROTOCOL_VERSION: u32 = 1;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct AcpConfigOptionValue {
    pub value: String,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct AcpConfigOption {
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub category: Option<String>,
    pub current_value: String,
    #[serde(default)]
    pub options: Vec<AcpConfigOptionValue>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AcpAuthMethod {
    pub id: String,
    pub name: String,
    pub kind: String,
}

#[derive(Debug, Clone, Default)]
pub struct AcpCapabilities {
    pub protocol_version: Option<u64>,
    pub load_session: bool,
    pub resume_session: bool,
    pub prompt_image: bool,
    pub agent_name: Option<String>,
    pub agent_version: Option<String>,
    pub auth_methods: Vec<AcpAuthMethod>,
}

#[derive(Debug, Clone)]
pub struct AcpSessionSetup {
    pub session_id: String,
    pub config_options: Vec<AcpConfigOption>,
    pub uses_legacy_models: bool,
}

#[derive(Debug, Clone)]
pub struct AcpPermissionOption {
    pub option_id: String,
    pub kind: String,
    pub name: String,
}

#[derive(Debug, Clone)]
pub struct AcpPermissionRequest {
    pub session_id: String,
    pub tool_call_id: String,
    pub title: String,
    pub raw_input: Option<Value>,
    pub options: Vec<AcpPermissionOption>,
}

#[derive(Debug, Clone)]
pub enum AcpSessionUpdate {
    AgentMessageChunk(String),
    AgentThoughtChunk(String),
    ToolCall {
        tool_call_id: String,
        title: String,
        kind: Option<String>,
        status: String,
        raw_input: Option<Value>,
    },
    ToolCallUpdate {
        tool_call_id: String,
        title: Option<String>,
        status: Option<String>,
        output: Option<String>,
    },
    ConfigOptionsUpdated(Vec<AcpConfigOption>),
    CurrentModeUpdated(String),
    UsageUpdate {
        input_tokens: u64,
        output_tokens: u64,
        cache_read_tokens: u64,
    },
    Notice(String),
}

pub fn parse_initialize_result(val: &Value) -> AcpCapabilities {
    let caps = val.get("agentCapabilities");
    let session_caps = caps.and_then(|c| c.get("sessionCapabilities"));
    let prompt_caps = caps.and_then(|c| c.get("promptCapabilities"));
    let info = val.get("agentInfo");
    let mut auth_methods = Vec::new();
    if let Some(arr) = val.get("authMethods").and_then(Value::as_array) {
        for m in arr {
            let Some(id) = m.get("id").and_then(Value::as_str) else {
                continue;
            };
            let name = m
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or(id)
                .to_string();
            let kind = m
                .get("type")
                .and_then(Value::as_str)
                .unwrap_or("agent")
                .to_string();
            auth_methods.push(AcpAuthMethod {
                id: id.to_string(),
                name,
                kind,
            });
        }
    }
    AcpCapabilities {
        protocol_version: val.get("protocolVersion").and_then(Value::as_u64),
        load_session: caps
            .and_then(|c| c.get("loadSession"))
            .and_then(Value::as_bool)
            .unwrap_or(false),
        resume_session: session_caps
            .and_then(|s| s.get("resume"))
            .is_some_and(|v| !v.is_null() && v.as_bool() != Some(false)),
        prompt_image: prompt_caps
            .and_then(|p| p.get("image"))
            .and_then(Value::as_bool)
            .unwrap_or(false),
        agent_name: info
            .and_then(|i| i.get("name"))
            .and_then(Value::as_str)
            .map(ToOwned::to_owned),
        agent_version: info
            .and_then(|i| i.get("version"))
            .and_then(Value::as_str)
            .map(ToOwned::to_owned),
        auth_methods,
    }
}

pub fn parse_config_options(val: &Value) -> (Vec<AcpConfigOption>, bool) {
    let mut out = Vec::new();
    if let Some(arr) = val.get("configOptions").and_then(Value::as_array) {
        for item in arr {
            if let Some(opt) = parse_one_config_option(item) {
                out.push(opt);
            }
        }
        return (out, false);
    }

    let mut legacy_models = false;
    if let Some(models) = val.get("models").and_then(Value::as_object) {
        let current = models
            .get("currentModelId")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        let mut opts = Vec::new();
        if let Some(list) = models.get("availableModels").and_then(Value::as_array) {
            for m in list {
                let Some(id) = m.get("modelId").and_then(Value::as_str) else {
                    continue;
                };
                let label = m
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or(id)
                    .to_string();
                let description = m
                    .get("description")
                    .and_then(Value::as_str)
                    .map(ToOwned::to_owned);
                opts.push(AcpConfigOptionValue {
                    value: id.to_string(),
                    label,
                    description,
                });
            }
        }
        if !opts.is_empty() || !current.is_empty() {
            legacy_models = true;
            out.push(AcpConfigOption {
                id: "model".to_string(),
                name: "Model".to_string(),
                category: Some("model".to_string()),
                current_value: current,
                options: opts,
            });
        }
    }

    if let Some(modes) = val.get("modes").and_then(Value::as_object) {
        let current = modes
            .get("currentModeId")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        let mut opts = Vec::new();
        if let Some(list) = modes.get("availableModes").and_then(Value::as_array) {
            for m in list {
                let Some(id) = m.get("id").and_then(Value::as_str) else {
                    continue;
                };
                let label = m
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or(id)
                    .to_string();
                let description = m
                    .get("description")
                    .and_then(Value::as_str)
                    .map(ToOwned::to_owned);
                opts.push(AcpConfigOptionValue {
                    value: id.to_string(),
                    label,
                    description,
                });
            }
        }
        if !opts.is_empty() || !current.is_empty() {
            out.push(AcpConfigOption {
                id: "mode".to_string(),
                name: "Mode".to_string(),
                category: Some("mode".to_string()),
                current_value: current,
                options: opts,
            });
        }
    }

    (out, legacy_models)
}

fn parse_one_config_option(item: &Value) -> Option<AcpConfigOption> {
    if let Some(ty) = item.get("type").and_then(Value::as_str)
        && ty != "select"
    {
        return None;
    }
    let id = item.get("id")?.as_str()?.to_string();
    let name = item
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or(&id)
        .to_string();
    let category = item
        .get("category")
        .and_then(Value::as_str)
        .map(ToOwned::to_owned);
    let current_value = item
        .get("currentValue")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let mut options = Vec::new();
    if let Some(arr) = item.get("options").and_then(Value::as_array) {
        for entry in arr {
            if let Some(group_opts) = entry.get("options").and_then(Value::as_array) {
                for sub in group_opts {
                    if let Some(v) = parse_option_value(sub) {
                        options.push(v);
                    }
                }
            } else if let Some(v) = parse_option_value(entry) {
                options.push(v);
            }
        }
    }
    Some(AcpConfigOption {
        id,
        name,
        category,
        current_value,
        options,
    })
}

fn parse_option_value(entry: &Value) -> Option<AcpConfigOptionValue> {
    let value = entry.get("value")?.as_str()?.to_string();
    let label = entry
        .get("name")
        .or_else(|| entry.get("label"))
        .and_then(Value::as_str)
        .unwrap_or(&value)
        .to_string();
    let description = entry
        .get("description")
        .and_then(Value::as_str)
        .map(ToOwned::to_owned);
    Some(AcpConfigOptionValue {
        value,
        label,
        description,
    })
}

pub fn parse_session_update(params: &Value) -> Option<AcpSessionUpdate> {
    let update = params.get("update").unwrap_or(params);
    let kind = update
        .get("sessionUpdate")
        .or_else(|| update.get("type"))
        .and_then(Value::as_str)?;
    match kind {
        "agent_message_chunk" => {
            let text = extract_text_block(update.get("content"))?;
            Some(AcpSessionUpdate::AgentMessageChunk(text))
        }
        "agent_thought_chunk" => {
            let text = extract_text_block(update.get("content"))?;
            Some(AcpSessionUpdate::AgentThoughtChunk(text))
        }
        "tool_call" => {
            let tool_call_id = update
                .get("toolCallId")
                .and_then(Value::as_str)?
                .to_string();
            let title = update
                .get("title")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .or_else(|| update.get("name").and_then(Value::as_str))
                .unwrap_or("tool")
                .to_string();
            let kind = update
                .get("kind")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned);
            let status = update
                .get("status")
                .and_then(Value::as_str)
                .unwrap_or("pending")
                .to_string();
            let raw_input = update.get("rawInput").cloned();
            Some(AcpSessionUpdate::ToolCall {
                tool_call_id,
                title,
                kind,
                status,
                raw_input,
            })
        }
        "tool_call_update" => {
            let tool_call_id = update
                .get("toolCallId")
                .and_then(Value::as_str)?
                .to_string();
            let title = update
                .get("title")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned);
            let status = update
                .get("status")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned);
            let output = extract_tool_output(update);
            Some(AcpSessionUpdate::ToolCallUpdate {
                tool_call_id,
                title,
                status,
                output,
            })
        }
        "config_option_update" => {
            let (opts, _) = parse_config_options(update);
            Some(AcpSessionUpdate::ConfigOptionsUpdated(opts))
        }
        "current_mode_update" => {
            let mode_id = update
                .get("currentModeId")
                .and_then(Value::as_str)?
                .to_string();
            Some(AcpSessionUpdate::CurrentModeUpdated(mode_id))
        }
        "usage_update" => {
            let input_tokens = update
                .get("used")
                .or_else(|| update.get("inputTokens"))
                .and_then(Value::as_u64)
                .unwrap_or(0);
            let output_tokens = update
                .get("outputTokens")
                .and_then(Value::as_u64)
                .unwrap_or(0);
            let cache_read_tokens = update
                .get("cacheReadTokens")
                .and_then(Value::as_u64)
                .unwrap_or(0);
            Some(AcpSessionUpdate::UsageUpdate {
                input_tokens,
                output_tokens,
                cache_read_tokens,
            })
        }
        "notice" => {
            let title = update
                .get("title")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let desc = update
                .get("description")
                .or_else(|| update.get("message"))
                .or_else(|| update.get("text"))
                .and_then(Value::as_str)
                .unwrap_or_default();
            let text = match (title.is_empty(), desc.is_empty()) {
                (false, false) => format!("{title}: {desc}"),
                (false, true) => title.to_string(),
                (true, false) => desc.to_string(),
                (true, true) => String::new(),
            };
            if text.is_empty() {
                None
            } else {
                Some(AcpSessionUpdate::Notice(text))
            }
        }
        _ => None,
    }
}

pub fn parse_permission_request(params: &Value) -> Option<AcpPermissionRequest> {
    let session_id = params
        .get("sessionId")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let tc = params.get("toolCall");
    let tool_call_id = tc
        .and_then(|t| t.get("toolCallId"))
        .and_then(Value::as_str)
        .unwrap_or("acp-perm")
        .to_string();
    let title = tc
        .and_then(|t| t.get("title"))
        .and_then(Value::as_str)
        .unwrap_or("External CLI permission request")
        .to_string();
    let raw_input = tc.and_then(|t| t.get("rawInput")).cloned();
    let mut options = Vec::new();
    if let Some(arr) = params.get("options").and_then(Value::as_array) {
        for opt in arr {
            let Some(option_id) = opt.get("optionId").and_then(Value::as_str) else {
                continue;
            };
            let kind = opt
                .get("kind")
                .and_then(Value::as_str)
                .unwrap_or("allow_once")
                .to_string();
            let name = opt
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or(option_id)
                .to_string();
            options.push(AcpPermissionOption {
                option_id: option_id.to_string(),
                kind,
                name,
            });
        }
    }
    Some(AcpPermissionRequest {
        session_id,
        tool_call_id,
        title,
        raw_input,
        options,
    })
}

fn extract_text_block(content: Option<&Value>) -> Option<String> {
    let val = content?;
    if let Some(s) = val.as_str() {
        return Some(s.to_string());
    }
    if let Some(text) = val.get("text").and_then(Value::as_str) {
        return Some(text.to_string());
    }
    if let Some(arr) = val.as_array() {
        let joined: Vec<&str> = arr
            .iter()
            .filter_map(|item| item.get("text").and_then(Value::as_str))
            .collect();
        if !joined.is_empty() {
            return Some(joined.join("\n"));
        }
    }
    None
}

fn extract_tool_output(update: &Value) -> Option<String> {
    if let Some(raw_out) = update.get("rawOutput") {
        if let Some(s) = raw_out.as_str() {
            return Some(s.to_string());
        }
        if !raw_out.is_null() {
            return serde_json::to_string_pretty(raw_out).ok();
        }
    }
    let arr = update.get("content").and_then(Value::as_array)?;
    let mut parts = Vec::new();
    for item in arr {
        if let Some(t) = item
            .get("content")
            .and_then(|c| c.get("text"))
            .and_then(Value::as_str)
        {
            parts.push(t.to_string());
        } else if let Some(t) = item.get("text").and_then(Value::as_str) {
            parts.push(t.to_string());
        } else if item.get("type").and_then(Value::as_str) == Some("diff")
            && let Some(path) = item.get("path").and_then(Value::as_str)
        {
            parts.push(format!("diff: {path}"));
        }
    }
    if parts.is_empty() {
        None
    } else {
        Some(parts.join("\n"))
    }
}
