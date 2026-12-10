use crate::config::global_db::tools::{core_configurable_tools, optional_builtin_ids};
use crate::config::schema::{PermissionSurface, ToolPreset};

use super::action::PermissionAction;
use super::policy::{BindingPathMode, ToolPolicy};

/// Capabilities whose `All` and `Safe` presets differ.
const PRESET_TOOL_IDS: &[&str] = &["mcp_coding"];

pub fn has_permission_preset(tool_id: &str) -> bool {
    PRESET_TOOL_IDS.contains(&tool_id)
}

pub fn permission_surface(tool_id: &str) -> PermissionSurface {
    if has_permission_preset(tool_id) {
        PermissionSurface::Preset
    } else {
        PermissionSurface::Fixed
    }
}

pub fn binding_for_tool(tool_id: &str, preset: ToolPreset) -> (ToolPolicy, BindingPathMode) {
    match preset {
        ToolPreset::All => (policy_all(tool_id), BindingPathMode::Unrestricted),
        ToolPreset::Safe => (policy_safe(tool_id), BindingPathMode::WorkspaceOnly),
    }
}

pub fn apply_preset_to_tools(preset: ToolPreset) -> Vec<(String, ToolPolicy, BindingPathMode)> {
    let mut out = Vec::new();
    for tool in core_configurable_tools()
        .iter()
        .chain(optional_builtin_ids().iter())
    {
        if !has_permission_preset(tool) {
            continue;
        }
        let (policy, path_mode) = binding_for_tool(tool, preset);
        out.push(((*tool).to_string(), policy, path_mode));
    }
    out
}

fn policy_all(_tool_id: &str) -> ToolPolicy {
    ToolPolicy::allow_all()
}

fn policy_safe(_tool_id: &str) -> ToolPolicy {
    // Under Safe, annotation-driven gating (`evaluate_tool_with_annotations`)
    // auto-allows read-only MCP tools and asks/confirms destructive ones.
    ToolPolicy {
        default: PermissionAction::Ask,
        default_id: super::policy::DEFAULT_RULE_ID.into(),
        rules: vec![],
    }
}
