use crate::types::{Item, Transcript};

/// Derived model-visible Items for this turn. Not a second persisted working set.
#[derive(Debug, Clone, Default)]
pub struct HotView {
    model_items: Transcript,
}

impl HotView {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn replace(&mut self, items: Transcript) {
        self.model_items = items;
    }

    /// Derived `Item[]` for the agent loop (`derive_messages`), not persist/FE truth.
    pub fn model_items(&self) -> &[Item] {
        &self.model_items
    }

    pub fn len(&self) -> usize {
        self.model_items.len()
    }

    pub fn is_empty(&self) -> bool {
        self.model_items.is_empty()
    }
}

/// Prepared transcript view for a single agent step.
///
/// `items` is the ephemeral LLM view (capability-projected, unanswered calls
/// padded). The persisted working set stays in the turn transcript.
#[derive(Debug, Clone)]
pub struct PreparedView {
    pub items: Transcript,
    /// Source Session seq per item, parallel to `items`.
    ///
    /// A `None` entry is a host-synthesized view-only item (e.g. an unanswered
    /// tool-call pad). The mapping is carried positionally; provider IDs are not
    /// used to recover it because providers may reuse IDs across requests.
    pub item_seqs: Vec<Option<crate::session::event::Seq>>,
    /// Provider-bill coverage provenance, parallel to `items`.
    ///
    /// Ordinary items use their durable seq. A synthetic pad inherits the seq
    /// of the unanswered call it was generated for, so a provider bill that
    /// covered that call does not charge the pad again as local suffix.
    pub coverage_seqs: Vec<Option<crate::session::event::Seq>>,
    /// Per item, parallel to `items`: produced on a prefix this view no longer
    /// sends as it was (compaction or a stale-media note). A signature bound to
    /// that prefix cannot verify.
    pub rebased: Vec<bool>,
    pub token_count: usize,
    /// Server-owned occupancy/pressure measurement for this exact projection.
    pub context_meter: crate::context_pipeline::ContextMeter,
    /// Media parts this view replaced with text placeholders for the target
    /// model. Counted at build time because the projection must run before
    /// media refs are expanded; carried into the request's port report.
    pub projected_parts: u32,
    /// Ephemeral tool media names expanded for this single request; evicted immediately after send.
    pub ephemeral_tool_refs: Vec<String>,
    /// Optional system / instructions string for this step (set by prepare or caller).
    pub instructions: Option<String>,
}
