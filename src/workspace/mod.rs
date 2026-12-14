mod agent_path;
mod change;
mod citations;
pub mod file_ops;
pub use litecode_retrieval::filter;
mod git;
mod media;
mod open_host;
pub mod path_index;
mod path_sort;
mod recycle;
mod routes;
mod sandbox;
mod service;
mod sqlite_preview;
mod symbols;
pub mod text_codec;
mod tool_path;
mod tree;
mod watcher;

pub use change::WorkspaceChange;
pub use filter::{
    ExcludeMatcher, FilterLayers, FilterPreset, RelPathCtx, path_excluded, rel_path_under,
    walk_builder,
};
pub use git::{GitError, PathCommit, last_commit_touching, log_between, show_at};
pub use media::{MAX_MEDIA_ENTRIES, MediaCache, MediaEntry, MediaKind, MediaListing};
pub use path_index::{MentionPath, PathIndex};
pub use path_sort::{glob_hit_key, sort_glob_hits};
pub use routes::{
    HumanSearchResponse, LspProbeData, RefreshData, SessionSearchGroup, SessionSearchHitRow,
    SessionSearchPage, WorkspaceState, router as workspace_router,
};
pub use sandbox::{Sandbox, SandboxError};
pub use service::{MAX_FILE_SIZE, MAX_PREVIEW_BYTES, WorkspaceError, WorkspaceService};
pub use tool_path::{
    AGENT_FILE_PATH_HINT, ToolPathError, ToolPathMode, is_resolved_outside_workspace,
    raw_path_outside_workspace, resolve_agent, resolve_human_relative, resolve_lsp_workspace,
    resolve_tool_path_from,
};
pub use tree::{GlobListing, TreeEntry, TreeError, list_glob, list_tree, list_tree_reveal};
pub use watcher::{
    GitMetaRefresh, WorkspaceWatcher, change_moves_head, filter_change_for_ui, git_meta_refresh,
    restart_watcher, spawn_watcher,
};
