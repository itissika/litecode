//! Settings projection of the capability catalog. This module does not
//! decide visibility; it only maps catalog entries to the wire DTO.

use std::collections::HashMap;

use crate::config::resolved::ResolvedConfig;
use crate::config::schema::{AvailableStatus, AvailableTool, ToolOrigin};
use crate::tool::capability::{Capability, CapabilityKind, capability_catalog};
use crate::tool::project::RejectedTool;
use serde::Serialize;

/// `AvailableTool::origin_scope` values: which layer owns the card.
pub const SCOPE_CORE: &str = "core";
pub const SCOPE_GLOBAL: &str = "global";
pub const SCOPE_WORKSPACE: &str = "workspace";

/// Identity stamped on every workspace-scoped card of the aggregated view.
#[derive(Debug, Clone, Copy)]
pub struct WorkspaceTag<'a> {
    pub workspace_id: &'a str,
    pub workspace_name: &'a str,
}

fn capability_scope(capability: &Capability) -> &'static str {
    match capability.kind {
        CapabilityKind::Core => SCOPE_CORE,
        _ => match capability.origin {
            ToolOrigin::Workspace => SCOPE_WORKSPACE,
            _ => SCOPE_GLOBAL,
        },
    }
}

fn project_capability(capability: &Capability) -> AvailableTool {
    AvailableTool {
        id: capability.id.clone(),
        kind: capability.kind.available_kind(),
        origin: capability.origin,
        overridden: capability.overridden,
        permission_surface: capability.permission_surface,
        scope: capability.scope,
        locked: capability.kind == CapabilityKind::Core,
        members: capability.member_ids().map(str::to_string).collect(),
        label: capability.label.clone(),
        status: None,
        origin_scope: Some(capability_scope(capability).to_string()),
        workspace_id: None,
        workspace_name: None,
    }
}

fn project_catalog(catalog: &crate::tool::capability::CapabilityCatalog) -> Vec<AvailableTool> {
    let mut out: Vec<AvailableTool> = catalog
        .capabilities
        .iter()
        .map(project_capability)
        .collect();
    out.sort_by(|left, right| left.id.cmp(&right.id));
    out
}

/// Settings catalog plus code-admission failures for the same response.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AvailableToolsPayload {
    pub tools: Vec<AvailableTool>,
    pub code_rejections: Vec<RejectedTool>,
    /// Definitions rejected while building the catalog (duplicate ids/members).
    /// Turn assembly logs these and keeps the first owner; settings projects the
    /// same catalog instead of hiding rows.
    pub catalog_errors: Vec<String>,
    /// Invalid custom definitions from both layers. They stay out of the
    /// catalog but must remain visible in Settings.
    pub custom_diagnostics: Vec<crate::config::schema::CustomToolDiagnostic>,
}

pub fn available_tools_payload(
    resolved: &ResolvedConfig,
    statuses: HashMap<String, AvailableStatus>,
) -> AvailableToolsPayload {
    available_tools_payload_in(resolved, statuses, None)
}

/// Same payload, with every workspace-scoped card stamped with `tag`.
pub fn available_tools_payload_in(
    resolved: &ResolvedConfig,
    statuses: HashMap<String, AvailableStatus>,
    tag: Option<WorkspaceTag<'_>>,
) -> AvailableToolsPayload {
    let catalog = capability_catalog(resolved);
    let mut tools = project_catalog(&catalog);
    for tool in &mut tools {
        tool.status = statuses.get(&tool.id).copied();
        if tool.origin_scope.as_deref() == Some(SCOPE_WORKSPACE)
            && let Some(tag) = tag
        {
            tool.workspace_id = Some(tag.workspace_id.to_string());
            tool.workspace_name = Some(tag.workspace_name.to_string());
        }
    }
    AvailableToolsPayload {
        tools,
        code_rejections: code_rejections_for(resolved),
        catalog_errors: catalog.errors,
        custom_diagnostics: custom_tool_diagnostics(resolved),
    }
}

/// Keep only the cards one layer owns (the aggregated view builds one payload
/// per layer and concatenates them).
pub fn retain_scope(payload: &mut AvailableToolsPayload, scope: &str) {
    payload
        .tools
        .retain(|tool| tool.origin_scope.as_deref() == Some(scope));
}

/// Drop the diagnostics of layers this payload does not speak for.
pub fn retain_diagnostic_source(payload: &mut AvailableToolsPayload, source: &str) {
    payload
        .custom_diagnostics
        .retain(|diagnostic| diagnostic.source == source);
}

/// Settings-only code admission.
pub fn code_rejections_for(_resolved: &ResolvedConfig) -> Vec<RejectedTool> {
    Vec::new()
}

/// Custom tool diagnostics (retired; MCP servers supply their own schemas).
pub fn custom_tool_diagnostics(
    _resolved: &ResolvedConfig,
) -> Vec<crate::config::schema::CustomToolDiagnostic> {
    Vec::new()
}

/// A catalog id (or a member name) exists in this workspace.
pub fn is_available(resolved: &ResolvedConfig, tool_id: &str) -> bool {
    let catalog = capability_catalog(resolved);
    catalog.get(tool_id).is_some() || catalog.member_capability_id(tool_id).is_some()
}

pub fn agent_tool_enabled(resolved: &ResolvedConfig, agent_id: &str, tool_id: &str) -> bool {
    let catalog = capability_catalog(resolved);
    let bind_id = catalog
        .member_capability_id(tool_id)
        .map(str::to_string)
        .unwrap_or_else(|| tool_id.to_string());
    resolved
        .agents()
        .get(agent_id)
        .and_then(|profile| profile.tools.get(&bind_id))
        .is_some_and(|binding| binding.enabled)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::WorkspaceState;
    use crate::config::global_db::tools::is_core_tool;
    use crate::config::resolved::resolve_without_catalog;
    use crate::config::schema::GlobalSettings;

    fn resolved() -> ResolvedConfig {
        resolve_without_catalog(GlobalSettings::default(), WorkspaceState::new("/tmp"))
    }

    /// One custom tool plus one MCP server, so the lock test also covers the two
    /// card families that are never core.
    fn resolved_with_custom_and_mcp() -> ResolvedConfig {
        let mut global = GlobalSettings::default();
        global
            .custom_tools
            .push(crate::config::schema::CustomToolDefinition {
                name: "demo_probe".into(),
                description: String::new(),
                schema: crate::config::schema::ToolSchema {
                    schema_type: "object".into(),
                    properties: serde_json::json!({}),
                    required: Vec::new(),
                },
                command: "echo".into(),
                args: Vec::new(),
                timeout: 30,
                rules: Vec::new(),
                suite: None,
            });
        global.mcp_servers.insert(
            "demo".into(),
            crate::config::schema::McpServerDefinition {
                command: "echo".into(),
                ..Default::default()
            },
        );
        resolve_without_catalog(global, WorkspaceState::new("/tmp"))
    }

    /// Settings must not keep its own "core" list: the wire flag is derived from
    /// the same capability kind the runtime selection uses.
    #[test]
    fn available_tools_marks_only_core_capabilities_as_locked() {
        let tools = available_tools_payload(&resolved_with_custom_and_mcp(), HashMap::new()).tools;
        assert!(!tools.is_empty());
        for tool in &tools {
            assert_eq!(
                tool.locked,
                is_core_tool(&tool.id),
                "{}: locked must follow the core tool set",
                tool.id
            );
        }

        let locked = |id: &str| {
            tools
                .iter()
                .find(|tool| tool.id == id)
                .unwrap_or_else(|| panic!("missing card {id}"))
                .locked
        };
        for id in ["mcp_coding", "mcp_mind", "subagent_tools"] {
            assert!(locked(id), "{id} is core and must be locked");
        }
        assert!(!locked("mcp_demo"), "third-party mcp_demo must stay unlocked");
    }

    #[test]
    fn settings_has_builtin_mcp_and_subagent_cards() {
        let tools = available_tools_payload(&resolved(), HashMap::new()).tools;
        let subagent = tools
            .iter()
            .find(|tool| tool.id == "subagent_tools")
            .expect("subagent_tools");
        assert_eq!(subagent.members.len(), 5);
        assert!(tools.iter().any(|tool| tool.id == "mcp_coding"));
        assert!(tools.iter().any(|tool| tool.id == "mcp_mind"));
    }

    #[test]
    fn code_transport_is_not_a_card() {
        let tools = available_tools_payload(&resolved(), HashMap::new()).tools;
        assert!(!tools.iter().any(|tool| tool.id == "run_code"));
    }

    #[test]
    fn status_is_projected_without_changing_the_card_set() {
        let resolved = resolved();
        let statuses = HashMap::from([("mcp_coding".to_string(), AvailableStatus::Ready)]);
        let payload = available_tools_payload(&resolved, statuses);
        let coding = payload
            .tools
            .iter()
            .find(|tool| tool.id == "mcp_coding")
            .expect("mcp_coding card");
        assert_eq!(coding.status, Some(AvailableStatus::Ready));
        assert_eq!(
            payload.tools.len(),
            available_tools_payload(&resolved, HashMap::new()).tools.len()
        );
    }

    #[test]
    fn member_names_resolve_to_their_owning_card() {
        let resolved = resolved();
        assert!(is_available(&resolved, "subagent.launch"));
        let catalog = capability_catalog(&resolved);
        assert_eq!(
            catalog.member_capability_id("subagent.launch"),
            Some("subagent_tools")
        );
    }
}
