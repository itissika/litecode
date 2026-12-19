//! Runtime context for LLM / tool / hook assembly.
//!
//! Holds workspace paths, instruction-file snapshots, and merged declarative
//! rules/skills used when building the system prompt.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use crate::config::layer::{RuleDoc, SkillEntry};
use crate::config::{ResolvedConfig, WorkspacePaths};

#[derive(Debug, Clone)]
pub struct Context {
    pub cwd: PathBuf,
    pub workspace_paths: WorkspacePaths,
    pub agents_md: Option<String>,
    pub claude_md: Option<String>,
    pub rules: BTreeMap<String, RuleDoc>,
    pub skills: BTreeMap<String, SkillEntry>,
}

pub fn build_context(
    resolved: &ResolvedConfig,
    cwd: &Path,
    workspace_paths: &WorkspacePaths,
) -> Context {
    Context {
        cwd: cwd.to_path_buf(),
        workspace_paths: workspace_paths.clone(),
        agents_md: non_empty(resolved.agents_md()),
        claude_md: non_empty(resolved.contract()),
        rules: resolved.rules().clone(),
        skills: resolved.skills().clone(),
    }
}

fn non_empty(value: &str) -> Option<String> {
    if value.is_empty() {
        None
    } else {
        Some(value.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::resolved::{WorkspaceState, resolve_without_catalog};
    use crate::config::schema::GlobalSettings;

    #[test]
    fn build_context_copies_process_snapshot_and_ignores_disk() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("CLAUDE.md"), "# disk claude\n").unwrap();
        std::fs::write(dir.path().join("AGENTS.md"), "# disk agents\n").unwrap();
        let mut workspace = WorkspaceState::new(dir.path());
        workspace.contract = "# process claude\n".into();
        workspace.agents_md = "# process agents\n".into();
        let resolved = resolve_without_catalog(GlobalSettings::default(), workspace);
        let paths = WorkspacePaths::for_legacy_root(dir.path());

        let ctx = build_context(&resolved, dir.path(), &paths);

        assert_eq!(ctx.claude_md.as_deref(), Some("# process claude\n"));
        assert_eq!(ctx.agents_md.as_deref(), Some("# process agents\n"));
    }
}
