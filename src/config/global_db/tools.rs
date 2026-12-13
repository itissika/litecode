//! Core capability IDs for the MCP-first kernel.

pub const BOT_TOOL_IDS: &[&str] = &["bot.create", "bot.list", "bot.send"];

pub const BUILTIN_CODING_CAPABILITY_ID: &str = "mcp_coding";
pub const BUILTIN_MIND_CAPABILITY_ID: &str = "mcp_mind";
pub const BUILTIN_RETRIEVAL_CAPABILITY_ID: &str = "mcp_retrieval";

pub fn core_configurable_tools() -> &'static [&'static str] {
    &[BUILTIN_CODING_CAPABILITY_ID]
}

pub fn core_none_tools() -> &'static [&'static str] {
    &[
        BUILTIN_MIND_CAPABILITY_ID,
        BUILTIN_RETRIEVAL_CAPABILITY_ID,
        crate::config::schema::SUBAGENT_CAPABILITY_ID,
    ]
}

pub fn core_tool_ids() -> Vec<String> {
    core_configurable_tools()
        .iter()
        .chain(core_none_tools().iter())
        .map(|s| (*s).to_string())
        .collect()
}

pub fn is_core_tool(id: &str) -> bool {
    core_configurable_tools().contains(&id)
        || core_none_tools().contains(&id)
        || crate::config::schema::SUBAGENT_MEMBER_TOOL_IDS.contains(&id)
        || BOT_TOOL_IDS.contains(&id)
}

pub fn optional_builtin_ids() -> &'static [&'static str] {
    &[]
}

pub fn default_bound_optional_builtins() -> &'static [&'static str] {
    &[]
}

pub fn is_optional_builtin(id: &str) -> bool {
    optional_builtin_ids().contains(&id)
}

pub fn is_reserved_builtin(id: &str) -> bool {
    is_core_tool(id) || is_optional_builtin(id)
}

/// `run_code` belongs solely to the outer code transport.
pub fn non_transport_name_rejection(name: &str) -> Option<&'static str> {
    if name == "run_code" {
        Some("run_code is reserved for the code transport")
    } else {
        None
    }
}

/// MCP tools own their own server namespace (`tools.<server>.<tool>`), so only
/// the outer `run_code` transport name is reserved.
pub fn reserved_command_name_rejection(_name: &str) -> Option<&'static str> {
    None
}

pub fn mcp_catalog_id(server_id: &str) -> String {
    format!("mcp_{server_id}")
}

pub fn is_mcp_catalog_id(id: &str) -> bool {
    id.starts_with("mcp_")
}

pub fn normalize_mcp_tool_name(name: &str) -> Option<String> {
    if name.starts_with("mcp_") {
        Some(name.to_string())
    } else {
        Some(mcp_catalog_id(name))
    }
}
