//! Completion reference shared between `subagent.wait` and `SubagentHub` formatting.

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompletionRef {
    pub parent_session_id: String,
    pub child_session_id: String,
    pub turn_id: String,
    pub cancelled: bool,
    pub cancelled_by: Option<crate::types::StopOrigin>,
}
