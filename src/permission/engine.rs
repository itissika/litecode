use std::collections::HashMap;
use std::sync::Arc;

use serde_json::Value;

use crate::config::global_db::tools::core_none_tools;
use crate::config::resolved::ResolvedConfig;
use crate::config::schema::{AgentProfile, AgentRole, AgentToolBinding, ToolPreset};
use crate::permission::action::{BindingPathMode, DEFAULT_RULE_ID, EvalResult, PermissionAction};

use super::floor::check_floor;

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
    profile: Option<AgentProfile>,
    view: PermissionView,
    member_owner: Arc<HashMap<String, String>>,
}

impl PermissionEngine {
    pub fn resolver(resolved: ResolvedConfig, agent_id: impl Into<String>, depth: u32) -> Self {
        Self::resolver_with_profile(resolved, agent_id, None, depth)
    }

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

    pub fn workspace_root(&self) -> &std::path::Path {
        self.resolved.workspace_root()
    }

    pub fn binding(&self, tool_name: &str) -> Option<&AgentToolBinding> {
        self.binding_with_owner(tool_name, None)
    }

    pub fn binding_with_owner(
        &self,
        tool_name: &str,
        owner_capability_id: Option<&str>,
    ) -> Option<&AgentToolBinding> {
        let profile = self
            .profile
            .as_ref()
            .or_else(|| self.resolved.agents().get(&self.agent_id))?;
        if let Some(cap_id) = owner_capability_id
            && let Some(binding) = profile.tools.get(cap_id)
        {
            return Some(binding);
        }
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
        if owner_capability_id.is_none()
            && !tool_name.contains('.')
            && let Some(binding) = profile
                .tools
                .get(crate::config::global_db::tools::BUILTIN_CORE_CAPABILITY_ID)
        {
            return Some(binding);
        }
        None
    }

    pub fn path_mode(&self, tool_name: &str) -> BindingPathMode {
        let preset = self.binding(tool_name).and_then(|b| b.preset);
        let base = tool_name.rsplit('.').next().unwrap_or(tool_name);
        if preset == Some(ToolPreset::Safe)
            || (self.agent_id == "plan" && matches!(base, "write" | "apply_edits"))
        {
            BindingPathMode::WorkspaceOnly
        } else {
            BindingPathMode::Unrestricted
        }
    }

    pub fn evaluate_tool(
        &self,
        tool_name: &str,
        args: &Value,
        workspace_root: &std::path::Path,
    ) -> EvalResult {
        self.evaluate_tool_with_annotations(tool_name, args, workspace_root, None)
    }

    pub fn evaluate_tool_with_annotations(
        &self,
        tool_name: &str,
        args: &Value,
        workspace_root: &std::path::Path,
        annotations: Option<&crate::mcp::McpToolAnnotations>,
    ) -> EvalResult {
        self.evaluate_tool_with_owner(tool_name, None, args, workspace_root, annotations)
    }

    pub fn evaluate_tool_with_owner(
        &self,
        tool_name: &str,
        owner_capability_id: Option<&str>,
        args: &Value,
        workspace_root: &std::path::Path,
        annotations: Option<&crate::mcp::McpToolAnnotations>,
    ) -> EvalResult {
        let is_core_none = owner_capability_id.is_some_and(|cap| core_none_tools().contains(&cap))
            || core_none_tools().contains(&tool_name)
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
                rule_id: DEFAULT_RULE_ID.into(),
                action: PermissionAction::Allow,
            };
        }

        if let Some(floor) = check_floor(tool_name, args) {
            return floor;
        }
        if let Some(plan_guard) =
            check_plan_file_only(&self.agent_id, tool_name, args, workspace_root)
        {
            return plan_guard;
        }

        let preset = self
            .binding_with_owner(tool_name, owner_capability_id)
            .and_then(|b| b.preset);

        // Plan mode allows writing inside `.litecode/plan/` without an extra destructive prompt.
        let base = tool_name.rsplit('.').next().unwrap_or(tool_name);
        if self.agent_id == "plan" && matches!(base, "write" | "apply_edits") {
            return EvalResult {
                rule_id: "plan_file_allowed".into(),
                action: PermissionAction::Allow,
            };
        }

        if let Some(ann) = annotations
            && preset == Some(ToolPreset::Safe)
        {
            if ann.is_read_only() {
                return EvalResult {
                    rule_id: "annotation_readonly".into(),
                    action: PermissionAction::Allow,
                };
            }
            if ann.destructive_hint == Some(true) || ann.read_only_hint == Some(false) {
                if let Some(cmd) = args
                    .get("cmd")
                    .or_else(|| args.get("command"))
                    .and_then(Value::as_str)
                    && super::command_safety::is_readonly_command(cmd)
                {
                    return EvalResult {
                        rule_id: "command_readonly".into(),
                        action: PermissionAction::Allow,
                    };
                }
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

        EvalResult {
            rule_id: DEFAULT_RULE_ID.into(),
            action: PermissionAction::Allow,
        }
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
    let Ok(plan_dir) = crate::config::path::canon_join_nonexistent(
        &canon_root,
        &canon_root.join(".litecode").join("plan"),
    ) else {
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
    let base = tool_name.rsplit('.').next().unwrap_or(tool_name);
    match base {
        "write" => {
            let allowed = args
                .get("path")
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
    use crate::config::resolved::{WorkspaceState, resolve_without_catalog};
    use crate::config::schema::{AgentProfile, AgentToolBinding, GlobalSettings, ToolPreset};
    use crate::mcp::McpToolAnnotations;

    fn engine_for(agent_id: &str, role: AgentRole, preset: ToolPreset, depth: u32) -> (tempfile::TempDir, PermissionEngine) {
        let dir = tempfile::tempdir().unwrap();
        let mut settings = GlobalSettings::default();
        let mut tools = HashMap::new();
        tools.insert(
            "mcp_core".into(),
            AgentToolBinding {
                enabled: true,
                preset: Some(preset),
                allowed_tools: None,
            },
        );
        settings.agents.insert(
            agent_id.into(),
            AgentProfile {
                role,
                tools,
                ..Default::default()
            },
        );
        let resolved = resolve_without_catalog(settings, WorkspaceState::new(dir.path()));
        let engine = PermissionEngine::resolver(resolved, agent_id, depth);
        (dir, engine)
    }

    #[test]
    fn safe_coding_annotations_gate_writes_and_delegate_exec() {
        let (dir, engine) = engine_for("default", AgentRole::Primary, ToolPreset::Safe, 0);
        let ro = McpToolAnnotations {
            read_only_hint: Some(true),
            destructive_hint: Some(false),
            ..Default::default()
        };
        let rw = McpToolAnnotations {
            read_only_hint: Some(false),
            destructive_hint: Some(true),
            ..Default::default()
        };

        assert_eq!(
            engine
                .evaluate_tool_with_owner("read", Some("mcp_core"), &serde_json::json!({}), dir.path(), Some(&ro))
                .action,
            PermissionAction::Allow
        );
        assert_eq!(
            engine
                .evaluate_tool_with_owner("write", Some("mcp_core"), &serde_json::json!({"path": "a.txt"}), dir.path(), Some(&rw))
                .action,
            PermissionAction::Ask
        );
        assert_eq!(
            engine
                .evaluate_tool_with_owner("exec", Some("mcp_core"), &serde_json::json!({"cmd": "git status"}), dir.path(), Some(&rw))
                .action,
            PermissionAction::Allow
        );
        assert_eq!(
            engine
                .evaluate_tool_with_owner("exec", Some("mcp_core"), &serde_json::json!({"cmd": "rm -rf foo"}), dir.path(), Some(&rw))
                .action,
            PermissionAction::Ask
        );
    }

    #[test]
    fn subagent_safe_allows_readonly_shell_and_denies_mutating_shell() {
        let (dir, engine) = engine_for("explore", AgentRole::Subagent, ToolPreset::Safe, 1);
        let rw = McpToolAnnotations {
            read_only_hint: Some(false),
            destructive_hint: Some(true),
            ..Default::default()
        };
        assert_eq!(
            engine
                .evaluate_tool_with_owner("write", Some("mcp_core"), &serde_json::json!({"path": "a.txt"}), dir.path(), Some(&rw))
                .action,
            PermissionAction::Deny
        );
        assert_eq!(
            engine
                .evaluate_tool_with_owner("exec", Some("mcp_core"), &serde_json::json!({"cmd": "git status"}), dir.path(), Some(&rw))
                .action,
            PermissionAction::Allow
        );
        assert_eq!(
            engine
                .evaluate_tool_with_owner("exec", Some("mcp_core"), &serde_json::json!({"cmd": "rm -rf foo"}), dir.path(), Some(&rw))
                .action,
            PermissionAction::Deny
        );
    }

    #[test]
    fn plan_agent_locks_core_write_and_apply_edits_to_plan_dir() {
        let (dir, engine) = engine_for("plan", AgentRole::Primary, ToolPreset::Safe, 0);
        let rw = McpToolAnnotations {
            read_only_hint: Some(false),
            destructive_hint: Some(true),
            ..Default::default()
        };
        assert_eq!(
            engine
                .evaluate_tool_with_owner("write", Some("mcp_core"), &serde_json::json!({"path": ".litecode/plan/p.md"}), dir.path(), Some(&rw))
                .action,
            PermissionAction::Allow
        );
        assert_eq!(
            engine
                .evaluate_tool_with_owner("write", Some("mcp_core"), &serde_json::json!({"path": "src/main.rs"}), dir.path(), Some(&rw))
                .action,
            PermissionAction::Deny
        );
        assert_eq!(
            engine
                .evaluate_tool_with_owner(
                    "apply_edits",
                    Some("mcp_core"),
                    &serde_json::json!({"edits": [{"path": ".litecode/plan/p.md"}]}),
                    dir.path(),
                    Some(&rw),
                )
                .action,
            PermissionAction::Allow
        );
        assert_eq!(
            engine
                .evaluate_tool_with_owner(
                    "apply_edits",
                    Some("mcp_core"),
                    &serde_json::json!({"edits": [{"path": ".litecode/plan/p.md"}, {"path": "README.md"}]}),
                    dir.path(),
                    Some(&rw),
                )
                .action,
            PermissionAction::Deny
        );
    }

    #[test]
    fn sensitive_system_path_write_is_hard_denied() {
        let (dir, engine) = engine_for("default", AgentRole::Primary, ToolPreset::All, 0);
        let res = engine.evaluate_tool_with_owner("write", Some("mcp_core"), &serde_json::json!({"path": "/etc/passwd"}), dir.path(), None);
        assert_eq!(res.action, PermissionAction::Deny);
        assert_eq!(res.rule_id, "floor_sensitive_write");
    }
}
