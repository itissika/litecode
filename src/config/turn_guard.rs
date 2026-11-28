//! Turn gating: per-workspace activity counters that block workspace config writes.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock, Mutex};

use super::path::canon_abs_lossy;

/// Blocks configuration writes for one workspace while at least one of its turns runs.
#[derive(Debug, Default)]
pub struct TurnGuard {
    active: AtomicUsize,
}

impl TurnGuard {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn is_turn_in_progress(&self) -> bool {
        self.active.load(Ordering::Acquire) > 0
    }

    pub fn begin_turn(&self) {
        self.active.fetch_add(1, Ordering::AcqRel);
    }

    pub fn end_turn(&self) {
        // Saturate at zero: an unmatched end_turn must never wrap to usize::MAX
        // and wedge the gate shut for the rest of the process.
        let updated = self
            .active
            .try_update(Ordering::AcqRel, Ordering::Acquire, |n| n.checked_sub(1));
        if updated.is_err() {
            tracing::warn!("end_turn without a matching begin_turn; turn counter stays at zero");
            debug_assert!(updated.is_ok(), "end_turn without a matching begin_turn");
        }
    }
}

/// One `TurnGuard` per normalized workspace root.
///
/// Workspace turns are independent: workspace A's running turn must never gate
/// workspace B's writes. `cli` is the single-process (CLI) form, where one
/// process owns exactly one workspace.
#[derive(Debug, Default)]
pub struct TurnGuardRegistry {
    cli: Option<Arc<TurnGuard>>,
    per_ws: Mutex<HashMap<PathBuf, Arc<TurnGuard>>>,
}

impl TurnGuardRegistry {
    /// Serve form: a guard per workspace root, allocated on first use.
    pub fn new() -> Self {
        Self::default()
    }

    /// CLI form: one guard gates every workspace write in this process.
    pub fn single(guard: Arc<TurnGuard>) -> Self {
        Self {
            cli: Some(guard),
            per_ws: Mutex::new(HashMap::new()),
        }
    }

    fn guard_for(&self, workspace_root: &Path) -> Arc<TurnGuard> {
        if let Some(cli) = &self.cli {
            return Arc::clone(cli);
        }
        let key = canon_abs_lossy(workspace_root);
        let mut guards = self.per_ws.lock().unwrap_or_else(|e| e.into_inner());
        Arc::clone(guards.entry(key).or_insert_with(|| Arc::new(TurnGuard::new())))
    }

    /// The guard instance this workspace's turns must begin / end on.
    pub fn for_workspace(&self, workspace_root: &Path) -> Arc<TurnGuard> {
        self.guard_for(workspace_root)
    }

    /// True only when *this* workspace has a turn in progress.
    pub fn is_turn_in_progress(&self, workspace_root: &Path) -> bool {
        self.guard_for(workspace_root).is_turn_in_progress()
    }

    /// Drop the entry once the workspace is gone. Refused while a turn is still
    /// running: dropping it would let `for_workspace` rebuild a zero-count guard
    /// and silently re-open the gate mid-turn.
    pub fn remove_workspace(&self, workspace_root: &Path) -> bool {
        let key = canon_abs_lossy(workspace_root);
        let mut guards = self.per_ws.lock().unwrap_or_else(|e| e.into_inner());
        if guards.get(&key).is_some_and(|guard| guard.is_turn_in_progress()) {
            return false;
        }
        guards.remove(&key);
        true
    }

    pub fn active_workspaces(&self) -> usize {
        self.per_ws
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .len()
    }
}

static CLI_TURN_GUARD: LazyLock<Arc<TurnGuard>> = LazyLock::new(|| Arc::new(TurnGuard::new()));

/// Process-wide turn guard for CLI (`litecode` single-process single-turn).
pub fn cli_turn_guard() -> Arc<TurnGuard> {
    CLI_TURN_GUARD.clone()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn busy_workspace_does_not_gate_a_sibling_workspace() {
        let registry = TurnGuardRegistry::new();
        let a = PathBuf::from("E:/tmp/ws-a");
        let b = PathBuf::from("E:/tmp/ws-b");

        let guard_a = registry.for_workspace(&a);
        guard_a.begin_turn();
        assert!(registry.is_turn_in_progress(&a));
        assert!(!registry.is_turn_in_progress(&b));
        assert!(
            !Arc::ptr_eq(&registry.for_workspace(&a), &registry.for_workspace(&b)),
            "each workspace owns its own guard"
        );
        assert!(Arc::ptr_eq(&guard_a, &registry.for_workspace(&a)));

        guard_a.end_turn();
        assert!(!registry.is_turn_in_progress(&a));

        assert!(registry.remove_workspace(&a));
        let fresh = registry.for_workspace(&a);
        assert!(!fresh.is_turn_in_progress(), "a dropped entry starts clean");
    }

    #[test]
    fn end_turn_never_underflows_in_release_saturation() {
        let guard = TurnGuard::new();
        guard.begin_turn();
        guard.end_turn();
        assert_eq!(guard.active.load(Ordering::Acquire), 0);

        // Debug builds assert here; release builds only warn. Silence the hook so
        // the caught panic stays out of the test log.
        let hook = std::panic::take_hook();
        std::panic::set_hook(Box::new(|_| {}));
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| guard.end_turn()));
        std::panic::set_hook(hook);

        assert_eq!(
            guard.active.load(Ordering::Acquire),
            0,
            "an unmatched end_turn must saturate at zero, never wrap to usize::MAX"
        );
    }

    #[test]
    fn remove_workspace_refuses_while_turn_active() {
        let registry = TurnGuardRegistry::new();
        let root = PathBuf::from("E:/tmp/ws-active");
        let guard = registry.for_workspace(&root);
        guard.begin_turn();

        assert!(
            !registry.remove_workspace(&root),
            "an active turn keeps its guard entry"
        );
        assert!(Arc::ptr_eq(&guard, &registry.for_workspace(&root)));
        assert!(registry.is_turn_in_progress(&root));

        guard.end_turn();
        assert!(registry.remove_workspace(&root));
        assert_eq!(registry.active_workspaces(), 0);
    }

    #[test]
    fn cli_registry_shares_one_guard() {
        let cli = Arc::new(TurnGuard::new());
        let registry = TurnGuardRegistry::single(Arc::clone(&cli));
        let a = registry.for_workspace(Path::new("E:/tmp/ws-a"));
        a.begin_turn();
        assert!(registry.is_turn_in_progress(Path::new("E:/tmp/ws-b")));
        assert!(cli.is_turn_in_progress());
    }
}
