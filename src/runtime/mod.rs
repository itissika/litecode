pub mod bash_auto_turn;
pub mod context;
pub(crate) mod diagnostics;
pub mod exec;
pub(crate) mod idle_auto_turn;
pub mod llm_resolve;
pub mod observer;
pub mod pending_auto_turn;
pub(crate) mod phase;
pub mod provider_registry;
mod stream_projection;
pub mod subagent_auto_turn;

pub use context::RuntimeContext;
pub use llm_resolve::{
    TurnLlmBinding, ensure_session_model, project_llm_input_for_model, resolve_session_llm,
    seed_model_ref, validate_llm_input_capabilities,
};
pub use provider_registry::ProviderRegistry;

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread::JoinHandle;

use tokio::sync::mpsc;

use crate::agent::{AgentDeps, TurnOutcome};
use crate::apps::AppService;
use crate::config::{AgentConfig, ConfigManager, ResolvedConfig, WorkspaceState, log_filter};
use crate::context_pipeline::{Context, build_context};
use crate::context_pipeline::{ContextPipeline, ProviderPromptBaseline};
use crate::engines::WorkspaceEngines;
use crate::ide_base::IdeBaseHandle;
use crate::llm::LlmProvider;
use crate::mcp::McpConnectionPool;
use crate::optional::EngineManager;
use crate::permission::{CancellingPermissionSink, PermissionEngine, PermissionSink};
use crate::runtime::observer::{
    ChannelObserver, InternalEnvelope, InternalEvent, RuntimeObserver, TurnEndReason,
    TurnErrorKind, TurnPhase, TurnTokenStats,
};
use crate::session::manager::SessionManager;
use crate::session::snapshot;
use crate::session::store::SessionApply;
use crate::session::working::WorkingRow;
use crate::session::{EventDraft, EventType};
use crate::tool::ToolPipeline;
use crate::tool::output;
use crate::tool::registry::build_tool_list_with_resolution;
use crate::tools::code::CodeToolHost;
use crate::types::{CompactionFailureKind, LitecodeError, Result, UserInput, user_message};

/// Shared runtime configuration for CLI and serve (Phase 4 R4.4).
pub struct RuntimeHandle {
    pub resolved: ResolvedConfig,
    /// Shared across clones: one cached provider instance per provider def.
    provider_registry: Arc<Mutex<ProviderRegistry>>,
    pub agent_name: String,
    desired_primary_agent: String,
    pub workspace: WorkspaceState,
    pub engine_manager: Arc<EngineManager>,
    pub workspace_engines: Arc<WorkspaceEngines>,
    /// Shared editor-facing services consumed by workspace-scoped Agent tools.
    pub ide: Arc<IdeBaseHandle>,
    /// Workbench app service; empty in CLI-only runtimes.
    apps: Arc<OnceLock<Arc<AppService>>>,
    /// Process-level MCP stdio connections (start / restart / stop).
    pub mcp_pool: Arc<McpConnectionPool>,
    /// Process-level subagent workers (launch / wait / stop).
    pub subagent_hub: Arc<crate::tools::subagent::SubagentHub>,
    global_db_path: PathBuf,
    /// Global write-domain cursor (`global_db` commits).
    global_revision: Arc<AtomicU64>,
    loaded_global_revision: Arc<AtomicU64>,
    /// Workspace write-domain cursor (`<ws>/.litecode` commits).
    workspace_revision: Arc<AtomicU64>,
    loaded_workspace_revision: Arc<AtomicU64>,
    /// Bot product layer; absent in CLI-only runtimes and tests.
    bots: Arc<OnceLock<Arc<crate::bot::BotService>>>,
    /// Test-only: when set, `build_runtime` uses this provider instead of registry resolution.
    test_llm_override: Option<Arc<dyn LlmProvider>>,
}

impl RuntimeHandle {
    /// Construct a runtime against the process-owned shared editor-service graph.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        resolved: ResolvedConfig,
        agent_name: String,
        workspace: WorkspaceState,
        engine_manager: Arc<EngineManager>,
        workspace_engines: Arc<WorkspaceEngines>,
        ide: Arc<IdeBaseHandle>,
        settings_revision: Arc<AtomicU64>,
        global_db_path: impl Into<PathBuf>,
    ) -> Self {
        let loaded = settings_revision.load(Ordering::Acquire);
        let desired_primary_agent = agent_name.clone();
        Self {
            resolved,
            provider_registry: Arc::new(Mutex::new(ProviderRegistry::new())),
            agent_name: desired_primary_agent.clone(),
            desired_primary_agent,
            workspace,
            engine_manager,
            workspace_engines,
            ide,
            apps: Arc::new(OnceLock::new()),
            mcp_pool: Arc::new(McpConnectionPool::new()),
            subagent_hub: Arc::new(crate::tools::subagent::SubagentHub::new()),
            global_db_path: global_db_path.into(),
            // A runtime built without an explicit workspace cursor tracks both
            // domains through the handle it was given (CLI / embedded callers).
            workspace_revision: Arc::clone(&settings_revision),
            global_revision: settings_revision,
            loaded_global_revision: Arc::new(AtomicU64::new(loaded)),
            loaded_workspace_revision: Arc::new(AtomicU64::new(loaded)),
            bots: Arc::new(OnceLock::new()),
            test_llm_override: None,
        }
    }

    /// Bind this runtime to one workspace's write cursor (serve path).
    /// Both cursors then advance independently. The loaded workspace cursor
    /// starts at zero so a commit landing before the binding is never skipped.
    pub fn with_workspace_revision(mut self, handle: Arc<AtomicU64>) -> Self {
        self.workspace_revision = handle;
        self.loaded_workspace_revision = Arc::new(AtomicU64::new(0));
        self
    }

    #[doc(hidden)]
    pub fn with_test_llm_override(mut self, provider: Arc<dyn LlmProvider>) -> Self {
        self.test_llm_override = Some(provider);
        self
    }

    /// Attach the workbench app service once serve state has built it.
    pub fn set_apps(&self, apps: Arc<AppService>) {
        let _ = self.apps.set(apps);
    }

    /// Returns None in CLI-only runtimes, which have no app service.
    pub fn apps(&self) -> Option<&Arc<AppService>> {
        self.apps.get()
    }

    /// Attach the workspace bot product layer once serve state has built it.
    pub fn set_bots(&self, bots: Arc<crate::bot::BotService>) {
        let _ = self.bots.set(bots);
    }

    /// Returns None in CLI-only runtimes and tests.
    pub fn bots(&self) -> Option<&Arc<crate::bot::BotService>> {
        self.bots.get()
    }

    pub fn settings_revision(&self) -> u64 {
        self.global_revision.load(Ordering::Acquire)
    }

    /// Apply one commit to both domains, each gated by its own cursor.
    pub fn apply(&mut self, docs: &[crate::config::DocId]) -> Result<()> {
        self.apply_global(docs)?;
        self.apply_workspace(docs)
    }

    /// Global domain: reload only when the global cursor advanced.
    /// Engine reconcile is a workspace action and never runs here.
    pub fn apply_global(&mut self, docs: &[crate::config::DocId]) -> Result<()> {
        let plan = crate::config::DocId::apply_plan(docs);
        let log_dirty = docs.contains(&crate::config::DocId::Log);
        // No global-domain doc in this commit: keep the global cursor dirty for
        // the next real global sync instead of clearing it blind.
        if !plan.reload_global && !log_dirty {
            return Ok(());
        }
        let current = self.global_revision.load(Ordering::Acquire);
        let loaded = self.loaded_global_revision.load(Ordering::Acquire);
        if current <= loaded {
            return Ok(());
        }
        if plan.reload_global {
            let global = ConfigManager::load_global_from(&self.global_db_path)?;
            ConfigManager::validate(&global)?;
            let catalog = crate::provider_catalog::shared_for_db(&self.global_db_path)?;
            self.resolved = ConfigManager::resolve(global, self.workspace.clone(), catalog);
        }
        if log_dirty {
            log_filter::reload_from_path(&self.global_db_path);
        }
        self.ensure_valid_desired_primary();
        self.loaded_global_revision.store(current, Ordering::Release);
        Ok(())
    }

    /// Workspace domain: reread `<ws>/.litecode` only when this workspace's
    /// cursor advanced; the committed global settings are reused as-is.
    pub fn apply_workspace(&mut self, docs: &[crate::config::DocId]) -> Result<()> {
        let plan = crate::config::DocId::apply_plan(docs);
        // No workspace-domain doc in this commit: keep the workspace cursor
        // dirty for the next real workspace sync.
        if !plan.reload_workspace && !plan.reconcile_engines {
            return Ok(());
        }
        let current = self.workspace_revision.load(Ordering::Acquire);
        let loaded = self.loaded_workspace_revision.load(Ordering::Acquire);
        if current <= loaded {
            return Ok(());
        }
        if plan.reload_workspace {
            let workspace = crate::config::workspace::workspace_with_disk_readiness(&self.workspace);
            let catalog = crate::provider_catalog::shared_for_db(&self.global_db_path)?;
            self.resolved = ConfigManager::resolve(
                self.resolved.global().clone(),
                workspace.clone(),
                catalog,
            );
            self.workspace = workspace;
        }
        if plan.reconcile_engines {
            self.engine_manager.reconcile(&self.resolved);
            self.workspace_engines.reconcile(&self.resolved);
        }
        self.ensure_valid_desired_primary();
        self.loaded_workspace_revision.store(current, Ordering::Release);
        Ok(())
    }

    /// Turn-boundary catch-up (S1): reload exactly the domains that went dirty.
    /// Engines never reconcile here; a turn start is not an engine event.
    pub fn apply_non_engine(&mut self) -> Result<()> {
        let global_dirty = self.global_revision.load(Ordering::Acquire)
            > self.loaded_global_revision.load(Ordering::Acquire);
        let workspace_dirty = self.workspace_revision.load(Ordering::Acquire)
            > self.loaded_workspace_revision.load(Ordering::Acquire);
        if !global_dirty && !workspace_dirty {
            return Ok(());
        }
        let docs: Vec<crate::config::DocId> = crate::config::DocId::ALL
            .iter()
            .copied()
            .filter(|doc| {
                (global_dirty && doc.reloads_global())
                    || (workspace_dirty && doc.reloads_workspace())
            })
            .filter(|doc| *doc != crate::config::DocId::Engines)
            .collect();
        self.apply(&docs)
    }

    pub fn desired_primary_agent(&self) -> &str {
        &self.desired_primary_agent
    }

    pub fn set_desired_primary_agent(&mut self, agent_id: String) -> Result<()> {
        Self::validate_primary_agent(&self.resolved, &agent_id)?;
        self.desired_primary_agent = agent_id;
        Ok(())
    }

    /// Apply process-level primary selection at turn boundary.
    pub fn apply_primary_for_turn(&mut self) -> Result<()> {
        Self::validate_primary_agent(&self.resolved, &self.desired_primary_agent)?;
        self.agent_name = self.desired_primary_agent.clone();
        Ok(())
    }

    fn ensure_valid_desired_primary(&mut self) {
        if Self::validate_primary_agent(&self.resolved, &self.desired_primary_agent).is_err() {
            self.desired_primary_agent = "default".to_string();
            if Self::validate_primary_agent(&self.resolved, &self.desired_primary_agent).is_ok() {
                self.agent_name = self.desired_primary_agent.clone();
            }
        }
    }

    pub fn validate_primary_agent(resolved: &ResolvedConfig, agent_id: &str) -> Result<()> {
        use crate::config::schema::AgentRole;
        let profile = resolved.agents().get(agent_id).ok_or_else(|| {
            LitecodeError::Config(format!("primary agent '{agent_id}' not found"))
        })?;
        if profile.role != AgentRole::Primary {
            return Err(LitecodeError::Config(format!(
                "agent '{agent_id}' is not a primary agent"
            )));
        }
        Ok(())
    }

    /// Refresh workspace-scoped engines + MCP/custom defs from `.litecode`.
    ///
    /// Updates in-process definitions only. Running MCP child processes are
    /// left alone; the human restarts them from Settings if the command changed.
    pub fn sync_workspace_tool_readiness(&mut self) {
        let _lap = crate::telemetry::latency::lap("sync_workspace_tool_readiness");
        let workspace = crate::config::workspace::workspace_with_disk_readiness(&self.workspace);
        self.workspace = workspace.clone();
        *self.resolved.workspace_mut() = workspace;
    }

    pub fn db_path(&self) -> String {
        self.workspace
            .paths
            .sessions_db
            .to_string_lossy()
            .into_owned()
    }

    pub fn workspace_root(&self) -> &std::path::Path {
        &self.workspace.workspace_root
    }

    pub fn build_runtime(
        &self,
        session_id: String,
        sessions: Arc<SessionManager>,
        agent_name: &str,
        depth: u32,
        sink: Arc<dyn PermissionSink>,
        observer: Arc<dyn RuntimeObserver>,
    ) -> Result<AgentRuntime> {
        // Config is session-owned, identity is not: every turn (human, subagent,
        // auto) reads model / tier / context mode from the row of the session it
        // runs in. The agent profile never supplies runtime config here.
        let mut binding = {
            let mut registry = self.provider_registry.lock().unwrap();
            resolve_session_llm(&self.resolved, &mut registry, &sessions, &session_id)?
        };
        if let Some(provider) = &self.test_llm_override {
            binding.provider = Arc::clone(provider);
        }

        AgentRuntime::with_mcp_pool(
            self.clone(),
            session_id,
            sessions,
            binding,
            agent_name,
            depth,
            sink,
            observer,
            None,
        )
    }
}

impl Clone for RuntimeHandle {
    fn clone(&self) -> Self {
        Self {
            resolved: self.resolved.clone(),
            // Shared: clones reuse cached provider instances.
            provider_registry: Arc::clone(&self.provider_registry),
            agent_name: self.agent_name.clone(),
            desired_primary_agent: self.desired_primary_agent.clone(),
            workspace: self.workspace.clone(),
            engine_manager: Arc::clone(&self.engine_manager),
            workspace_engines: Arc::clone(&self.workspace_engines),
            ide: Arc::clone(&self.ide),
            apps: Arc::clone(&self.apps),
            mcp_pool: Arc::clone(&self.mcp_pool),
            subagent_hub: Arc::clone(&self.subagent_hub),
            global_db_path: self.global_db_path.clone(),
            global_revision: Arc::clone(&self.global_revision),
            workspace_revision: Arc::clone(&self.workspace_revision),
            // Per-clone: each clone re-reads both domains on its first apply so
            // it never serves a stale snapshot.
            loaded_global_revision: Arc::new(AtomicU64::new(0)),
            loaded_workspace_revision: Arc::new(AtomicU64::new(0)),
            bots: Arc::clone(&self.bots),
            test_llm_override: self.test_llm_override.clone(),
        }
    }
}

/// Where a turn's **agent identity** comes from.
///
/// Identity is the ONLY thing that differs between a primary session and a
/// subagent child at spawn time. Runtime config (model / thinking tier / context
/// mode -> effective window) never forks: every turn and its compaction call
/// mode resolve from the row of the session they run in
/// (`resolve_session_llm`).
#[derive(Clone, Debug, Default)]
pub enum AgentIdentity {
    /// Human / idle turns: the session's sticky `agent_id`, which must be a
    /// Primary-role profile (`validate_primary_agent`).
    #[default]
    FromSession,
    /// Subagent child turns: run the named profile directly, so Subagent-role
    /// profiles (which `validate_primary_agent` rejects) are legal.
    Named(String),
}

/// Per-turn spawn options shared by every turn entry point (main sessions,
/// subagents, auto-turns) — one spawn machinery, parameterized.
///
/// Notably absent: any config/binding selector. A session is a session — its
/// row is the single source of model / tier / mode; tool-set depth is read from
/// the session's durable `subagent_depth`. Don't reintroduce per-caller config
/// arguments here (that is exactly how the child tier/mode gap appeared).
/// What starts a turn. `Wake` does not append an `item/user`; the first request
/// seam is the input (reminders, a message already written, or `plan/execute`).
///
/// `anchor_user_seq` is set when this wake belongs to an `item/user` written
/// just before the turn (a queued flush). File revert looks that row up at
/// `seq + 1`. Bash, subagent, and plan-execution wakes pass `None` so they do
/// not reuse an older user row's snapshot.
#[derive(Clone, Debug)]
pub enum TurnInput {
    User(UserInput),
    Wake { anchor_user_seq: Option<u64> },
}

impl From<UserInput> for TurnInput {
    fn from(input: UserInput) -> Self {
        Self::User(input)
    }
}

impl From<String> for TurnInput {
    fn from(text: String) -> Self {
        Self::User(UserInput::text(text))
    }
}

/// Snapshot ref for this turn.
///
/// A turn that has an `item/user` anchor stores the ref at `seq + 1`, matching
/// revert and the file-revert button. A wake with no new user row keeps
/// `next_seq` so it does not overwrite an older anchor.
pub(crate) fn snapshot_stem_for_turn(user_seq: Option<u64>, next_seq: u64) -> i64 {
    match user_seq {
        Some(seq) => i64::try_from(seq).unwrap_or(i64::MAX).saturating_add(1),
        None => i64::try_from(next_seq).unwrap_or(i64::MAX),
    }
}

impl From<&str> for TurnInput {
    fn from(text: &str) -> Self {
        Self::User(UserInput::text(text))
    }
}

#[derive(Clone, Debug, Default)]
pub struct TurnOptions {
    pub identity: AgentIdentity,
}

impl TurnOptions {
    /// Child turn: named identity, session-owned config.
    pub fn child(name: impl Into<String>) -> Self {
        Self {
            identity: AgentIdentity::Named(name.into()),
            ..Default::default()
        }
    }
}

/// Handle for an agent turn running on a background thread.
pub struct TurnHandle {
    /// The spawned turn thread. `None` in paths that drive the turn inline (the
    /// subagent parent) where reclamation is handled by the caller's own join.
    pub handle: Option<JoinHandle<std::result::Result<String, LitecodeError>>>,
    pub rx: mpsc::UnboundedReceiver<InternalEnvelope>,
    pub cancel: tokio_util::sync::CancellationToken,
    /// Identifier of the turn spawned by this handle (used by lifecycle events).
    pub turn_id: String,
    /// Maximum number of steps the turn is allowed to run (from agent config).
    pub step_max: u32,
}

impl TurnHandle {
    pub fn is_finished(&self) -> bool {
        self.handle.as_ref().is_some_and(|h| h.is_finished())
    }
}

/// Spawn an agent turn on a background thread (CLI / SessionController path).
pub fn spawn_turn(
    runtime: &RuntimeHandle,
    session_id: String,
    sessions: Arc<SessionManager>,
    input: impl Into<TurnInput>,
    permission_sink: Arc<dyn PermissionSink>,
    turn_id: String,
    opts: TurnOptions,
) -> anyhow::Result<TurnHandle> {
    let mut stages = crate::telemetry::latency::Stages::new("spawn_turn", None);
    // Agent identity is the only per-caller choice: main-session turns resolve
    // the session's sticky agent (Primary-role checked), child turns run the
    // named profile directly — including Subagent-role profiles that
    // `validate_primary_agent` would reject. Config is never a caller choice.
    let agent_name = match &opts.identity {
        AgentIdentity::FromSession => {
            if let Some(bot) = runtime
                .bots()
                .and_then(|bots| bots.bot_for_session(&session_id))
            {
                bot.id
            } else {
                let default_primary = runtime.desired_primary_agent();
                sessions
                    .resolve_primary_agent(&session_id, default_primary, &runtime.resolved)
                    .map_err(|e| anyhow::anyhow!("{e}"))?
            }
        }
        AgentIdentity::Named(name) => name.clone(),
    };
    // Tool-set depth is a session fact, not a caller argument: root sessions are
    // 0, a child row carries `subagent_depth = 1`.
    // `build_tool_list` uses it to drop subagent_*/plan/todo at depth >= 1.
    // knowledge and litecode_workspace stay.
    let depth = sessions
        .reader()
        .meta_blocking(&session_id)
        .map(|meta| meta.subagent_depth)
        .unwrap_or(0);
    stages.mark("resolve_agent_and_depth");
    let (tx, rx) = mpsc::unbounded_channel::<InternalEnvelope>();
    let observer = ChannelObserver::new(tx);
    let mut agent_loop = runtime.build_runtime(
        session_id,
        sessions,
        &agent_name,
        depth,
        permission_sink,
        observer,
    )?;
    stages.mark("build_runtime");

    let cancel = agent_loop.cancel_token();
    let step_max = agent_loop.step_max;
    let turn_id_for_thread = turn_id.clone();
    let turn_input = input.into();

    let handle = std::thread::spawn(move || {
        // This runtime is per turn and is dropped when the turn ends. Nothing
        // that must outlive the turn may be `tokio::spawn`ed here; background
        // compaction owns its own worker thread (see `exec.rs`).
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        rt.block_on(agent_loop.run_with_turn(turn_input, &turn_id_for_thread, step_max))
    });
    stages.mark("thread_spawn");
    drop(stages);

    Ok(TurnHandle {
        handle: Some(handle),
        rx,
        cancel,
        turn_id,
        step_max,
    })
}

pub struct AgentRuntime {
    pub resolved: ResolvedConfig,
    pub session_id: String,
    pub agent_name: String,
    sessions: Arc<SessionManager>,
    pub(crate) runtime_ctx: Option<Arc<RuntimeContext>>,
    pub turn_llm: TurnLlmBinding,
    /// Shared handle so compact (and other sidecars) reuse the process provider registry.
    runtime_handle: RuntimeHandle,
    pub agent_config: AgentConfig,
    /// Engine-level step budget for this session; never a profile field.
    pub step_max: u32,
    pub(crate) tool_pipeline: Option<ToolPipeline>,
    pub(crate) context_pipeline: ContextPipeline,
    /// Cached context for access before lazy tool init (mirrors what runtime_ctx.ctx would hold).
    base_ctx: Context,
    /// System prompt assembled once from the process instruction snapshot.
    /// Steps reuse this string; they do not re-splice CLAUDE.md / AGENTS.md.
    instructions: String,
    observer: Arc<dyn RuntimeObserver>,
    cancel: tokio_util::sync::CancellationToken,
    pub(crate) prompt_usage_baseline: ProviderPromptBaseline,
    pub(crate) current_step: Arc<AtomicU64>,
    /// Last LLM request usage only (replaced each call — never turn-summed).
    pub(crate) turn_token_stats: TurnTokenStats,
    /// Stored parameters for deferred build_tool_list (async MCP schema fetch).
    build_tool_params: Option<Arc<BuildToolParams>>,
    /// In-flight turn-start snapshot_track (parallel with first LLM). Joined
    /// before any tool execution and again before snapshot_record_patch.
    pending_snapshot_track: Mutex<Option<tokio::task::JoinHandle<Result<()>>>>,
    /// `run_with_turn` entry, only while `litecode::latency` is enabled; the
    /// first `call_model` of the turn reports `turn_to_first_request` from it.
    pub(crate) latency_turn_start: Option<std::time::Instant>,
    /// Episode this turn started or observed as its own pressure response.
    /// Used only to stop a same-turn retry after a terminal failure.
    pub(crate) compaction_episode: Mutex<Option<String>>,
    pub(crate) compaction_failed_this_turn: AtomicBool,
}

/// Parameters needed to call build_tool_list lazily on first turn.
struct BuildToolParams {
    runtime: RuntimeHandle,
    agent_name: String,
    depth: u32,
    cancel: tokio_util::sync::CancellationToken,
    parent_session_id: String,
    sessions: Arc<SessionManager>,
    permission_sink: Arc<dyn PermissionSink>,
    /// Body/profile snapshot taken at turn construction. Never re-resolve this
    /// during the turn, even before the lazy tool build.
    resolution: crate::bot::AgentResolution,
    /// Product policy selector; this is a bot session, not a session kind.
    bot: bool,
}

impl AgentRuntime {
    pub fn provider(&self) -> &dyn LlmProvider {
        self.turn_llm.provider.as_ref()
    }

    pub fn api_key(&self) -> &str {
        &self.turn_llm.api_key
    }

    #[allow(clippy::too_many_arguments)]
    pub fn with_mcp_pool(
        runtime: RuntimeHandle,
        session_id: String,
        sessions: Arc<SessionManager>,
        turn_llm: TurnLlmBinding,
        agent_name: &str,
        depth: u32,
        permission_sink: Arc<dyn PermissionSink>,
        observer: Arc<dyn RuntimeObserver>,
        cancel: Option<tokio_util::sync::CancellationToken>,
    ) -> Result<Self> {
        let cancel = cancel.unwrap_or_default();
        // Instruction files stay the process snapshot on `runtime.resolved`.
        // Do not re-read CLAUDE.md / AGENTS.md here: a mid-process edit must
        // not move the prompt-cache prefix.
        let resolved = runtime.resolved.clone();
        let runtime_handle = runtime.clone();

        // Bot sessions resolve their body from the record; normal sessions
        // fall back to the settings profile. Same entry point as tool selection.
        let resolution = crate::bot::resolve_agent_for_session(
            &resolved,
            runtime.bots().map(Arc::as_ref),
            &session_id,
            agent_name,
        )
        .ok_or_else(|| {
            LitecodeError::Config(format!(
                "agent '{agent_name}' not found in configuration (seed/import required)"
            ))
        })?;
        let agent_config =
            crate::config::bridge::agent_config_from_profile(&resolution.profile);
        let step_max = crate::agent::AGENT_MAX_STEPS;

        let binding_count = resolution
            .profile
            .tools
            .values()
            .filter(|binding| binding.enabled)
            .count();

        tracing::debug!(
            "agent init: name={} model_ref={} bindings_enabled={} provider={}",
            agent_name,
            agent_config.model_ref,
            binding_count,
            turn_llm.provider_id
        );

        // Process-owned workspace from ResolvedConfig (no process-global path state).
        let paths = resolved.paths().clone();
        let cwd = resolved.workspace_root().to_path_buf();
        let context = build_context(&resolved, &cwd, &paths);
        // A bot is not a settings agent: its system prompt is the locked
        // `default` base plus the record's own role segment and platform
        // segment. Everything else keeps the normal agent path unchanged.
        let instructions = match resolution.bot.as_ref() {
            Some(bot) => crate::context_pipeline::build_system_prompt_for_bot(
                Some(&context),
                crate::bot::bot_role_instructions(bot).as_deref(),
                &crate::bot::platform_prompt(bot),
            ),
            None => crate::context_pipeline::build_system_prompt(
                agent_name,
                &agent_config,
                Some(&context),
            ),
        };

        let context_window = turn_llm.context_window;
        let context_pipeline =
            ContextPipeline::new(context_window, context.clone(), sessions.data_root_path());

        let bot = resolution.is_bot();
        let build_tool_params = Arc::new(BuildToolParams {
            runtime,
            agent_name: agent_name.to_string(),
            depth,
            cancel: cancel.clone(),
            parent_session_id: session_id.clone(),
            sessions: Arc::clone(&sessions),
            permission_sink,
            resolution,
            bot,
        });

        let runtime = Self {
            resolved,
            session_id,
            step_max,
            agent_name: agent_name.to_string(),
            sessions,
            runtime_ctx: None,
            turn_llm,
            runtime_handle,
            agent_config,
            tool_pipeline: None,
            context_pipeline,
            base_ctx: context,
            instructions,
            observer,
            cancel,
            prompt_usage_baseline: ProviderPromptBaseline::default(),
            current_step: Arc::new(AtomicU64::new(0)),
            turn_token_stats: TurnTokenStats::default(),
            build_tool_params: Some(build_tool_params),
            pending_snapshot_track: Mutex::new(None),
            latency_turn_start: None,
            compaction_episode: Mutex::new(None),
            compaction_failed_this_turn: AtomicBool::new(false),
        };
        Ok(runtime)
    }

    pub fn sessions(&self) -> &Arc<SessionManager> {
        &self.sessions
    }

    /// Access the runtime context — panics if called before first turn (logic error).
    fn rctx(&self) -> &RuntimeContext {
        self.runtime_ctx
            .as_ref()
            .expect("runtime_ctx not initialized: run_with_turn must be called first")
    }

    pub fn cancel(&self) {
        self.cancel.cancel();
    }

    pub fn cancel_token(&self) -> tokio_util::sync::CancellationToken {
        self.cancel.clone()
    }

    pub fn context(&self) -> &Context {
        &self.base_ctx
    }

    pub fn prepared_view(&self) -> Option<crate::context_pipeline::PreparedView> {
        self.context_pipeline.prepared_view()
    }

    /// Override the working directory used by tools, hooks, and context restoration.
    pub fn set_context_cwd(&mut self, cwd: std::path::PathBuf) {
        self.base_ctx.cwd = cwd.clone();
        if let Some(ref mut pipeline) = self.tool_pipeline
            && let Some(ref mut rctx) = self.runtime_ctx
        {
            let ctx = Context {
                cwd,
                ..rctx.ctx.clone()
            };
            let new_ctx = Arc::new(RuntimeContext {
                defs: RuntimeContext::derive_defs(&rctx.tools, &ctx),
                ctx,
                ..(**rctx).clone()
            });
            *rctx = Arc::clone(&new_ctx);
            pipeline.set_runtime(new_ctx);
        }
    }

    /// Test helper: simulate provider-reported prompt token usage from the prior LLM call.
    pub fn set_last_prompt_tokens(&self, tokens: u64) {
        self.prompt_usage_baseline.record(tokens, u64::MAX);
    }

    /// Current provider-reported prompt token usage (set from real `response.completed`
    /// usage in `call_model_complete`). Drives the next compaction decision (2.4).
    pub fn last_prompt_tokens(&self) -> u64 {
        self.prompt_usage_baseline.prompt_tokens()
    }

    pub(crate) fn emit_internal(&self, event: InternalEvent) {
        self.observer.on_internal(event);
    }

    /// Join the turn-start `snapshot_track` if still in flight.
    ///
    /// Soft-fail: emit `SnapshotNotice` and continue so tools / patch recording
    /// still run; revert may be incomplete. Idempotent after the first join.
    pub(crate) async fn await_pending_snapshot_track(&self) {
        let handle = {
            let mut slot = self
                .pending_snapshot_track
                .lock()
                .expect("pending_snapshot_track lock poisoned");
            slot.take()
        };
        let Some(handle) = handle else {
            return;
        };
        let anchor_seq = self.rctx().turn_anchor_seq().unwrap_or(-1);
        // Time the join blocked us; the track's own runtime is `snapshot_track`.
        let wait = crate::telemetry::latency::lap("snapshot_track.join_wait");
        let joined = handle.await;
        wait.done();
        match joined {
            Ok(Ok(())) => {}
            Ok(Err(e)) => {
                tracing::warn!(%e, anchor_seq, "snapshot_track failed, revert may be incomplete");
                self.emit_internal(InternalEvent::SnapshotNotice {
                    level: "warn".into(),
                    message: format!(
                        "Workspace snapshot track failed (anchor {anchor_seq}): {e}; file revert may be unavailable"
                    ),
                });
            }
            Err(e) => {
                tracing::warn!(%e, anchor_seq, "snapshot_track join failed");
                self.emit_internal(InternalEvent::SnapshotNotice {
                    level: "warn".into(),
                    message: format!(
                        "Workspace snapshot track failed (anchor {anchor_seq}): {e}; file revert may be unavailable"
                    ),
                });
            }
        }
    }

    /// Emit the single authoritative `TurnCompleted` for a turn: persist the
    /// terminal session event + context meter, then notify the observer.
    async fn emit_turn_completed(
        &mut self,
        turn_id: &str,
        reason: TurnEndReason,
        final_text: Option<String>,
        error_kind: Option<TurnErrorKind>,
    ) -> Result<String> {
        let step = self.current_step_value();
        if step > 0 {
            self.emit_phase(TurnPhase::Finalizing, step);
        }
        let text = final_text.clone().unwrap_or_default();
        // Last LLM request usage only (`turn_token_stats` — never turn-summed).
        // Persist provider truth only; never invent occupancy from local estimates.
        // No usage this turn → leave prior meter untouched (truth-or-absent).
        // `cum_*` is not this writer's business: every bill adds itself to the
        // session totals in the transaction that stores it, so adding the turn's
        // Σ here again would count every request twice.
        let stats = std::mem::take(&mut self.turn_token_stats);
        if stats.has_provider_usage() {
            let meter = crate::session::SessionContextMeter {
                prompt_tokens: stats.prompt_tokens,
                completion_tokens: stats.completion_tokens,
                cache_hit_tokens: stats.cache_hit_tokens,
                cache_miss_tokens: stats.cache_miss_tokens,
                ..Default::default()
            };
            if let Err(e) = self.sessions.save_context_meter(&self.session_id, &meter).await {
                tracing::warn!(
                    session_id = %self.session_id,
                    error = %e,
                    "failed to persist session context meter"
                );
            }
        }
        // Turn ownership remains in Live, but its durable terminal fact belongs
        // as a SessionEvent so replay never infers completion from a disconnected
        // stream.
        let reason_name = reason.as_log_reason();
        // WP-098: cancel origin lives on the live turn until finish_turn.
        let cancelled_by = (reason == TurnEndReason::Cancelled)
            .then(|| self.sessions.turn_cancelled_by(&self.session_id, turn_id))
            .flatten();
        let mut turn_end = serde_json::json!({
            "turn": turn_id,
            "reason": reason_name,
            "final_text": &text,
        });
        if let Some(by) = cancelled_by {
            turn_end["cancelled_by"] = serde_json::json!(by.as_str());
        }
        if let Err(error) = self
            .sessions
            .apply(
                &self.session_id,
                SessionApply::Append(EventDraft {
                    time: chrono::Utc::now().timestamp_millis(),
                    event_type: EventType::TurnEnd,
                    data: turn_end,
                    surface_op: None,
                    source_seqs: None,
                    ignorable: false,
                    state: crate::session::LogState::Final,
                }),
            )
            .await
        {
            tracing::warn!(session_id = %self.session_id, %error, "failed to append turn/end");
        }
        let _ = self.sessions.finish_turn(&self.session_id, turn_id);
        self.emit_internal(InternalEvent::TurnCompleted {
            turn_id: turn_id.to_string(),
            final_text,
            reason,
            turn_token_stats: stats,
            committed_next_seq: 0,
            error_kind,
            cancelled_by,
        });
        // WP-188 observe-only: wire path + last-turn on Error (no protocol change).
        if reason == TurnEndReason::Error {
            let err_msg = if text.is_empty() {
                "turn failed"
            } else {
                text.as_str()
            };
            diagnostics::log_turn_error_wire(&self.session_id, turn_id, err_msg);
            let data_root = self.sessions.data_root_path();
            diagnostics::note_wire_pointer(&data_root, &self.session_id);
            diagnostics::heartbeat_last_turn(
                &data_root,
                &self.session_id,
                turn_id,
                step,
                "failed",
                Some(err_msg),
            );
        }
        match reason {
            TurnEndReason::Error => Err(LitecodeError::Llm(if text.is_empty() {
                "turn failed".to_string()
            } else {
                text
            })),
            _ => Ok(text),
        }
    }

    /// Nothing a turn opened may survive it.
    ///
    /// The stream projector settles every row it opens, so this is a backstop —
    /// and it runs for every end reason, because "the turn is over" is the whole
    /// trigger. A cancelled turn, a failed one, a step limit and a clean finish all
    /// leave the session at rest; otherwise a storage fault or a row opened by an
    /// older writer would stay in flight with nothing left to close it.
    async fn seal_rows_still_in_flight(&mut self) {
        match self.sessions.seal_in_progress_items(&self.session_id).await {
            Ok(seqs) if !seqs.is_empty() => {
                self.emit_internal(InternalEvent::BufferRestamp { seqs });
            }
            Ok(_) => {}
            Err(error) => {
                tracing::warn!(
                    session_id = %self.session_id,
                    %error,
                    "failed to seal rows the turn left in flight"
                );
            }
        }
    }

    async fn finalize_agent_outcome(&mut self, turn_id: &str, outcome: TurnOutcome) -> Result<String> {
        self.seal_rows_still_in_flight().await;
        match outcome {
            TurnOutcome::Completed { final_text } => {
                self.emit_turn_completed(turn_id, TurnEndReason::Completed, Some(final_text), None)
                    .await
            }
            TurnOutcome::Cancelled { final_text } => {
                self.emit_turn_completed(
                    turn_id,
                    TurnEndReason::Cancelled,
                    (!final_text.is_empty()).then_some(final_text),
                    None,
                )
                .await
            }
            TurnOutcome::MaxSteps { final_text } => {
                self.emit_turn_completed(
                    turn_id,
                    TurnEndReason::MaxSteps,
                    (!final_text.is_empty()).then_some(final_text),
                    None,
                )
                .await?;
                Err(LitecodeError::MaxStepsReached)
            }
            TurnOutcome::Error(err) => {
                let error_kind = turn_error_kind(&err);
                let msg = err.to_string();
                self.emit_turn_completed(turn_id, TurnEndReason::Error, Some(msg), error_kind)
                    .await
            }
        }
    }

    /// Initialize the same active tool set the main request uses.
    ///
    /// Public so a standalone compaction call can freeze the session's main
    /// request shape without copying the lazy tool-build path.
    pub async fn ensure_tooling_initialized(&mut self) -> Result<()> {
        if self.tool_pipeline.is_some() {
            return Ok(());
        }
        let Some(params) = self.build_tool_params.take() else {
            return Ok(());
        };
        let profile = params.resolution.profile.clone();
        let permission = PermissionEngine::resolver_with_profile(
            params.runtime.resolved.clone(),
            &params.agent_name,
            Some(profile),
            params.depth,
        );
        let permission_sink = Arc::new(CancellingPermissionSink::new(
            Arc::clone(&params.permission_sink),
            params.cancel.clone(),
        ));
        // Bot policy sits inside the phase sink: an auto-denied permission ask
        // must not look like a turn cancellation, and an ask_user timeout still
        // leaves the turn in ExecutingTools.
        let permission_sink = if params.bot {
            crate::bot::bot_permission_sink(permission_sink)
        } else {
            permission_sink
        };
        let permission_sink = phase::PhasePermissionSink::wrap(
            permission_sink,
            Arc::clone(&self.observer),
            Arc::clone(&self.current_step),
        );
        let data_root = self.sessions.data_root_path();
        let spill_threshold = output::DEFAULT_SPILL_THRESHOLD;
        let write_lock = crate::tool::write_lock::process_write_lock();
        let session_reader = self.sessions.reader();
        let note_sessions = Arc::clone(&self.sessions);
        let note_sid = self.session_id.clone();
        let file_note: Arc<dyn Fn(&[std::path::PathBuf]) + Send + Sync> = Arc::new(move |paths| {
            note_sessions.note_touched_files(&note_sid, paths);
        });
        let plan_sessions = Arc::clone(&self.sessions);
        let plan_sid = self.session_id.clone();
        let plan_touch: crate::tool::executor::PlanTouch = Arc::new(move |call| {
            plan_sessions.note_plan_tool_touch(&plan_sid, call);
        });
        let code_host = Some(Arc::new(
            CodeToolHost::new(
                permission.clone(),
                self.base_ctx.clone(),
                params.agent_name.to_string(),
                Arc::clone(&permission_sink),
                data_root.clone(),
                Arc::clone(&write_lock),
                Some(session_reader.clone()),
            )
            .with_file_note(Arc::clone(&file_note))
            .with_plan_touch(Arc::clone(&plan_touch)),
        ));

        let tools_lap = crate::telemetry::latency::lap("build_tool_list");
        let tools = build_tool_list_with_resolution(
            &params.runtime,
            Some(params.resolution.clone()),
            &params.agent_name,
            params.depth,
            params.cancel.clone(),
            &params.parent_session_id,
            Arc::clone(&params.sessions),
            code_host,
        )
        .await?;
        tools_lap.done();

        let tool_names: Vec<&str> = tools.iter().map(|t| t.name()).collect();
        tracing::debug!(
            target: "litecode.debug.startup",
            tools_count = tool_names.len(),
            tools = ?tool_names,
            agent = %params.agent_name,
            "agent initialized (lazy)"
        );

        let runtime_ctx = Arc::new(RuntimeContext::new(
            tools,
            permission,
            self.base_ctx.clone(),
            params.agent_name.to_string(),
            permission_sink,
            params.cancel.clone(),
            data_root,
            spill_threshold,
            write_lock,
            Some(session_reader),
        ));
        let mut tool_pipeline = ToolPipeline::new(Arc::clone(&runtime_ctx));
        tool_pipeline.bind_session(self.session_id.clone());
        tool_pipeline.set_file_note(file_note);
        tool_pipeline.set_plan_touch(plan_touch);
        self.runtime_ctx = Some(runtime_ctx);
        self.tool_pipeline = Some(tool_pipeline);
        Ok(())
    }

    /// Snapshot the exact main request shape for a compaction call mode.
    ///
    /// This intentionally reads the live turn binding, assembled instructions,
    /// and active tool schemas. It never falls back to a separate compaction
    /// profile.
    pub fn compaction_request_context(&self) -> Result<crate::llm::CompactionRequestContext> {
        let runtime_ctx = self.runtime_ctx.as_ref().ok_or_else(|| {
            LitecodeError::Config(
                "compaction requires the main turn's active tool set; tooling is not initialized"
                    .into(),
            )
        })?;
        Ok(self.turn_llm.compaction_context(
            self.instructions.clone(),
            runtime_ctx.tool_defs(),
            self.session_id.clone(),
        ))
    }

    pub async fn run(&mut self, user_prompt: &str) -> Result<String> {
        let step_max = self.step_max;
        self.run_with_turn(
            TurnInput::User(UserInput::text(user_prompt)),
            "local-turn",
            step_max,
        )
        .await
    }

    pub async fn run_with_turn(
        &mut self,
        input: TurnInput,
        turn_id: &str,
        step_max: u32,
    ) -> Result<String> {
        let (user_input, wake, wake_anchor) = match input {
            TurnInput::Wake { anchor_user_seq } => (UserInput::text(""), true, anchor_user_seq),
            TurnInput::User(input) => (input, false, None),
        };
        // WP-188 observe-only: TLS session/turn for panic hook + tool audit.
        let data_root_for_diag = self.sessions.data_root_path();
        let _diag_guard = diagnostics::DiagContext::enter(
            data_root_for_diag.clone(),
            self.session_id.clone(),
            turn_id.to_string(),
        );
        diagnostics::note_wire_pointer(&data_root_for_diag, &self.session_id);
        self.latency_turn_start = crate::telemetry::latency::now();
        self.ensure_tooling_initialized().await?;

        // Compaction is session-owned. A new turn starts with a clean
        // same-turn retry flag; any episode still running belongs to the
        // session, not to this turn's runtime.
        *self
            .compaction_episode
            .lock()
            .unwrap_or_else(|error| error.into_inner()) = None;
        self.compaction_failed_this_turn
            .store(false, Ordering::SeqCst);

        tracing::info!(
            session_id = %self.session_id,
            input = %user_input.text,
            images = user_input.images.len(),
            "agent loop start"
        );

        // Fresh per-turn meters (defensive if a prior turn exited without finalize).
        self.turn_token_stats = TurnTokenStats::default();

        self.emit_internal(InternalEvent::TurnStarted {
            turn_id: turn_id.to_string(),
            input: user_input.text.clone(),
            step_max,
        });
        self.emit_internal(InternalEvent::PhaseChanged {
            phase: TurnPhase::Starting,
            step: 1,
        });

        let sid = self.session_id.clone();
        // Propagate begin_turn errors explicitly — a failed load must not start
        // the turn with an empty (silently truncated) transcript.
        let begin_lap = crate::telemetry::latency::lap("begin_turn");
        let mut working = {
            self.sessions
                .apply(
                    &sid,
                    SessionApply::Append(EventDraft {
                        time: chrono::Utc::now().timestamp_millis(),
                        event_type: EventType::TurnStart,
                        data: serde_json::json!({ "turn": turn_id }),
                        surface_op: None,
                        source_seqs: None,
                        ignorable: false,
                        state: crate::session::LogState::Final,
                    }),
                )
                .await?;
            self.context_pipeline.begin_turn_with_id(
                &self.sessions,
                &sid,
                Some(turn_id.to_string()),
            )?
        };
        begin_lap.done();
        if !wake {
            let item = user_message(&user_input.text, &user_input.images);
            working.push(WorkingRow::pending(item));
        }

        // User Items are complete before any model stream. Persist
        // so the working set and disk agree before InFlight begins.
        let fresh_user_seq;
        {
            let commit_lap = crate::telemetry::latency::lap("commit_step.user");
            let commit_outcome = self
                .context_pipeline
                .commit_step(&self.sessions, &self.session_id, &mut working)
                .await?;
            commit_lap.done();
            if commit_outcome.discarded {
                return self
                    .finalize_agent_outcome(
                        turn_id,
                        crate::agent::TurnOutcome::Cancelled {
                            final_text: String::new(),
                        },
                    )
                    .await;
            }
            if commit_outcome.committed {
                self.emit_internal(crate::runtime::observer::InternalEvent::StepCommitted);
            }
            // The file snapshot is named for this user row (`seq + 1`); the
            // knowledge-status reminder takes the next seq.
            fresh_user_seq = if !wake && commit_outcome.committed {
                working
                    .iter()
                    .rev()
                    .find(|row| row.kind() == crate::session::model::SessionKind::ItemUser)
                    .and_then(|row| row.log_seq)
            } else {
                None
            };
            if !wake && commit_outcome.committed {
                self.sessions
                    .append_knowledge_status_for(
                        &self.session_id,
                        self.runtime_handle.workspace_root(),
                    )
                    .await;
            }
            if !commit_outcome.sealed_seqs.is_empty() {
                self.emit_internal(crate::runtime::observer::InternalEvent::BufferRestamp {
                    seqs: commit_outcome.sealed_seqs,
                });
            }
            if let Some(patch) = commit_outcome.preview {
                self.emit_internal(
                    crate::runtime::observer::InternalEvent::SessionPreviewUpdated {
                        preview: patch.user,
                        assistant_preview: patch.assistant,
                        updated_at: patch.updated_at,
                    },
                );
            }
        }

        let (_last_seq, next_seq) = self.sessions.entry_wire_seq_cursor(&self.session_id);
        let user_seq = if wake { wake_anchor } else { fresh_user_seq };
        let anchor_seq = snapshot_stem_for_turn(user_seq, next_seq);
        self.rctx().set_turn_anchor_seq(anchor_seq);

        // Snapshot workspace in parallel with the first LLM call (OpenCode-style
        // git-based snapshot). Must finish before any tool executes -- we do not
        // guess which tools write disk -- and again before snapshot_record_patch.
        let ws = self.rctx().ctx.cwd.clone();
        let snaps = self.rctx().ctx.workspace_paths.snapshots_dir.clone();
        let track_ws = ws.clone();
        let track_snaps = snaps.clone();
        let track_sid = self.session_id.clone();
        let track_handle = tokio::task::spawn_blocking(move || {
            // Background: overlaps the first LLM call; see `join_wait` for the
            // part that actually blocks the turn.
            let _lap = crate::telemetry::latency::lap("snapshot_track");
            snapshot::snapshot_track(&track_ws, &track_snaps, &track_sid, anchor_seq)
        });
        {
            let mut slot = self
                .pending_snapshot_track
                .lock()
                .expect("pending_snapshot_track lock poisoned");
            *slot = Some(track_handle);
        }

        tracing::info!(
            item_count = self.context_pipeline.working_set().len(),
            anchor_seq,
            "session transcript loaded"
        );

        self.emit_todo_progress();
        self.emit_plan_changed();

        let outcome = {
            let observer = Arc::clone(&self.observer);
            let sink: Arc<dyn Fn(crate::llm::reconnect::LlmReconnect) + Send + Sync> =
                Arc::new(move |notice| {
                    observer.on_internal(InternalEvent::LlmReconnect(notice));
                });
            crate::llm::reconnect::scope(sink, crate::agent::run(self)).await
        };
        let should_commit = matches!(
            outcome,
            TurnOutcome::Completed { .. } | TurnOutcome::MaxSteps { .. }
        );
        // Persist the final turn delta before TurnCompleted so the DB already
        // contains the whole turn when the event lands. On failure, seal rows
        // still in flight and return: this path skips `finalize_agent_outcome`.
        if should_commit
            && self
                .context_pipeline
                .working_set()
                .iter()
                .any(|row| row.log_seq.is_none())
        {
            let mut pending = self.context_pipeline.working_set();
            let commit_outcome = match self
                .context_pipeline
                .commit_step(&self.sessions, &self.session_id, &mut pending)
                .await
            {
                Ok(outcome) => outcome,
                Err(error) => {
                    self.seal_rows_still_in_flight().await;
                    return Err(error);
                }
            };
            if !commit_outcome.discarded {
                if commit_outcome.committed {
                    self.emit_internal(crate::runtime::observer::InternalEvent::StepCommitted);
                }
                if !commit_outcome.sealed_seqs.is_empty() {
                    self.emit_internal(crate::runtime::observer::InternalEvent::BufferRestamp {
                        seqs: commit_outcome.sealed_seqs,
                    });
                }
                if let Some(patch) = commit_outcome.preview {
                    self.emit_internal(
                        crate::runtime::observer::InternalEvent::SessionPreviewUpdated {
                            preview: patch.user,
                            assistant_preview: patch.assistant,
                            updated_at: patch.updated_at,
                        },
                    );
                }
            }
        }

        // Idle + TurnCompleted before workspace patch so Running never spans patch I/O.
        let finalize_result = self.finalize_agent_outcome(turn_id, outcome).await;

        // Ensure track finished even when the turn had no tools (join is idempotent).
        self.await_pending_snapshot_track().await;

        // OpenCode-style: record which paths changed this turn (file-level revert).
        let patch_ws = ws.clone();
        let patch_snaps = snaps.clone();
        let patch_sid = self.session_id.clone();
        let patch_result = tokio::task::spawn_blocking(move || {
            snapshot::snapshot_record_patch(&patch_ws, &patch_snaps, &patch_sid, anchor_seq)
        })
        .await;
        match patch_result {
            Ok(Ok(patch)) if patch.track_failed => {
                tracing::warn!(
                    anchor_seq,
                    "snapshot_record_patch wrote track_failed marker"
                );
                self.emit_internal(InternalEvent::SnapshotNotice {
                    level: "warn".into(),
                    message: format!(
                        "Workspace snapshot unavailable for this turn (anchor {anchor_seq}); file revert will fail"
                    ),
                });
            }
            Ok(Ok(_)) => {}
            Ok(Err(e)) => {
                tracing::warn!(%e, anchor_seq, "snapshot_record_patch failed");
                self.emit_internal(InternalEvent::SnapshotNotice {
                    level: "warn".into(),
                    message: format!(
                        "Workspace snapshot patch record failed (anchor {anchor_seq}): {e}"
                    ),
                });
            }
            Err(e) => {
                tracing::warn!(%e, anchor_seq, "snapshot_record_patch join failed");
                self.emit_internal(InternalEvent::SnapshotNotice {
                    level: "warn".into(),
                    message: format!(
                        "Workspace snapshot patch record failed (anchor {anchor_seq}): {e}"
                    ),
                });
            }
        }

        let max_seq = snapshot::max_file_revert_seq(&snaps, &self.session_id);
        self.emit_internal(InternalEvent::FileRevertUpdated { max_seq });

        tracing::info!(
            session_id = %self.session_id,
            total_items = self.context_pipeline.working_set().len(),
            "agent loop complete"
        );
        // A turn ending or being cancelled does not cancel the session-owned
        // episode: only revert/delete do.
        self.context_pipeline.end_turn();
        finalize_result
    }
}

/// Map a turn-ending `LitecodeError` to the in-memory `TurnErrorKind` carried on
/// `InternalEvent::TurnCompleted` (ISSUE-036 emit). Not persisted; Session WP-069
/// consumes this instead of matching `final_text`.
fn turn_error_kind(err: &LitecodeError) -> Option<TurnErrorKind> {
    match err {
        LitecodeError::CompactionFailed | LitecodeError::CompactionUnverified(_) => {
            Some(TurnErrorKind::CompactionFailed)
        }
        LitecodeError::CompactionFailure { kind, .. } => Some(match kind {
            CompactionFailureKind::SummaryFinish => TurnErrorKind::CompactionSummaryFinish,
            CompactionFailureKind::Quality => TurnErrorKind::CompactionQuality,
            CompactionFailureKind::Transport => TurnErrorKind::CompactionTransport,
        }),
        _ => None,
    }
}

#[cfg(test)]
mod pending_snapshot_tests {}

#[cfg(test)]
mod domain_cursor_tests {
    use super::*;
    use crate::config::DocId;
    use crate::config::resolved::resolve_without_catalog;
    use crate::config::schema::{AgentProfile, AgentRole, GlobalSettings};

    fn runtime_with_cursors(
        root: &std::path::Path,
        global: Arc<AtomicU64>,
        workspace: Arc<AtomicU64>,
    ) -> RuntimeHandle {
        let mut settings = GlobalSettings::default();
        settings.agents.insert(
            "default".into(),
            AgentProfile {
                role: AgentRole::Primary,
                model_ref: "default".into(),
                ..Default::default()
            },
        );
        let workspace_state = WorkspaceState::new(root);
        let resolved = resolve_without_catalog(settings, workspace_state.clone());
        let service = crate::workspace::WorkspaceService::new(root.to_path_buf()).unwrap();
        let engines = Arc::new(WorkspaceEngines::new());
        let ide = IdeBaseHandle::new(
            service,
            Arc::clone(&engines),
            Arc::new(crate::terminal::TerminalHub::new()),
        );
        RuntimeHandle::new(
            resolved,
            "default".into(),
            workspace_state,
            Arc::new(EngineManager::new()),
            engines,
            ide,
            global,
            root.join("global.db"),
        )
        .with_workspace_revision(workspace)
    }

    /// A workspace-only commit must leave the global dirty marker set.
    #[test]
    fn workspace_docs_do_not_clear_the_global_cursor() {
        let root = tempfile::TempDir::new().unwrap();
        let global = Arc::new(AtomicU64::new(0));
        let mut runtime =
            runtime_with_cursors(root.path(), Arc::clone(&global), Arc::new(AtomicU64::new(0)));

        global.fetch_add(1, Ordering::AcqRel);
        runtime
            .apply(&[DocId::CustomToolsWorkspace])
            .expect("a workspace-only commit is not a global apply");
        assert_eq!(
            runtime.loaded_global_revision.load(Ordering::Acquire),
            0,
            "global stays dirty for the next real global sync"
        );
        assert!(
            runtime.global_revision.load(Ordering::Acquire)
                > runtime.loaded_global_revision.load(Ordering::Acquire)
        );
    }

    /// A global-only commit must leave the workspace dirty marker set, including
    /// commits that landed between construction and cursor binding.
    #[test]
    fn global_docs_do_not_clear_the_workspace_cursor() {
        let root = tempfile::TempDir::new().unwrap();
        let workspace = Arc::new(AtomicU64::new(0));
        let mut runtime =
            runtime_with_cursors(root.path(), Arc::new(AtomicU64::new(0)), Arc::clone(&workspace));

        workspace.fetch_add(1, Ordering::AcqRel);
        runtime
            .apply(&[DocId::Agents])
            .expect("a global-only commit is not a workspace apply");
        assert_eq!(
            runtime.loaded_workspace_revision.load(Ordering::Acquire),
            0,
            "the workspace cursor stays dirty until a workspace sync runs"
        );
    }
}

#[cfg(test)]
mod turn_error_kind_tests {
    use super::turn_error_kind;
    use crate::runtime::observer::TurnErrorKind;
    use crate::types::{CompactionFailureKind, LitecodeError};

    #[test]
    fn structured_compaction_failure_preserves_turn_error_subtype() {
        let error = LitecodeError::CompactionFailure {
            kind: CompactionFailureKind::Quality,
            detail: "summary rejected".into(),
        };
        assert!(matches!(
            turn_error_kind(&error),
            Some(TurnErrorKind::CompactionQuality)
        ));
    }

    #[test]
    fn transport_failure_is_not_mistaken_for_compaction() {
        assert!(turn_error_kind(&LitecodeError::Llm("network down".into())).is_none());
    }
}
