//! Workspace-owned exclude lists, sharded per canonical workspace root.
//! Seeded from VS Code defaults on first open; Settings writes
//! `.litecode/excludes.json` and activates that workspace's shard. Direct edits
//! are reloaded by the workspace watcher.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{OnceLock, RwLock};

use serde::{Deserialize, Serialize};

use crate::config::path::canon_abs_lossy;
use crate::types::{LitecodeError, Result};

use super::defaults::{CODE_INDEX_EXTENSIONS, FILES_EXCLUDE, SEARCH_EXCLUDE, WATCHER_EXCLUDE};

const WORKSPACE_EXCLUDES_VERSION: u32 = 1;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceExcludesFile {
    pub version: u32,
    #[serde(default = "default_files_exclude")]
    pub files_exclude: Vec<String>,
    #[serde(default = "default_search_exclude")]
    pub search_exclude: Vec<String>,
    #[serde(default = "default_watcher_exclude")]
    pub watcher_exclude: Vec<String>,
    /// Suffix allowlist for the code semantic index. Missing field → built-in
    /// source suffixes. Present `[]` → index no source files.
    #[serde(default = "default_code_index_extensions")]
    pub code_index_extensions: Vec<String>,
    #[serde(default = "default_git_ignore")]
    pub git_ignore: bool,
    /// Browse-only: honor `.gitignore` in the explorer tree, independent of
    /// [`Self::git_ignore`] which gates the search / index corpora.
    #[serde(default = "default_explorer_git_ignore")]
    pub explorer_git_ignore: bool,
}

fn default_git_ignore() -> bool {
    true
}

fn default_explorer_git_ignore() -> bool {
    false
}

fn default_files_exclude() -> Vec<String> {
    static_globs(FILES_EXCLUDE)
}

fn default_search_exclude() -> Vec<String> {
    static_globs(SEARCH_EXCLUDE)
}

fn default_watcher_exclude() -> Vec<String> {
    static_globs(WATCHER_EXCLUDE)
}

fn default_code_index_extensions() -> Vec<String> {
    static_globs(CODE_INDEX_EXTENSIONS)
}

fn static_globs(globs: &[&str]) -> Vec<String> {
    globs.iter().map(|s| (*s).to_string()).collect()
}

impl WorkspaceExcludesFile {
    pub fn builtin_defaults() -> Self {
        Self {
            version: WORKSPACE_EXCLUDES_VERSION,
            files_exclude: default_files_exclude(),
            search_exclude: default_search_exclude(),
            watcher_exclude: default_watcher_exclude(),
            code_index_extensions: default_code_index_extensions(),
            git_ignore: true,
            explorer_git_ignore: false,
        }
    }

    pub fn lists_view(&self) -> WorkspaceExcludesLists {
        WorkspaceExcludesLists {
            files_exclude: self.files_exclude.clone(),
            search_exclude: self.search_exclude.clone(),
            watcher_exclude: self.watcher_exclude.clone(),
            code_index_extensions: self.code_index_extensions.clone(),
            git_ignore: self.git_ignore,
            explorer_git_ignore: self.explorer_git_ignore,
        }
    }

    fn normalize(mut self) -> Self {
        self.version = WORKSPACE_EXCLUDES_VERSION;
        self.files_exclude = normalize_globs(self.files_exclude);
        self.search_exclude = normalize_globs(self.search_exclude);
        self.watcher_exclude = normalize_globs(self.watcher_exclude);
        self.code_index_extensions = normalize_extensions(self.code_index_extensions);
        self
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceExcludesLists {
    pub files_exclude: Vec<String>,
    pub search_exclude: Vec<String>,
    pub watcher_exclude: Vec<String>,
    /// Absent on an old settings client → built-in suffixes. `[]` is kept.
    #[serde(default = "default_code_index_extensions")]
    pub code_index_extensions: Vec<String>,
    pub git_ignore: bool,
    /// Browse-only gitignore switch; `#[serde(default)]` keeps PUT bodies from
    /// older clients valid.
    #[serde(default)]
    pub explorer_git_ignore: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct WorkspaceExcludesView {
    pub files_exclude: Vec<String>,
    pub search_exclude: Vec<String>,
    pub watcher_exclude: Vec<String>,
    pub code_index_extensions: Vec<String>,
    pub git_ignore: bool,
    pub explorer_git_ignore: bool,
    pub defaults: WorkspaceExcludesLists,
}

impl WorkspaceExcludesView {
    pub fn from_file(file: &WorkspaceExcludesFile) -> Self {
        let lists = file.lists_view();
        Self {
            files_exclude: lists.files_exclude,
            search_exclude: lists.search_exclude,
            watcher_exclude: lists.watcher_exclude,
            code_index_extensions: lists.code_index_extensions,
            git_ignore: lists.git_ignore,
            explorer_git_ignore: lists.explorer_git_ignore,
            defaults: WorkspaceExcludesFile::builtin_defaults().lists_view(),
        }
    }
}

/// Suffix tokens, not globs. `*.tsx`, `.RS`, and `types.d.ts` all become the
/// last segment (`tsx`, `rs`, `ts`). A trailing-slash directory form is not
/// folded into a directory glob — this list never matches directories.
fn normalize_extensions(exts: Vec<String>) -> Vec<String> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for raw in exts {
        let Some(token) = normalize_extension_token(&raw) else {
            continue;
        };
        if seen.insert(token.clone()) {
            out.push(token);
        }
    }
    out
}

fn normalize_extension_token(raw: &str) -> Option<String> {
    let t = raw.trim();
    if t.is_empty() || t.starts_with('#') {
        return None;
    }
    let token = t.rsplit('.').next().unwrap_or(t);
    let token = token.trim_matches(|c: char| matches!(c, '*' | '/' | '\\' | ' '));
    if token.is_empty() || !token.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
        return None;
    }
    Some(token.to_ascii_lowercase())
}

fn normalize_globs(globs: Vec<String>) -> Vec<String> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for g in globs {
        let t = g.trim();
        if t.is_empty() || t.starts_with('#') {
            continue;
        }
        // `dir/` is gitignore-speak and matches nothing here (rels have no
        // trailing slash). Fold it to `dir` so a copied ignore line works.
        let t = t.trim_end_matches('/');
        if t.is_empty() {
            continue;
        }
        if seen.insert(t.to_string()) {
            out.push(t.to_string());
        }
    }
    out
}

type ExcludesShards = HashMap<PathBuf, WorkspaceExcludesFile>;

fn shards() -> &'static RwLock<ExcludesShards> {
    static SHARDS: OnceLock<RwLock<ExcludesShards>> = OnceLock::new();
    SHARDS.get_or_init(|| RwLock::new(HashMap::new()))
}

/// Shard key: the same canonical form every workspace resolver uses.
fn workspace_key(workspace_root: &Path) -> PathBuf {
    canon_abs_lossy(workspace_root)
}

/// Lists owned by `workspace_root`. Built-in defaults until that root activates.
pub fn workspace_excludes_for(workspace_root: &Path) -> WorkspaceExcludesFile {
    let key = workspace_key(workspace_root);
    shards()
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .get(&key)
        .cloned()
        .unwrap_or_else(WorkspaceExcludesFile::builtin_defaults)
}

/// Replace only `workspace_root`'s shard; other workspaces keep their lists.
pub fn activate_workspace_excludes_for(workspace_root: &Path, file: WorkspaceExcludesFile) {
    let key = workspace_key(workspace_root);
    shards()
        .write()
        .unwrap_or_else(|e| e.into_inner())
        .insert(key, file.normalize());
}

/// Drop `workspace_root`'s shard; the next read falls back to built-in defaults.
pub fn evict_workspace_excludes(workspace_root: &Path) {
    let key = workspace_key(workspace_root);
    shards().write().unwrap_or_else(|e| e.into_inner()).remove(&key);
}

pub fn workspace_excludes_path(workspace_root: &Path) -> PathBuf {
    workspace_root.join(".litecode").join("excludes.json")
}

/// Workspace-relative `/`-separated path of the excludes file.
pub const WORKSPACE_EXCLUDES_REL: &str = ".litecode/excludes.json";

pub fn is_workspace_excludes_rel(rel: &str) -> bool {
    rel.trim_start_matches("./") == WORKSPACE_EXCLUDES_REL
}

/// Paths whose change must rescan the semantic code index (excludes + gitignore).
pub fn path_triggers_code_index_sync(rel: &str) -> bool {
    let rel = rel.trim_start_matches("./").replace('\\', "/");
    is_workspace_excludes_rel(&rel) || rel == ".gitignore" || rel.ends_with("/.gitignore")
}

/// Re-read `.litecode/excludes.json` into `workspace_root`'s shard.
///
/// Missing file or parse/IO errors leave that shard unchanged (do not re-seed).
/// Returns whether the shard was replaced.
pub fn reload_workspace_excludes_from_disk(workspace_root: &Path) -> bool {
    let path = workspace_excludes_path(workspace_root);
    if !path.exists() {
        tracing::warn!(
            path = %path.display(),
            "excludes.json missing; keeping active lists"
        );
        return false;
    }
    match read_workspace_excludes(workspace_root) {
        Ok(file) => {
            activate_workspace_excludes_for(workspace_root, file);
            true
        }
        Err(e) => {
            tracing::warn!(
                error = %e,
                path = %path.display(),
                "excludes.json reload failed; keeping active lists"
            );
            false
        }
    }
}

pub fn read_workspace_excludes(workspace_root: &Path) -> Result<WorkspaceExcludesFile> {
    let path = workspace_excludes_path(workspace_root);
    if !path.exists() {
        return Ok(WorkspaceExcludesFile::builtin_defaults());
    }
    let content =
        std::fs::read_to_string(&path).map_err(|e| LitecodeError::Config(e.to_string()))?;
    let file: WorkspaceExcludesFile = serde_json::from_str(&content)
        .map_err(|e| LitecodeError::Config(format!("parse {}: {e}", path.display())))?;
    Ok(file.normalize())
}

/// Write the file without touching the shard map (unit tests).
pub fn persist_workspace_excludes(
    workspace_root: &Path,
    file: &WorkspaceExcludesFile,
) -> Result<()> {
    let path = workspace_excludes_path(workspace_root);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| LitecodeError::Config(e.to_string()))?;
    }
    let body = serde_json::to_string_pretty(&file.clone().normalize())
        .map_err(|e| LitecodeError::Config(e.to_string()))?;
    std::fs::write(&path, body).map_err(|e| LitecodeError::Config(e.to_string()))
}

/// Persist and activate this workspace's shard (Settings PUT / workspace boot).
pub fn write_workspace_excludes(
    workspace_root: &Path,
    file: WorkspaceExcludesFile,
) -> Result<WorkspaceExcludesFile> {
    let file = file.normalize();
    persist_workspace_excludes(workspace_root, &file)?;
    activate_workspace_excludes_for(workspace_root, file.clone());
    Ok(file)
}

/// Create `.litecode/excludes.json` from builtins when missing, then activate.
pub fn ensure_workspace_excludes(workspace_root: &Path) -> Result<WorkspaceExcludesFile> {
    let path = workspace_excludes_path(workspace_root);
    if !path.exists() {
        persist_workspace_excludes(workspace_root, &WorkspaceExcludesFile::builtin_defaults())?;
    }
    let file = read_workspace_excludes(workspace_root)?;
    activate_workspace_excludes_for(workspace_root, file.clone());
    Ok(file)
}

#[cfg(test)]
mod tests {
    use super::*;

    use tempfile::TempDir;

    /// Evicts one shard on drop so tests never leak state into each other.
    struct ShardGuard(PathBuf);

    impl Drop for ShardGuard {
        fn drop(&mut self) {
            evict_workspace_excludes(&self.0);
        }
    }

    fn guard(root: &Path) -> ShardGuard {
        ShardGuard(workspace_key(root))
    }

    fn excludes_with(glob: &str) -> WorkspaceExcludesFile {
        let mut file = WorkspaceExcludesFile::builtin_defaults();
        file.files_exclude = vec![glob.to_string()];
        file.search_exclude = vec![format!("{glob}_search")];
        file
    }

    /// Two workspaces activate different exclude lists: reads never cross over,
    /// and evicting one leaves the other intact.
    #[test]
    fn concurrent_workspaces_keep_separate_excludes() {
        let a = TempDir::new().unwrap();
        let b = TempDir::new().unwrap();
        let file_a = excludes_with("**/only_a");
        let file_b = excludes_with("**/only_b");
        persist_workspace_excludes(a.path(), &file_a).unwrap();
        persist_workspace_excludes(b.path(), &file_b).unwrap();
        let _ga = guard(a.path());
        let _gb = guard(b.path());

        assert!(reload_workspace_excludes_from_disk(a.path()));
        assert!(reload_workspace_excludes_from_disk(b.path()));
        assert_eq!(workspace_excludes_for(a.path()), file_a);
        assert_eq!(workspace_excludes_for(b.path()), file_b);

        let (root_a, root_b) = (a.path().to_path_buf(), b.path().to_path_buf());
        std::thread::scope(|scope| {
            for _ in 0..4 {
                let root_a = root_a.clone();
                let expected = file_a.clone();
                scope.spawn(move || {
                    for _ in 0..200 {
                        assert_eq!(workspace_excludes_for(&root_a), expected);
                    }
                });
            }
            for _ in 0..4 {
                let root_b = root_b.clone();
                let expected = file_b.clone();
                scope.spawn(move || {
                    for _ in 0..200 {
                        assert_eq!(workspace_excludes_for(&root_b), expected);
                    }
                });
            }
        });

        evict_workspace_excludes(a.path());
        assert_eq!(
            workspace_excludes_for(a.path()),
            WorkspaceExcludesFile::builtin_defaults()
        );
        assert_eq!(workspace_excludes_for(b.path()), file_b);
    }

    /// A later activation in one workspace never rewrites another's shard.
    #[test]
    fn activate_only_touches_own_shard() {
        let a = TempDir::new().unwrap();
        let b = TempDir::new().unwrap();
        let _ga = guard(a.path());
        let _gb = guard(b.path());
        let first_a = excludes_with("**/a_one");
        let first_b = excludes_with("**/b_one");
        activate_workspace_excludes_for(a.path(), first_a.clone());
        activate_workspace_excludes_for(b.path(), first_b.clone());

        activate_workspace_excludes_for(a.path(), excludes_with("**/a_two"));
        assert_eq!(workspace_excludes_for(b.path()), first_b);

        activate_workspace_excludes_for(b.path(), excludes_with("**/b_two"));
        assert!(workspace_excludes_for(b.path()).files_exclude[0] == "**/b_two");
        assert!(workspace_excludes_for(a.path()).files_exclude[0] == "**/a_two");
    }
}

/// Test-only: activate a shard for the test body, evicting it afterwards.
#[cfg(test)]
pub(crate) fn with_workspace_excludes_for_test(
    workspace_root: &Path,
    file: WorkspaceExcludesFile,
    f: impl FnOnce(),
) {
    struct EvictOnDrop(PathBuf);
    impl Drop for EvictOnDrop {
        fn drop(&mut self) {
            evict_workspace_excludes(&self.0);
        }
    }
    let key = workspace_key(workspace_root);
    activate_workspace_excludes_for(workspace_root, file);
    let _guard = EvictOnDrop(key);
    f();
}
