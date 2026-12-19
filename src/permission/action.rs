use serde::{Deserialize, Serialize};

pub const DEFAULT_RULE_ID: &str = "__default";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PermissionAction {
    Allow,
    Deny,
    Ask,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EvalResult {
    pub rule_id: String,
    pub action: PermissionAction,
}

/// Workspace path boundary for a tool binding.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BindingPathMode {
    WorkspaceOnly,
    #[default]
    Unrestricted,
}

impl BindingPathMode {
    pub fn to_tool_path_mode(self) -> crate::workspace::ToolPathMode {
        match self {
            BindingPathMode::WorkspaceOnly => crate::workspace::ToolPathMode::Safe,
            BindingPathMode::Unrestricted => crate::workspace::ToolPathMode::All,
        }
    }
}
