use std::collections::HashMap;
use std::sync::Arc;

use serde_json::Value;

use crate::config::global_db::tools::core_none_tools;
use crate::config::resolved::ResolvedConfig;
use crate::config::schema::{AgentProfile, AgentRole, AgentToolBinding, ToolPreset};
use crate::permission::action::PermissionAction;
use crate::permission::policy::{BindingPathMode, ToolPolicy};

use super::evaluate::{EvalResult, evaluate};
use super::floor::check_floor;
use super::matchers::MatchContext;

/// Static permission view for a turn (primary allows Ask; subagent is allow/deny only).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PermissionView {
    Primary,
    Subagent,
}

#[derive(Debug, Clone)]
pub struct PermissionEngine {
    resolved: ResolvedConfig,
    agent_id: String,
    /// Effective body resolved for this turn. Bot sessions pass the record
    /// body here; normal sessions fall back to `resolved.agents()`.
    profile: Option<AgentProfile>,
    view: PermissionView,
    /// Member name → capability id, built once instead of rebuilding the
    /// catalog for every `binding()` lookup during a tool call.
    member_owner: Arc<HashMap<String, String>>,
}

impl PermissionEngine {
    pub fn resolver(resolved: ResolvedConfig, agent_id: impl Into<String>, depth: u32) -> Self {
        Self::resolver_with_profile(resolved, agent_id, None, depth)
    }

    /// Build from an already-resolved body so bot records share the same
    /// permission path as settings profiles.
    pub fn resolver_with_profile(
        resolved: ResolvedConfig,
        agent_id: impl Into<String>,
        profile: Option<AgentProfile>,
        depth: u32,
    ) -> Self {
        let agent_id = agent_id.into();
        let role = profile
            .as_ref()
            .or_else(|| resolved.agents().get(&agent_id))
            .map(|p| p.role)
            .unwrap_or(AgentRole::Primary);
        let view = if depth > 0 || role == AgentRole::Subagent {
            PermissionView::Subagent
        } else {
            PermissionView::Primary
        };
        let member_owner =
            Arc::new(crate::tool::capability::capability_catalog(&resolved).member_owner);
        Self {
            resolved,
            agent_id,
            profile,
            view,
            member_owner,
        }
    }

    pub fn agent_id(&self) -> &str {
        &self.agent_id
    }

    pub fn view(&self) -> PermissionView {
        self.view
    }

    pub fn is_subagent_view(&self) -> bool {
        self.view == PermissionView::Subagent
    }

    /// Workspace this turn's policy belongs to (runtime-grant namespace).
    pub fn workspace_root(&self) -> &std::path::Path {
        self.resolved.workspace_root()
    }

    pub fn binding(&self, tool_name: &str) -> Option<&AgentToolBinding> {
        let profile = self
            .profile
            .as_ref()
            .or_else(|| self.resolved.agents().get(&self.agent_id))?;
        let bind_name = self
            .member_owner
            .get(tool_name)
            .map(String::as_str)
            .unwrap_or(tool_name);
        if let Some(binding) = profile.tools.get(bind_name) {
            return Some(binding);
        }
        if let Some((server_id, _)) = tool_name.split_once('.') {
            let mcp_id = crate::config::global_db::tools::mcp_catalog_id(server_id);
            if let Some(binding) = profile.tools.get(&mcp_id) {
                return Some(binding);
            }
        }
        None
    }

    pub fn path_mode(&self, tool_name: &str) -> BindingPathMode {
        self.effective_policy(tool_name).1
    }

    pub fn evaluate_tool(
        &self,
        tool_name: &str,
        args: &Value,
        workspace_root: &std::path::Path,
    ) -> EvalResult {
        self.evaluate_tool_with_annotations(tool_name, args, workspace_root, None)
    }

    /// Annotation-driven generic gate for MCP and kernel tools.
    pub fn evaluate_tool_with_annotations(
        &self,
        tool_name: &str,
        args: &Value,
        workspace_root: &std::path::Path,
        annotations: Option<&crate::mcp::McpToolAnnotations>,
    ) -> EvalResult {
        let is_core_none = core_none_tools().contains(&tool_name)
            || self
                .member_owner
                .get(tool_name)
                .is_some_and(|cap| core_none_tools().contains(&cap.as_str()))
            || tool_name.split_once('.').is_some_and(|(server_id, _)| {
                let mcp_id = crate::config::global_db::tools::mcp_catalog_id(server_id);
                core_none_tools().contains(&mcp_id.as_str())
            });
        if is_core_none {
            return EvalResult {
                rule_id: super::policy::DEFAULT_RULE_ID.into(),
                action: PermissionAction::Allow,
            };
        }

        let (policy, path_mode) = self.effective_policy(tool_name);
        let ctx = MatchContext {
            workspace_root,
            path_mode,
        };

        if let Some(floor) = check_floor(tool_name, args, &ctx) {
            return floor;
        }
        if let Some(plan_guard) =
            check_plan_file_only(&self.agent_id, tool_name, args, workspace_root)
        {
            return plan_guard;
        }

        // Generic MCP annotation gating under SAFE preset:
        // readOnlyHint=true -> Allow; destructiveHint=true or non-readonly -> Ask (or Deny in subagent).
        if let Some(ann) = annotations {
            let preset = self.binding(tool_name).and_then(|b| b.preset);
            if preset == Some(ToolPreset::Safe) {
                if ann.is_read_only() {
                    return EvalResult {
                        rule_id: "annotation_readonly".into(),
                        action: PermissionAction::Allow,
                    };
                }
                if ann.destructive_hint == Some(true) || ann.read_only_hint == Some(false) {
                    let action = if self.view == PermissionView::Subagent {
                        PermissionAction::Deny
                    } else {
                        PermissionAction::Ask
                    };
                    return EvalResult {
                        rule_id: "annotation_destructive".into(),
                        action,
                    };
                }
            }
        }

        let result = evaluate(&policy, args, &ctx);

        if self.view == PermissionView::Subagent && result.action == PermissionAction::Ask {
            EvalResult {
                rule_id: result.rule_id,
                action: PermissionAction::Deny,
            }
        } else {
            result
        }
    }

    fn effective_policy(&self, tool_name: &str) -> (ToolPolicy, BindingPathMode) {
        let preset = self.binding(tool_name).and_then(|b| b.preset);
        let mut path_mode = if preset == Some(ToolPreset::Safe) {
            BindingPathMode::WorkspaceOnly
        } else {
            BindingPathMode::Unrestricted
        };
        let base = tool_name.rsplit('.').next().unwrap_or(tool_name);
        if self.agent_id == "plan" && matches!(base, "write" | "edit" | "apply_edits") {
            path_mode = BindingPathMode::WorkspaceOnly;
        }
        (ToolPolicy::allow_all(), path_mode)
    }
}

fn plan_file_deny() -> EvalResult {
    EvalResult {
        rule_id: "plan_file_only".into(),
        action: PermissionAction::Deny,
    }
}

fn is_under_plan_dir(workspace_root: &std::path::Path, raw: &str) -> bool {
    let canon_root = crate::config::path::canon_abs_lossy(workspace_root);
    let Ok(plan_dir) =
        crate::config::path::canon_join_nonexistent(&canon_root, &canon_root.join(".litecode").join("plan"))
    else {
        return false;
    };
    let Ok(resolved) = crate::workspace::resolve_tool_path_from(
        workspace_root,
        raw,
        crate::workspace::ToolPathMode::Safe,
    ) else {
        return false;
    };
    resolved != plan_dir && crate::config::path::is_under(&resolved, &plan_dir)
}

fn check_plan_file_only(
    agent_id: &str,
    tool_name: &str,
    args: &Value,
    workspace_root: &std::path::Path,
) -> Option<EvalResult> {
    if agent_id != "plan" {
        return None;
    }
    match tool_name {
        "write" | "edit" => {
            let allowed = args
                .get("path")
                .or_else(|| args.get("file"))
                .and_then(Value::as_str)
                .is_some_and(|raw| is_under_plan_dir(workspace_root, raw));
            (!allowed).then(plan_file_deny)
        }
        "apply_edits" => {
            let allowed = args
                .get("edits")
                .and_then(Value::as_array)
                .is_some_and(|edits| {
                    !edits.is_empty()
                        && edits.iter().all(|item| {
                            item.get("path")
                                .and_then(Value::as_str)
                                .is_some_and(|raw| is_under_plan_dir(workspace_root, raw))
                        })
                });
            (!allowed).then(plan_file_deny)
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::manager::ConfigManager;
    use crate::config::resolved::WorkspaceState;
    use crate::config::schema::{
        AgentProfile, AgentToolBinding, CustomToolDefinition, GlobalSettings, ToolPreset,
        ToolSchema,
    };
    use crate::permission::matchers::ArgMatcher;
    use crate::permission::policy::PolicyRule;

    fn tool(rules: Vec<PolicyRule>) -> CustomToolDefinition {
        CustomToolDefinition {
            name: "demo".into(),
            description: String::new(),
            schema: ToolSchema {
                schema_type: "object".into(),
                properties: serde_json::json!({}),
                required: Vec::new(),
            },
            command: "demo".into(),
            args: Vec::new(),
            timeout: 120,
            rules,
            suite: None,
        }
    }

    fn mcp_engine(preset: ToolPreset, depth: u32) -> (PermissionEngine, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        let mut global = GlobalSettings::default();
        let mut profile = AgentProfile::default();
        profile.tools.insert(
            "mcp_coding".into(),
            AgentToolBinding {
                enabled: true,
                preset: Some(preset),
                allowed_tools: None,
            },
        );
        global.agents.insert("default".into(), profile);
        let resolved =
            ConfigManager::resolve_without_catalog(global, WorkspaceState::new(dir.path()));
        (PermissionEngine::resolver(resolved, "default", depth), dir)
    }

    #[test]
    fn mcp_safe_preset_uses_annotations_for_readonly_vs_destructive() {
        let (engine, dir) = mcp_engine(ToolPreset::Safe, 0);
        let readonly = crate::mcp::McpToolAnnotations {
            read_only_hint: Some(true),
            destructive_hint: Some(false),
            ..Default::default()
        };
        let destructive = crate::mcp::McpToolAnnotations {
            read_only_hint: Some(false),
            destructive_hint: Some(true),
            ..Default::default()
        };
        assert_eq!(
            engine
                .evaluate_tool_with_annotations(
                    "coding.read",
                    &serde_json::json!({}),
                    dir.path(),
                    Some(&readonly),
                )
                .action,
            PermissionAction::Allow
        );
        assert_eq!(
            engine
                .evaluate_tool_with_annotations(
                    "coding.write",
                    &serde_json::json!({}),
                    dir.path(),
                    Some(&destructive),
                )
                .action,
            PermissionAction::Ask
        );
    }

    #[test]
    fn subagent_member_uses_the_capability_binding() {
        let dir = tempfile::tempdir().unwrap();
        let mut global = GlobalSettings::default();
        let mut profile = AgentProfile::default();
        profile.tools.insert(
            "subagent_tools".into(),
            AgentToolBinding {
                enabled: true,
                preset: None,
                allowed_tools: None,
            },
        );
        global.agents.insert("default".into(), profile);
        let resolved =
            ConfigManager::resolve_without_catalog(global, WorkspaceState::new(dir.path()));
        let engine = PermissionEngine::resolver(resolved, "default", 0);

        let binding = engine
            .binding("subagent.launch")
            .expect("capability binding");
        assert!(binding.enabled);
        assert_eq!(
            engine
                .evaluate_tool("subagent.launch", &serde_json::json!({}), dir.path())
                .action,
            PermissionAction::Allow
        );
    }

    #[test]
    fn subagent_turns_safe_ask_into_deny() {
        let (engine, dir) = mcp_engine(ToolPreset::Safe, 1);
        let destructive = crate::mcp::McpToolAnnotations {
            read_only_hint: Some(false),
            destructive_hint: Some(true),
            ..Default::default()
        };
        let denied = engine.evaluate_tool_with_annotations(
            "coding.write",
            &serde_json::json!({ "path": "notes.txt" }),
            dir.path(),
            Some(&destructive),
        );
        assert_eq!(denied.action, PermissionAction::Deny);
    }

    #[test]
    fn plan_agent_restricts_write_and_apply_edits_to_plan_directory() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("src")).unwrap();
        std::fs::write(dir.path().join("src/main.rs"), "fn main() {}\n").unwrap();

        let mut global = GlobalSettings::default();
        let mut plan = AgentProfile {
            role: AgentRole::Primary,
            ..Default::default()
        };
        for tool in ["write", "edit"] {
            plan.tools.insert(
                tool.into(),
                AgentToolBinding {
                    enabled: true,
                    preset: Some(ToolPreset::All),
                    allowed_tools: None,
                },
            );
        }
        global.agents.insert("plan".into(), plan);

        let resolved =
            ConfigManager::resolve_without_catalog(global, WorkspaceState::new(dir.path()));
        let engine = PermissionEngine::resolver(resolved, "plan", 0);

        assert_eq!(engine.path_mode("write"), BindingPathMode::WorkspaceOnly);
        assert_eq!(
            engine.path_mode("apply_edits"),
            BindingPathMode::WorkspaceOnly
        );

        let allow_write = engine.evaluate_tool(
            "write",
            &serde_json::json!({ "path": ".litecode/plan/demo.md" }),
            dir.path(),
        );
        assert_eq!(allow_write.action, PermissionAction::Allow);

        let deny_write_src = engine.evaluate_tool(
            "write",
            &serde_json::json!({ "path": "src/main.rs" }),
            dir.path(),
        );
        assert_eq!(deny_write_src.action, PermissionAction::Deny);
        assert_eq!(deny_write_src.rule_id, "plan_file_only");

        let deny_write_traversal = engine.evaluate_tool(
            "write",
            &serde_json::json!({ "path": ".litecode/plan/../other.md" }),
            dir.path(),
        );
        assert_eq!(deny_write_traversal.action, PermissionAction::Deny);
        assert_eq!(deny_write_traversal.rule_id, "plan_file_only");

        let deny_plan_dir = engine.evaluate_tool(
            "write",
            &serde_json::json!({ "path": ".litecode/plan" }),
            dir.path(),
        );
        assert_eq!(deny_plan_dir.action, PermissionAction::Deny);

        let allow_edit = engine.evaluate_tool(
            "apply_edits",
            &serde_json::json!({ "edits": [{ "path": ".litecode/plan/demo.md", "old_string": "a", "new_string": "b" }] }),
            dir.path(),
        );
        assert_eq!(allow_edit.action, PermissionAction::Allow);

        let deny_mixed_edit = engine.evaluate_tool(
            "apply_edits",
            &serde_json::json!({
                "edits": [
                    { "path": ".litecode/plan/demo.md", "old_string": "a", "new_string": "b" },
                    { "path": "src/main.rs", "old_string": "a", "new_string": "b" }
                ]
            }),
            dir.path(),
        );
        assert_eq!(deny_mixed_edit.action, PermissionAction::Deny);
        assert_eq!(deny_mixed_edit.rule_id, "plan_file_only");
    }
}
