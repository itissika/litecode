use std::path::PathBuf;
use std::sync::Arc;

use crate::terminal::TerminalHub;
use crate::workspace::{PathIndex, WorkspaceError, WorkspaceService};

#[derive(Clone)]
pub struct IdeBaseHandle {
    pub workspace: Arc<WorkspaceService>,
    pub path_index: Arc<PathIndex>,
    pub terminal: Arc<TerminalHub>,
}

impl IdeBaseHandle {
    pub fn new(
        workspace: Arc<WorkspaceService>,
        path_index: Arc<PathIndex>,
        terminal: Arc<TerminalHub>,
    ) -> Arc<Self> {
        Arc::new(Self {
            workspace,
            path_index,
            terminal,
        })
    }

    pub fn open(workspace_root: impl Into<PathBuf>) -> Result<Arc<Self>, WorkspaceError> {
        let workspace = WorkspaceService::new(workspace_root.into())?;
        Ok(Self::new(
            workspace,
            Arc::new(PathIndex::new()),
            Arc::new(TerminalHub::new()),
        ))
    }
}
