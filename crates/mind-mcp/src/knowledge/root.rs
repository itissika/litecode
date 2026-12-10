use std::path::Path;

pub const PRIVATE_ROOT: &str = ".litecode/knowledge";
pub const PUBLIC_ROOT: &str = "knowledge";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KnowledgeRoot {
    Present(String),
    Missing,
}

pub fn locate(workspace: &Path) -> KnowledgeRoot {
    if workspace.join(PUBLIC_ROOT).is_dir() {
        KnowledgeRoot::Present(PUBLIC_ROOT.to_string())
    } else if workspace.join(PRIVATE_ROOT).is_dir() {
        KnowledgeRoot::Present(PRIVATE_ROOT.to_string())
    } else {
        KnowledgeRoot::Missing
    }
}

pub fn join(root: &str, rel: &str) -> String {
    let rel = rel.trim_matches('/');
    if rel.is_empty() {
        root.to_string()
    } else {
        format!("{root}/{rel}")
    }
}

pub fn strip_corpus_prefix<'a>(norm_path: &'a str, active_root: Option<&str>) -> Option<&'a str> {
    let active = active_root?;
    if let Some(rest) = norm_path.strip_prefix(&format!("{PUBLIC_ROOT}/"))
        && !rest.is_empty()
    {
        return Some(rest);
    }
    if active == PRIVATE_ROOT
        && let Some(rest) = norm_path.strip_prefix(&format!("{PRIVATE_ROOT}/"))
        && !rest.is_empty()
    {
        return Some(rest);
    }
    None
}

pub fn resolve_disk_path(norm_path: &str, active_root: Option<&str>) -> String {
    if active_root == Some(PRIVATE_ROOT) {
        if norm_path == PUBLIC_ROOT {
            return PRIVATE_ROOT.to_string();
        }
        if let Some(rest) = norm_path.strip_prefix(&format!("{PUBLIC_ROOT}/")) {
            return join(PRIVATE_ROOT, rest);
        }
    }
    norm_path.to_string()
}
