//! Daemon-wide retrieval engine manager (`embed-worker` lifecycle and global switch).
//!
//! Workspace infrastructure engines (LSP, retrieval) live in [`crate::engines`].

pub mod exa_mcp;

use std::sync::atomic::{AtomicBool, Ordering as AtomicOrdering};
use std::sync::{Arc, Mutex};

use crate::config::resolved::ResolvedConfig;

#[derive(Clone)]
pub struct EngineManager {
    /// Daemon-wide embed broker, created on first request when enabled.
    embed_broker: Arc<Mutex<Option<Arc<crate::engines::embed_service::EmbedBroker>>>>,
    retrieval_enabled: Arc<AtomicBool>,
}

impl EngineManager {
    pub fn new() -> Self {
        Self {
            embed_broker: Arc::new(Mutex::new(None)),
            retrieval_enabled: Arc::new(AtomicBool::new(true)),
        }
    }

    pub fn reconcile(&self, resolved: &ResolvedConfig) {
        self.set_retrieval_enabled(resolved.global_retrieval_enabled());
    }

    pub fn retrieval_enabled(&self) -> bool {
        self.retrieval_enabled.load(AtomicOrdering::Acquire)
    }

    pub fn set_retrieval_enabled(&self, enabled: bool) {
        self.retrieval_enabled
            .store(enabled, AtomicOrdering::Release);
        if !enabled {
            let broker = self
                .embed_broker
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .take();
            if let Some(broker) = broker {
                broker.shutdown();
            }
        }
    }

    pub fn stop_all(&self) {
        let broker = self
            .embed_broker
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        if let Some(broker) = broker {
            broker.shutdown();
        }
    }

    /// Daemon-wide shared embed broker; spawned worker stays lazy.
    pub fn embed_broker(&self) -> Option<Arc<crate::engines::embed_service::EmbedBroker>> {
        if !self.retrieval_enabled() {
            return None;
        }
        let mut slot = self
            .embed_broker
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(broker) = slot.as_ref() {
            return Some(Arc::clone(broker));
        }
        match crate::engines::embed_service::EmbedBroker::new() {
            Ok(broker) => {
                let (addr, _token) = broker.endpoint();
                tracing::debug!(addr = %addr, "embed broker listening");
                *slot = Some(Arc::clone(&broker));
                Some(broker)
            }
            Err(e) => {
                tracing::warn!(error = %e, "embed broker start failed");
                None
            }
        }
    }

    /// Read-only pid probe: never creates the broker (the 2s RSS sampler calls
    /// this on every tick).
    pub fn embed_worker_pid(&self) -> Option<u32> {
        let slot = self
            .embed_broker
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        slot.as_ref().and_then(|broker| broker.worker_pid())
    }
}

impl Default for EngineManager {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retrieval_enabled_defaults_true_and_gates_embed_broker() {
        let mgr = EngineManager::new();
        assert!(mgr.retrieval_enabled());
        mgr.set_retrieval_enabled(false);
        assert!(!mgr.retrieval_enabled());
        assert!(mgr.embed_broker().is_none());
        assert!(mgr.embed_worker_pid().is_none());
    }

    #[test]
    fn reconcile_syncs_global_retrieval_setting() {
        let mgr = EngineManager::new();
        let catalog = crate::provider_catalog::store::embedded();
        let mut global = crate::config::schema::GlobalSettings::default();
        global.retrieval.enabled = false;
        let resolved_off = ResolvedConfig::new(
            global.clone(),
            crate::config::resolved::WorkspaceState::new("."),
            catalog.clone(),
        );
        mgr.reconcile(&resolved_off);
        assert!(!mgr.retrieval_enabled());
        global.retrieval.enabled = true;
        let resolved_on = ResolvedConfig::new(
            global,
            crate::config::resolved::WorkspaceState::new("."),
            catalog,
        );
        mgr.reconcile(&resolved_on);
        assert!(mgr.retrieval_enabled());
    }
}
