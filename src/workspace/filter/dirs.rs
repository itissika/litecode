//! Composed directory basename sets — single ownership for shared consumers.
//!
//! Discovery segments come from the owning workspace's files∪search globs;
//! product internal lists are declared in [`super::defaults`].
//! Callers compose via these helpers instead of hand-copying denylists.

use std::collections::HashSet;
use std::path::Path;

use super::defaults::PRODUCT_INTERNAL_DIRS;
use super::exclude::segment_name_from_exclude_glob;
use super::workspace_excludes::workspace_excludes_for;

/// Segment-class directory basenames from `workspace_root`'s files∪search lists.
pub fn discovery_exclude_dir_basenames(workspace_root: &Path) -> HashSet<String> {
    let cfg = workspace_excludes_for(workspace_root);
    let mut out = HashSet::new();
    for g in cfg.files_exclude.iter().chain(cfg.search_exclude.iter()) {
        if let Some(name) = segment_name_from_exclude_glob(g) {
            out.insert(name);
        }
    }
    out
}


pub fn is_product_internal_dir_name(name: &str) -> bool {
    PRODUCT_INTERNAL_DIRS.contains(&name)
}

pub fn path_has_product_internal_dir(rel: &str) -> bool {
    rel.split('/').any(is_product_internal_dir_name)
}

/// Agent `grep` / `glob` may read this workspace-relative path.
/// It is `.litecode`, `.litecode/knowledge`, or a file under that folder.
/// `foo/.litecode` is not this path.
pub fn is_agent_knowledge_rel(rel: &str) -> bool {
    let rel = rel.trim_matches('/');
    rel == ".litecode" || rel == ".litecode/knowledge" || rel.starts_with(".litecode/knowledge/")
}

/// True when `name` is a discovery segment of `workspace_root` or a product dir
/// (LSP / shallow walks).
pub fn is_discovery_or_product_dir_name(workspace_root: &Path, name: &str) -> bool {
    is_product_internal_dir_name(name)
        || discovery_exclude_dir_basenames(workspace_root).contains(name)
}

#[cfg(test)]
mod tests {}
