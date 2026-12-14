//! Core tool capability & permission contract invariants (MCP-first).

use std::path::Path;

use serde_json::json;

use litecode::config::GlobalSettings;
use litecode::config::resolved::{WorkspaceState, resolve_without_catalog};
use litecode::permission::{PermissionAction, PermissionEngine};
use litecode::tool::capability::capability_catalog;

fn permission_for(root: &Path) -> PermissionEngine {
    let resolved = resolve_without_catalog(GlobalSettings::default(), WorkspaceState::new(root));
    PermissionEngine::resolver(resolved, "default", 0)
}

#[test]
fn core_none_tools_keep_unconditional_allow() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path().to_path_buf();
    let permission = permission_for(&root);

    for card in ["mcp_mind", "subagent_tools"] {
        let by_card = permission.evaluate_tool(card, &json!({}), &root);
        assert!(
            matches!(by_card.action, PermissionAction::Allow),
            "{card} must be allowed unconditionally, got action={:?} rule_id={}",
            by_card.action,
            by_card.rule_id
        );
    }
    for (member, owner) in [
        ("memory_list", Some("mcp_mind")),
        ("memory_upsert", Some("mcp_mind")),
        ("memory_delete", Some("mcp_mind")),
        ("plan_create", Some("mcp_mind")),
        ("plan_finish", Some("mcp_mind")),
        ("todo_write", Some("mcp_mind")),
        ("subagent.launch", None),
    ] {
        let by_member = permission.evaluate_tool_with_owner(member, owner, &json!({}), &root, None);
        assert!(
            matches!(by_member.action, PermissionAction::Allow),
            "{member} must be allowed unconditionally, got action={:?} rule_id={}",
            by_member.action,
            by_member.rule_id
        );
    }
}

#[test]
fn catalog_is_clean_and_contains_core_mcp_and_subagent_cards() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path().to_path_buf();
    let resolved = resolve_without_catalog(GlobalSettings::default(), WorkspaceState::new(&root));
    let catalog = capability_catalog(&resolved);

    assert!(
        catalog.errors.is_empty(),
        "an empty workspace must produce a clean catalog, got: {:?}",
        catalog.errors
    );
    assert!(catalog.get("mcp_core").is_some());
    assert!(catalog.get("mcp_mind").is_some());
    assert!(catalog.get("subagent_tools").is_some());
}
