//! Per-process language server: document sync on top of multiplexed JSON-RPC.

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Instant;

use serde_json::Value;
use tokio::io::BufReader;
use tokio::process::{Child, Command};
use tokio::sync::broadcast;
use tokio::time::Duration;

use crate::conn::{self, LspDiagnosticEvent, LspIo};
use crate::format::extract_locations;
use crate::install::LanguageServerBinary;
use crate::status::{LspInstanceStatus, LspLifecycle};
use crate::uri::{file_to_uri, publish_diagnostics_uri_matches};
use crate::error::{Error as LitecodeError, Result};

/// Max automatic restarts after unexpected exit within the cooldown window.
pub(crate) const MAX_AUTO_RESTARTS: u32 = 2;
/// A server that survived at least this long is a healthy start: its exit
/// resets the restart budget (only rapid crash loops count against it).
pub(crate) const RESTART_COOLDOWN: Duration = Duration::from_secs(60);

/// How long one call may wait for an index that is still being built.
///
/// A call that starts a server also answers from it: an index reported as
/// building gets this long to produce data before the call says the server is
/// still starting. Test seam: `LITECODE_LSP_INDEX_WAIT_MS` overrides both
/// budgets.
pub(crate) const INDEX_WAIT_BUDGET: Duration = Duration::from_secs(20);
/// A server with no index report, or one already settled, answers at once;
/// keep its wait brief so a genuinely empty result returns quickly.
pub(crate) const INDEX_WAIT_BUDGET_WARM: Duration = Duration::from_secs(6);
/// A server younger than this is treated as cold even before it reports
/// anything: nothing has proven it settled yet.
pub(crate) const COLD_SERVER_WINDOW: Duration = Duration::from_secs(30);
/// How long one call keeps waiting once the server has said it is indexing.
///
/// A server that reports "indexing" is answering for itself; the call hands the
/// result back after this grace so the model can do something else instead of
/// spending the whole budget in here. The grace is paid once per indexing epoch
/// per server process: every later call in the same epoch returns at once, and
/// a restarted server starts a new epoch. Only a server that never reports a
/// state is worth the full budget — there the wait is the only way to learn
/// anything.
pub(crate) const INDEX_GRACE: Duration = Duration::from_secs(3);

/// `LITECODE_LSP_INDEX_WAIT_MS` overrides the index wait, for tests that must
/// not sit out the production budget.
fn index_wait_override() -> Option<Duration> {
    std::env::var("LITECODE_LSP_INDEX_WAIT_MS")
        .ok()
        .and_then(|raw| raw.trim().parse::<u64>().ok())
        .map(Duration::from_millis)
}
const MAX_LSP_STDERR_BYTES: usize = 64 * 1024;

const SEMANTIC_TOKEN_TYPES: &[&str] = &[
    "namespace",
    "type",
    "class",
    "enum",
    "interface",
    "struct",
    "typeParameter",
    "parameter",
    "variable",
    "property",
    "enumMember",
    "event",
    "function",
    "method",
    "macro",
    "keyword",
    "modifier",
    "comment",
    "string",
    "number",
    "regexp",
    "operator",
    "decorator",
];
const SEMANTIC_TOKEN_MODIFIERS: &[&str] = &[
    "declaration",
    "definition",
    "readonly",
    "static",
    "deprecated",
    "abstract",
    "async",
    "modification",
    "documentation",
    "defaultLibrary",
];

fn append_stderr_rotated(buf: &mut Vec<u8>, line: &[u8]) {
    buf.extend_from_slice(line);
    if buf.len() > MAX_LSP_STDERR_BYTES {
        let excess = buf.len() - MAX_LSP_STDERR_BYTES;
        buf.drain(..excess);
    }
}

pub(crate) struct OpenDocEntry {
    pub(crate) uri: String,
    opened_at: Instant,
}

const MAX_OPEN_DOCS: usize = 20;
const MIN_OPEN_DURATION: Duration = Duration::from_secs(30);
const POST_INIT_DRAIN_QUIET: Duration = Duration::from_millis(150);

/// What we actually know about the server's index. `Unknown` is not `Ready`:
/// a server that never reported status must not produce a confident miss.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IndexReadiness {
    Ready,
    Indexing,
    Unknown,
    /// The server reported that its own load failed (a cargo workspace
    /// conflict, a missing component, ...). Empty semantic results are not
    /// evidence of absence in this state.
    Degraded,
}

impl IndexReadiness {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Ready => "ok",
            Self::Indexing => "partial",
            Self::Unknown => "unknown",
            Self::Degraded => "degraded",
        }
    }
}

struct DocState {
    open_docs: VecDeque<OpenDocEntry>,
    open_docs_set: HashSet<String>,
    /// Version sent to the language server (restarts at 1 after didClose).
    document_versions: HashMap<String, i32>,
    /// Monotonic hub revision; never reused after eviction/close.
    document_hub_revs: HashMap<String, i32>,
    document_text: HashMap<String, String>,
    uri_gates: HashMap<String, Arc<tokio::sync::Mutex<()>>>,
    next_hub_rev: i32,
}

impl DocState {
    fn new() -> Self {
        Self {
            open_docs: VecDeque::new(),
            open_docs_set: HashSet::new(),
            document_versions: HashMap::new(),
            document_hub_revs: HashMap::new(),
            document_text: HashMap::new(),
            uri_gates: HashMap::new(),
            next_hub_rev: 1,
        }
    }

    fn bump_hub_rev(&mut self, uri: &str) -> i32 {
        let rev = self.next_hub_rev;
        self.next_hub_rev = self.next_hub_rev.saturating_add(1);
        self.document_hub_revs.insert(uri.to_string(), rev);
        rev
    }

    fn gate(&mut self, uri: &str) -> Arc<tokio::sync::Mutex<()>> {
        self.uri_gates
            .entry(uri.to_string())
            .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(())))
            .clone()
    }
}

pub(crate) struct LspServer {
    pub(crate) _command: String,
    child: tokio::sync::Mutex<Child>,
    pub(crate) io: Arc<LspIo>,
    docs: tokio::sync::Mutex<DocState>,
    pub(crate) stderr_buf: Arc<tokio::sync::Mutex<Vec<u8>>>,
    pub(crate) spawned_at: Instant,
    pub(crate) restart_count: u32,
    /// Set once a call has spent the short grace on this process's current
    /// indexing epoch. Cleared when the server reports that indexing settled.
    ///
    /// It belongs to the instance, not to the hub: the fact is about one
    /// process's index build. The hub drops the instance whenever a server
    /// restarts, is killed, or is stopped, and spawns a new one, so a fresh
    /// process starts here at `false` and never inherits the previous
    /// process's epoch. On the hub, a restart would read as "already paid" and
    /// every call after it would be told "still indexing" with nothing to
    /// wait for.
    index_grace_spent: std::sync::atomic::AtomicBool,
    server_capabilities: std::sync::Mutex<Value>,
}

impl LspServer {
    pub(crate) async fn spawn(
        binary: &LanguageServerBinary,
        root_path: &Path,
        diag_tx: Option<broadcast::Sender<LspDiagnosticEvent>>,
    ) -> Result<Self> {
        let (program, args) =
            crate::install::ls_program_and_args(&binary.path, &binary.arguments);
        let mut cmd = Command::new(&program);
        cmd.args(&args)
            // Error paths that drop the Child without `shutdown()` must not
            // leak the process.
            .kill_on_drop(true)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .current_dir(root_path);
        #[cfg(windows)]
        {
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }

        if let Some(env) = &binary.env {
            for (k, v) in env {
                cmd.env(k, v);
            }
        }

        let mut child = cmd.spawn().map_err(|e| {
            LitecodeError::ToolExecution(format!(
                "failed to spawn language server '{}': {e}",
                binary.path.display()
            ))
        })?;
        // Kernel-level tie: if this process dies without graceful shutdown,
        // the child is killed anyway (Windows Job Object; no-op elsewhere).
        crate::process::bind_child_to_parent(child.id().unwrap_or(0));

        let stderr_buf: Arc<tokio::sync::Mutex<Vec<u8>>> =
            Arc::new(tokio::sync::Mutex::new(Vec::new()));
        if let Some(stderr) = child.stderr.take() {
            let buf = stderr_buf.clone();
            tokio::spawn(async move {
                let mut r = BufReader::new(stderr);
                let mut line = String::new();
                loop {
                    line.clear();
                    match tokio::io::AsyncBufReadExt::read_line(&mut r, &mut line).await {
                        Ok(0) => break,
                        Ok(_) => {
                            let trimmed = line.trim();
                            if !trimmed.is_empty() {
                                tracing::debug!(stderr = %trimmed, "LSP stderr");
                                let mut buf = buf.lock().await;
                                append_stderr_rotated(&mut buf, line.as_bytes());
                            }
                        }
                        Err(_) => break,
                    }
                }
            });
        }

        let stdin = child.stdin.take().expect("stdin");
        let stdout = child.stdout.take().expect("stdout");
        let pid = child.id().unwrap_or(0);
        let io = LspIo::start(stdin, stdout, pid, diag_tx);
        let command = binary.path.to_string_lossy().to_string();
        let server = Self {
            _command: command,
            child: tokio::sync::Mutex::new(child),
            io,
            docs: tokio::sync::Mutex::new(DocState::new()),
            stderr_buf: stderr_buf.clone(),
            spawned_at: Instant::now(),
            restart_count: 0,
            index_grace_spent: std::sync::atomic::AtomicBool::new(false),
            server_capabilities: std::sync::Mutex::new(Value::Null),
        };

        let root_uri = file_to_uri(root_path);
        if let Err(e) = server.initialize(&root_uri, root_path).await {
            let stderr_content = {
                let buf = server.stderr_buf.lock().await;
                String::from_utf8_lossy(&buf).to_string()
            };
            server.kill_child();
            let detail = if stderr_content.is_empty() {
                format!("LSP initialize failed: {e}")
            } else {
                format!("LSP initialize failed: {e}\nstderr:\n{stderr_content}")
            };
            return Err(LitecodeError::ToolExecution(detail));
        }
        tokio::time::sleep(POST_INIT_DRAIN_QUIET).await;
        if let Ok(mut g) = server.io.lifecycle.lock() {
            *g = LspLifecycle::Running;
        }
        Ok(server)
    }

    #[allow(dead_code)]
    pub(crate) fn mark_failed(&self, err: impl Into<String>) {
        self.io.mark_failed(err);
    }

    pub(crate) fn is_process_alive(&self) -> bool {
        if self.io.io_failed.load(Ordering::SeqCst) {
            return false;
        }
        let Ok(mut child) = self.child.try_lock() else {
            return true;
        };
        match child.try_wait() {
            Ok(None) => true,
            Ok(Some(_)) => {
                self.io.mark_failed("language server process exited");
                false
            }
            Err(e) => {
                self.io
                    .mark_failed(format!("language server process wait failed: {e}"));
                false
            }
        }
    }

    pub(crate) fn lifecycle(&self) -> LspLifecycle {
        self.io
            .lifecycle
            .lock()
            .map(|g| *g)
            .unwrap_or(LspLifecycle::Failed)
    }

    pub(crate) fn last_error(&self) -> Option<String> {
        self.io.last_error.lock().ok().and_then(|g| g.clone())
    }

    pub(crate) fn watchdog_kill(&self) -> bool {
        self.io.watchdog_kill.load(Ordering::SeqCst)
    }

    pub(crate) fn status_snapshot(&self, project_root: &Path) -> LspInstanceStatus {
        LspInstanceStatus {
            command: self._command.clone(),
            project_root: project_root.display().to_string(),
            state: self.lifecycle(),
            index_settled: self.io.index_settled.load(Ordering::SeqCst),
            last_error: self.last_error(),
            restart_count: self.restart_count,
        }
    }

    #[allow(dead_code)]
    pub(crate) fn configuration_response(request: &Value) -> Value {
        conn::configuration_response(request)
    }

    /// Deadline for this call's empty-result retries.
    ///
    /// A server that says it is indexing is treated as cold: the call that
    /// started it may legitimately take a while, so it waits. Otherwise the
    /// warm budget keeps an empty answer quick.
    pub(crate) fn index_wait_deadline(&self) -> Instant {
        let cold = self.index_readiness() == IndexReadiness::Indexing
            || self.spawned_at.elapsed() < COLD_SERVER_WINDOW;
        let base = if cold {
            INDEX_WAIT_BUDGET
        } else {
            INDEX_WAIT_BUDGET_WARM
        };
        Instant::now() + index_wait_override().unwrap_or(base)
    }

    /// True when an earlier call in this process already paid the grace for the
    /// current indexing epoch. A later call hands the honest "still indexing"
    /// answer back at once instead of holding the model for the same seconds
    /// again, so the time can go to a different tool.
    fn index_grace_spent(&self) -> bool {
        self.index_grace_spent.load(Ordering::SeqCst)
    }

    fn mark_index_grace_spent(&self) {
        self.index_grace_spent.store(true, Ordering::SeqCst);
    }

    /// A new epoch (the server reported that indexing settled) gets its own
    /// grace; nothing carries over from the previous one.
    fn clear_index_grace(&self) {
        self.index_grace_spent.store(false, Ordering::SeqCst);
    }

    /// The server's own words for a load failure, if it reported one.
    pub(crate) fn index_health_message(&self) -> Option<String> {
        self.io.index_health_message()
    }

    pub(crate) fn index_readiness(&self) -> IndexReadiness {
        if self.io.index_degraded.load(Ordering::SeqCst) {
            IndexReadiness::Degraded
        } else if self.io.index_settled.load(Ordering::SeqCst) {
            IndexReadiness::Ready
        } else if self.io.index_status_seen.load(Ordering::SeqCst) {
            IndexReadiness::Indexing
        } else {
            IndexReadiness::Unknown
        }
    }

    /// Diagnostics for the agent tool.
    ///
    /// - server not running → `Err` "index not ready" (tool maps to `unavailable`);
    /// - a publish covering the synced version arrived within `budget` → those diagnostics;
    /// - nothing published and the server is still indexing → `Err` (unavailable);
    /// - nothing published and readiness is Ready or Unknown → empty success.
    ///   The tool surfaces Unknown as a warning, never as a confident miss.
    pub(crate) async fn wait_file_diagnostics_gated(
        &self,
        uri: &str,
        budget: Duration,
    ) -> Result<Value> {
        if !self.is_running() {
            return Err(index_not_ready_error("textDocument/publishDiagnostics"));
        }
        let diags = self.io.wait_diagnostics(uri, budget).await;
        let fresh = self.io.diagnostics_are_current(uri);
        if !fresh && self.index_readiness() == IndexReadiness::Degraded {
            return Err(index_degraded_error(
                self.io.index_health_message().as_deref(),
            ));
        }
        match diagnostics_gate(self.is_running(), fresh, self.index_readiness()) {
            DiagnosticsGate::Fresh => Ok(diags),
            DiagnosticsGate::SettledEmpty => Ok(Value::Array(vec![])),
            DiagnosticsGate::NotReady => {
                Err(index_not_ready_error("textDocument/publishDiagnostics"))
            }
        }
    }

    /// Navigate with empty-result retries, bounded by `deadline`.
    ///
    /// An empty result on a server whose index is still being built is not an
    /// answer: the same call that started the server keeps asking until it gets
    /// data or runs out of time. Running out of time while the server says
    /// `Indexing` is reported as "still starting", never as a confirmed miss.
    pub(crate) async fn request_nav_with_retry(
        &self,
        method: &str,
        params: Value,
        deadline: Instant,
    ) -> Result<(crate::conn::LspReply, IndexReadiness)> {
        use crate::conn::LspReply;

        // ContentModified ends the call at once (no resend; ISSUE-047).
        let mut result = match self.send_request_outcome(method, params.clone()).await? {
            LspReply::Value(v) => v,
            LspReply::ContentModified => {
                return Ok((LspReply::ContentModified, self.index_readiness()));
            }
        };
        if !nav_empty(method, &result) {
            return Ok((LspReply::Value(result), self.index_readiness()));
        }
        let mut readiness = self.index_readiness();
        if readiness == IndexReadiness::Degraded {
            // Nothing to retry against: the server already said its load failed.
            return Ok((LspReply::Value(result), IndexReadiness::Degraded));
        }
        if readiness == IndexReadiness::Ready {
            self.clear_index_grace();
            return Ok((LspReply::Value(result), IndexReadiness::Ready));
        }
        // The server already said it is indexing and an earlier call in this
        // process paid the grace for this epoch: answer at once. The model can
        // use the time on another tool and ask again when the index is ready.
        if readiness == IndexReadiness::Indexing && self.index_grace_spent() {
            return Err(index_not_ready_error(method));
        }

        let mut backoff = Duration::from_millis(250);
        let mut indexing_since: Option<Instant> = None;
        loop {
            // A server that says it is indexing is answering for itself: wait a
            // short grace, then hand the call back instead of burning the whole
            // budget on a build that may take a minute.
            if indexing_since.is_some_and(|since| since.elapsed() >= INDEX_GRACE) {
                self.mark_index_grace_spent();
                break;
            }
            let now = Instant::now();
            if now >= deadline {
                break;
            }
            // Never sleep past the grace: the call should hand back as soon as
            // the short wait it promised is over.
            let mut wait = backoff.min(deadline - now);
            if let Some(since) = indexing_since {
                wait = wait.min(INDEX_GRACE.saturating_sub(since.elapsed()));
            }
            tokio::time::sleep(wait).await;
            result = match self.send_request_outcome(method, params.clone()).await? {
                LspReply::Value(v) => v,
                LspReply::ContentModified => {
                    return Ok((LspReply::ContentModified, self.index_readiness()));
                }
            };
            if !nav_empty(method, &result) {
                return Ok((LspReply::Value(result), self.index_readiness()));
            }
            readiness = self.index_readiness();
            if readiness == IndexReadiness::Ready {
                self.clear_index_grace();
                return Ok((LspReply::Value(result), readiness));
            }
            if readiness == IndexReadiness::Indexing {
                // Another call spent the grace for this epoch while we waited.
                if self.index_grace_spent() {
                    break;
                }
                indexing_since.get_or_insert_with(Instant::now);
            }
            backoff = (backoff * 2).min(Duration::from_secs(2));
        }

        let readiness = self.index_readiness();
        if readiness == IndexReadiness::Indexing {
            Err(index_not_ready_error(method))
        } else {
            // The server never told us where it is. An empty result is not
            // evidence of absence; let the tool report `unknown` instead of
            // silently claiming "not found".
            Ok((LspReply::Value(result), IndexReadiness::Unknown))
        }
    }

    pub(crate) async fn send_request(&self, method: &str, params: Value) -> Result<Value> {
        self.send_request_id(method, params, None).await
    }

    pub(crate) async fn send_request_id(
        &self,
        method: &str,
        params: Value,
        rpc_id: Option<u64>,
    ) -> Result<Value> {
        // ContentModified → default (empty) result, never retried (ISSUE-047;
        // see `LspIo::request_outcome` for the vscode-languageclient source).
        Ok(self
            .io
            .request_outcome(method, params, rpc_id)
            .await?
            .into_value())
    }

    /// Like [`send_request`](Self::send_request) but keeps the ContentModified
    /// signal so callers can say "server is updating, result may be incomplete".
    pub(crate) async fn send_request_outcome(
        &self,
        method: &str,
        params: Value,
    ) -> Result<crate::conn::LspReply> {
        self.io.request_outcome(method, params, None).await
    }

    /// Wait until in-flight didOpen/didChange for `uri` has been enqueued, then
    /// send the request without holding the gate (so other requests can overlap).
    #[allow(dead_code)]
    pub(crate) async fn send_request_synced(
        &self,
        uri: &str,
        method: &str,
        params: Value,
        rpc_id: Option<u64>,
    ) -> Result<Value> {
        self.send_request_at_rev(uri, None, method, params, rpc_id)
            .await
    }

    /// File-scoped request bound to a hub revision. Stale in-flight work is
    /// discarded (Null) when the document moved on — prefer silence to a wrong hit.
    pub(crate) async fn send_request_at_rev(
        &self,
        uri: &str,
        want_rev: Option<i32>,
        method: &str,
        params: Value,
        rpc_id: Option<u64>,
    ) -> Result<Value> {
        {
            let gate = self.uri_gate(uri).await;
            let _g = gate.lock().await;
        }
        if let Some(want) = want_rev
            && self.hub_rev(uri).await != Some(want)
        {
            return Ok(Value::Null);
        }
        let result = self.send_request_id(method, params, rpc_id).await?;
        if let Some(want) = want_rev
            && self.hub_rev(uri).await != Some(want)
        {
            return Ok(Value::Null);
        }
        Ok(result)
    }

    pub(crate) async fn hub_rev(&self, uri: &str) -> Option<i32> {
        let docs = self.docs.lock().await;
        docs.document_hub_revs
            .iter()
            .find(|(k, _)| publish_diagnostics_uri_matches(k, uri))
            .map(|(_, v)| *v)
    }

    pub(crate) fn is_running(&self) -> bool {
        matches!(self.lifecycle(), LspLifecycle::Running)
    }

    /// Diagnostics covering the last synced LSP version, or an empty array.
    pub(crate) fn fresh_diagnostics_for_uri(&self, uri: &str) -> (bool, Value) {
        if self.io.diagnostics_are_current(uri) {
            (true, self.diagnostics_for_uri(uri))
        } else {
            (false, Value::Array(vec![]))
        }
    }

    pub(crate) async fn diagnostics_snapshot(&self, uri: &str) -> Value {
        let rev = self.hub_rev(uri).await;
        let (fresh, diagnostics) = self.fresh_diagnostics_for_uri(uri);
        serde_json::json!({
            "rev": rev,
            "fresh": fresh,
            "server_ready": self.is_running(),
            "diagnostics": diagnostics,
        })
    }

    pub(crate) async fn send_notification(&self, method: &str, params: Value) -> Result<()> {
        self.io.notify(method, params).await
    }

    pub(crate) async fn initialize(&self, root_uri: &str, root_path: &Path) -> Result<()> {
        let folder_name = root_path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("workspace");
        let folders = serde_json::json!([{
            "uri": root_uri,
            "name": folder_name
        }]);
        self.io.set_workspace_folders(folders.clone());
        let params = serde_json::json!({
            "processId": std::process::id(),
            "rootUri": root_uri,
            "rootPath": root_path.to_string_lossy(),
            "capabilities": {
                // LSP 3.17 general.staleRequestSupport, modeled on
                // vscode-languageserver-node@d91883de client/src/common/client.ts
                // L2140-2144. VS Code lists semantic tokens in
                // retryOnContentModified because its editor re-requests them; this
                // client retries nothing on ContentModified, so the list is empty.
                // cancel: true — we send $/cancelRequest (conn.rs `cancel`).
                "general": {
                    "staleRequestSupport": {
                        "cancel": true,
                        "retryOnContentModified": []
                    }
                },
                "workspace": {
                    "workspaceFolders": true,
                    "configuration": true
                },
                "textDocument": {
                    "synchronization": {
                        "dynamicRegistration": false,
                        "willSave": false,
                        "willSaveWaitUntil": false,
                        "didSave": true
                    },
                    "definition": { "linkSupport": true },
                    "declaration": { "linkSupport": true },
                    "typeDefinition": { "linkSupport": true },
                    "implementation": { "linkSupport": true },
                    "references": {},
                    "hover": { "contentFormat": ["plaintext", "markdown"] },
                    "publishDiagnostics": { "relatedInformation": false },
                    "signatureHelp": {
                        "signatureInformation": {
                            "documentationFormat": ["plaintext", "markdown"],
                            "parameterInformation": { "labelOffsetSupport": true }
                        }
                    },
                    "documentHighlight": {},
                    "selectionRange": {},
                    "linkedEditingRange": {},
                    "inlayHint": {
                        "resolveSupport": {
                            "properties": ["tooltip", "textEdits", "label.location"]
                        }
                    },
                    "codeLens": {},
                    "completion": {
                        "contextSupport": true,
                        "completionItem": {
                            "snippetSupport": false,
                            "documentationFormat": ["plaintext", "markdown"]
                        }
                    },
                    "semanticTokens": {
                        "requests": { "range": false, "full": { "delta": false } },
                        "tokenTypes": SEMANTIC_TOKEN_TYPES,
                        "tokenModifiers": SEMANTIC_TOKEN_MODIFIERS,
                        "formats": ["relative"],
                        "overlappingTokenSupport": false,
                        "multilineTokenSupport": true
                    }
                },
                "window": {
                    "workDoneProgress": true
                },
                "experimental": {
                    "serverStatusNotification": true
                }
            },
            "workspaceFolders": folders
        });
        let init_result = self.send_request("initialize", params).await?;
        if let Ok(mut g) = self.server_capabilities.lock() {
            *g = init_result
                .get("capabilities")
                .cloned()
                .unwrap_or(Value::Null);
        }
        self.send_notification("initialized", serde_json::json!({}))
            .await?;
        self.push_initial_configuration(root_path).await?;
        Ok(())
    }

    pub(crate) async fn push_initial_configuration(&self, root_path: &Path) -> Result<()> {
        let python_path = std::env::var("LITECODE_PYTHON_PATH").ok().or_else(|| {
            let venv = root_path.join(".venv");
            if venv.is_dir() {
                Some(venv.to_string_lossy().to_string())
            } else {
                None
            }
        });

        // Always send workspace/didChangeConfiguration after `initialized`: servers
        // like Pyright leave workspace initialization pending when workspaceFolders
        // is advertised until the first didChangeConfiguration arrives.
        let settings = match python_path {
            Some(python_path) => serde_json::json!({
                "settings": {
                    "python": {
                        "pythonPath": python_path
                    }
                }
            }),
            None => serde_json::json!({ "settings": {} }),
        };
        self.send_notification("workspace/didChangeConfiguration", settings)
            .await?;
        Ok(())
    }

    fn uses_incremental(&self) -> bool {
        let Ok(caps) = self.server_capabilities.lock() else {
            return false;
        };
        match &caps["textDocumentSync"] {
            Value::Number(n) => n.as_i64() == Some(2),
            Value::Object(o) => o.get("change").and_then(|v| v.as_i64()) == Some(2),
            _ => false,
        }
    }

    pub(crate) async fn evict_old_docs(&self) -> Result<()> {
        loop {
            let (uri, should_stop) = {
                let mut docs = self.docs.lock().await;
                if docs.open_docs.len() <= MAX_OPEN_DOCS {
                    break;
                }
                let oldest = &docs.open_docs[0];
                if oldest.opened_at.elapsed() < MIN_OPEN_DURATION {
                    break;
                }
                let entry = docs.open_docs.pop_front().unwrap();
                docs.open_docs_set.remove(&entry.uri);
                docs.document_versions.remove(&entry.uri);
                docs.document_hub_revs.remove(&entry.uri);
                docs.document_text.remove(&entry.uri);
                self.io.forget_uri(&entry.uri);
                (entry.uri, false)
            };
            let _ = should_stop;
            self.send_notification(
                "textDocument/didClose",
                serde_json::json!({ "textDocument": { "uri": uri } }),
            )
            .await?;
        }
        Ok(())
    }

    pub(crate) fn diagnostics_for_uri(&self, uri: &str) -> Value {
        self.io
            .diagnostics_for_uri(uri)
            .unwrap_or(Value::Array(vec![]))
    }

    pub(crate) async fn is_doc_open(&self, uri: &str) -> bool {
        let docs = self.docs.lock().await;
        docs.open_docs_set.contains(uri)
            || docs
                .open_docs_set
                .iter()
                .any(|u| publish_diagnostics_uri_matches(u, uri))
    }

    pub(crate) fn editor_client_caps(&self) -> Value {
        let caps = self
            .server_capabilities
            .lock()
            .map(|g| g.clone())
            .unwrap_or(Value::Null);
        let st = &caps["semanticTokensProvider"];
        let legend = st.get("legend");
        let token_types = legend
            .and_then(|l| l.get("tokenTypes"))
            .and_then(|t| t.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|v| v.as_str().map(|s| Value::String(s.to_string())))
                    .collect::<Vec<_>>()
            })
            .unwrap_or_else(|| {
                SEMANTIC_TOKEN_TYPES
                    .iter()
                    .map(|s| Value::String((*s).to_string()))
                    .collect()
            });
        let token_modifiers = legend
            .and_then(|l| l.get("tokenModifiers"))
            .and_then(|t| t.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|v| v.as_str().map(|s| Value::String(s.to_string())))
                    .collect::<Vec<_>>()
            })
            .unwrap_or_else(|| {
                SEMANTIC_TOKEN_MODIFIERS
                    .iter()
                    .map(|s| Value::String((*s).to_string()))
                    .collect()
            });
        let trigger_characters = caps["completionProvider"]["triggerCharacters"]
            .as_array()
            .map(|arr| {
                arr.iter()
                    .filter_map(|v| v.as_str().map(|s| Value::String(s.to_string())))
                    .collect::<Vec<_>>()
            })
            .filter(|v| !v.is_empty())
            .unwrap_or_else(|| vec![Value::String(".".into())]);
        serde_json::json!({
            "tokenTypes": token_types,
            "tokenModifiers": token_modifiers,
            "triggerCharacters": trigger_characters,
        })
    }

    async fn uri_gate(&self, uri: &str) -> Arc<tokio::sync::Mutex<()>> {
        let mut docs = self.docs.lock().await;
        docs.gate(uri)
    }

    pub(crate) async fn sync_document_from_disk(&self, file_path: &Path, uri: &str) -> Result<i32> {
        let text = std::fs::read_to_string(file_path).map_err(|e| {
            LitecodeError::ToolExecution(format!("read '{}': {e}", file_path.display()))
        })?;
        self.sync_document_from_text(file_path, uri, &text).await
    }

    pub(crate) async fn sync_document_from_text(
        &self,
        file_path: &Path,
        uri: &str,
        text: &str,
    ) -> Result<i32> {
        Ok(self.sync_document_edit(file_path, uri, text, None).await?.0)
    }

    /// Sync the hub document and notify the language server.
    ///
    /// `content_changes` is Monaco/LSP incremental edits when the server
    /// advertised Incremental sync; otherwise the full buffer is sent.
    /// Returns `(hub_rev, lsp_version)`.
    pub(crate) async fn sync_document_edit(
        &self,
        file_path: &Path,
        uri: &str,
        text: &str,
        content_changes: Option<&Value>,
    ) -> Result<(i32, i32)> {
        let gate = self.uri_gate(uri).await;
        let _g = gate.lock().await;
        let (payload, opened, version, hub_rev) = {
            let mut docs = self.docs.lock().await;
            if docs.open_docs_set.contains(uri) {
                if let Some(pos) = docs.open_docs.iter().position(|e| e.uri == uri) {
                    let entry = docs.open_docs.remove(pos).unwrap();
                    docs.open_docs.push_back(entry);
                }
                if docs.document_text.get(uri).map(String::as_str) == Some(text) {
                    let rev = docs.document_hub_revs.get(uri).copied().unwrap_or(0);
                    let version = docs.document_versions.get(uri).copied().unwrap_or(1);
                    return Ok((rev, version));
                }
                let old = docs
                    .document_text
                    .insert(uri.to_string(), text.to_string())
                    .unwrap_or_default();
                let version = docs
                    .document_versions
                    .entry(uri.to_string())
                    .and_modify(|version| *version = version.saturating_add(1))
                    .or_insert(2)
                    .to_owned();
                let hub_rev = docs.bump_hub_rev(uri);
                let changes = incremental_content_changes(
                    self.uses_incremental(),
                    content_changes,
                    &old,
                    text,
                );
                (
                    serde_json::json!({
                        "textDocument": { "uri": uri, "version": version },
                        "contentChanges": changes
                    }),
                    false,
                    version,
                    hub_rev,
                )
            } else {
                let language_id = file_path
                    .extension()
                    .and_then(|e| e.to_str())
                    .map(crate::project_root::lsp_language_id)
                    .unwrap_or("plaintext");
                docs.open_docs.push_back(OpenDocEntry {
                    uri: uri.to_string(),
                    opened_at: Instant::now(),
                });
                docs.open_docs_set.insert(uri.to_string());
                docs.document_versions.insert(uri.to_string(), 1);
                docs.document_text.insert(uri.to_string(), text.to_string());
                let hub_rev = docs.bump_hub_rev(uri);
                (
                    serde_json::json!({
                        "textDocument": {
                            "uri": uri,
                            "languageId": language_id,
                            "version": 1,
                            "text": text,
                        }
                    }),
                    true,
                    1,
                    hub_rev,
                )
            }
        };
        self.io.note_doc_synced(uri, version);
        if opened {
            self.send_notification("textDocument/didOpen", payload)
                .await?;
            self.evict_old_docs().await?;
        } else {
            self.send_notification("textDocument/didChange", payload)
                .await?;
        }
        Ok((hub_rev, version))
    }

    pub(crate) async fn wait_file_diagnostics(&self, uri: &str, budget: Duration) -> Value {
        self.io.wait_diagnostics(uri, budget).await
    }

    pub(crate) fn kill_child(&self) {
        self.io.abort_io();
        if let Ok(mut child) = self.child.try_lock() {
            let _ = child.start_kill();
        }
    }

    pub(crate) async fn shutdown(&self) {
        let open_uris: Vec<String> = {
            let docs = self.docs.lock().await;
            docs.open_docs.iter().map(|e| e.uri.clone()).collect()
        };
        for uri in &open_uris {
            let _ = self
                .send_notification(
                    "textDocument/didClose",
                    serde_json::json!({ "textDocument": { "uri": uri } }),
                )
                .await;
        }
        let _ = tokio::time::timeout(
            Duration::from_secs(5),
            self.send_request("shutdown", serde_json::json!({})),
        )
        .await;
        let _ = self.send_notification("exit", serde_json::json!({})).await;
        self.kill_child();
        self.set_lifecycle(LspLifecycle::Stopped);
    }

    pub(crate) async fn close_doc(&self, uri: &str) -> Result<()> {
        let gate = self.uri_gate(uri).await;
        let _g = gate.lock().await;
        {
            let mut docs = self.docs.lock().await;
            if !docs.open_docs_set.remove(uri) {
                return Ok(());
            }
            docs.open_docs.retain(|e| e.uri != uri);
            docs.document_versions.remove(uri);
            docs.document_hub_revs.remove(uri);
            docs.document_text.remove(uri);
        }
        self.io.forget_uri(uri);
        self.send_notification(
            "textDocument/didClose",
            serde_json::json!({ "textDocument": { "uri": uri } }),
        )
        .await
    }

    pub(crate) fn set_lifecycle(&self, state: LspLifecycle) {
        if let Ok(mut g) = self.io.lifecycle.lock() {
            *g = state;
        }
    }

    pub(crate) fn child_id(&self) -> Option<u32> {
        let pid = self.io.pid.load(Ordering::Relaxed);
        if pid == 0 { None } else { Some(pid) }
    }
}

fn incremental_content_changes(
    uses_incremental: bool,
    content_changes: Option<&Value>,
    old: &str,
    text: &str,
) -> Vec<Value> {
    if uses_incremental {
        if let Some(Value::Array(changes)) = content_changes {
            if !changes.is_empty()
                && changes.iter().all(|c| {
                    c.get("text").and_then(Value::as_str).is_some()
                        && c.get("range").map(lsp_range_is_valid).unwrap_or(false)
                })
            {
                return changes.clone();
            }
        }
        let (end_line, end_col) = eof_position(old);
        vec![serde_json::json!({
            "range": {
                "start": { "line": 0, "character": 0 },
                "end": { "line": end_line, "character": end_col }
            },
            "text": text
        })]
    } else {
        vec![serde_json::json!({ "text": text })]
    }
}

fn lsp_range_is_valid(range: &Value) -> bool {
    range.get("start").and_then(|s| s.get("line")).is_some()
        && range
            .get("start")
            .and_then(|s| s.get("character"))
            .is_some()
        && range.get("end").and_then(|s| s.get("line")).is_some()
        && range.get("end").and_then(|s| s.get("character")).is_some()
}

fn eof_position(text: &str) -> (u32, u32) {
    let mut line = 0u32;
    let mut last_start = 0usize;
    for (i, c) in text.char_indices() {
        if c == '\n' {
            line += 1;
            last_start = i + 1;
        }
    }
    let last = &text[last_start..];
    (line, last.encode_utf16().count() as u32)
}

/// One sentence for a server that reported its own load failure. The reason is
/// the server's own words, so the model sees the real cause instead of
/// "no results".
pub(crate) fn index_degraded_message(reason: Option<&str>) -> String {
    let reason = reason
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(|text| format!(" ({})", text.chars().take(240).collect::<String>()))
        .unwrap_or_default();
    format!(
        "language server reported a problem loading this project{reason}, so it has no semantic \
         results for it: an empty answer is not evidence that the code lacks it. Fix the reported \
         problem (or point the language server at the right project root) and retry."
    )
}

/// Shared degraded error; `tools/lsp.rs` maps the text to `unavailable`.
pub(crate) fn index_degraded_error(reason: Option<&str>) -> LitecodeError {
    LitecodeError::ToolExecution(index_degraded_message(reason))
}

/// Shared "index not ready" error; `tools/lsp.rs` maps the text to `unavailable`.
pub(crate) fn index_not_ready_error(method: &str) -> LitecodeError {
    LitecodeError::ToolExecution(format!(
        "language server is still starting: index not ready (method={method}), so no result \
         was produced. Retry in a few seconds — do not treat this as 'not found'."
    ))
}

/// Empty-result test for [`LspServer::request_nav_with_retry`].
///
/// WP-206 ③: `textDocument/documentSymbol` and `workspace/symbol` count as
/// empty when the result is null or an empty array (their items are
/// `DocumentSymbol`/`SymbolInformation`, not `Location`s, so
/// `extract_locations` would misread a non-empty DocumentSymbol tree as empty).
pub(crate) fn nav_empty(method: &str, result: &Value) -> bool {
    match method {
        "textDocument/hover" => {
            result.is_null()
                || result
                    .get("contents")
                    .map(|c| match c {
                        Value::String(s) => s.trim().is_empty(),
                        Value::Object(o) => o
                            .get("value")
                            .and_then(|v| v.as_str())
                            .map(|s| s.trim().is_empty())
                            .unwrap_or(true),
                        Value::Array(a) => a.is_empty(),
                        _ => true,
                    })
                    .unwrap_or(true)
        }
        "textDocument/documentSymbol" | "workspace/symbol" => match result {
            Value::Null => true,
            Value::Array(a) => a.is_empty(),
            _ => false,
        },
        _ => extract_locations(result).is_empty(),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DiagnosticsGate {
    /// A publish covering the current document version exists.
    Fresh,
    /// Nothing published, but the index is settled or unknown → empty success.
    SettledEmpty,
    /// Not running, or still indexing → `unavailable`.
    NotReady,
}

pub(crate) fn diagnostics_gate(
    server_ready: bool,
    fresh: bool,
    readiness: IndexReadiness,
) -> DiagnosticsGate {
    if !server_ready {
        DiagnosticsGate::NotReady
    } else if fresh {
        DiagnosticsGate::Fresh
    } else if matches!(
        readiness,
        IndexReadiness::Indexing | IndexReadiness::Degraded
    ) {
        DiagnosticsGate::NotReady
    } else {
        DiagnosticsGate::SettledEmpty
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nav_empty_symbols_by_array_len() {
        for m in ["textDocument/documentSymbol", "workspace/symbol"] {
            assert!(nav_empty(m, &Value::Null), "{m} null");
            assert!(nav_empty(m, &serde_json::json!([])), "{m} []");
            // DocumentSymbol tree has no uri/location — still non-empty.
            let tree = serde_json::json!([{ "name": "main", "kind": 12,
                "range": { "start": { "line": 0, "character": 0 }, "end": { "line": 1, "character": 0 } },
                "selectionRange": { "start": { "line": 0, "character": 3 }, "end": { "line": 0, "character": 7 } } }]);
            assert!(!nav_empty(m, &tree), "{m} tree");
        }
        // Location-based methods unchanged.
        assert!(nav_empty("textDocument/definition", &serde_json::json!([])));
        assert!(nav_empty("textDocument/hover", &Value::Null));
    }

    #[test]
    fn diagnostics_gate_table() {
        use DiagnosticsGate::*;
        use IndexReadiness::*;
        // not running → unavailable regardless of cache
        assert_eq!(diagnostics_gate(false, true, Ready), NotReady);
        assert_eq!(diagnostics_gate(false, false, Unknown), NotReady);
        // running + published → real result
        assert_eq!(diagnostics_gate(true, true, Indexing), Fresh);
        assert_eq!(diagnostics_gate(true, true, Ready), Fresh);
        // running, not yet published: indexing → unavailable;
        // ready or unknown → empty success (the tool warns for unknown)
        assert_eq!(diagnostics_gate(true, false, Indexing), NotReady);
        assert_eq!(diagnostics_gate(true, false, Ready), SettledEmpty);
        assert_eq!(diagnostics_gate(true, false, Unknown), SettledEmpty);
    }

    #[test]
    fn index_not_ready_error_maps_to_unavailable_wording() {
        let msg = index_not_ready_error("workspace/symbol").to_string();
        assert!(msg.contains("index not ready"), "{msg}");
        assert!(msg.contains("workspace/symbol"), "{msg}");
    }

    /// Regression test for Pyright 1.1.403 hang: when `capabilities.workspace.workspaceFolders`
    /// is advertised, Pyright leaves workspace initialization pending until the client sends
    /// `workspace/didChangeConfiguration`, then issues `workspace/configuration` and
    /// `workspace/workspaceFolders` requests before answering `textDocument/documentSymbol`.
    #[tokio::test]
    async fn pyright_style_init_sends_did_change_configuration_and_answers_document_symbol() {
        let dir = tempfile::tempdir().unwrap();
        let (io, mut outbound_rx) = LspIo::new_for_test();
        let child = {
            #[cfg(windows)]
            let mut cmd = {
                let mut c = Command::new("cmd");
                c.args(["/C", "exit", "0"]);
                c
            };
            #[cfg(not(windows))]
            let mut cmd = {
                let mut c = Command::new("true");
                c
            };
            cmd.stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .spawn()
                .expect("spawn dummy child")
        };

        let server = LspServer {
            _command: "pyright-langserver --stdio".into(),
            child: tokio::sync::Mutex::new(child),
            io: Arc::clone(&io),
            docs: tokio::sync::Mutex::new(DocState::new()),
            stderr_buf: Arc::new(tokio::sync::Mutex::new(Vec::new())),
            spawned_at: Instant::now(),
            restart_count: 0,
            index_grace_spent: std::sync::atomic::AtomicBool::new(false),
            server_capabilities: std::sync::Mutex::new(Value::Null),
        };

        let root_uri = file_to_uri(dir.path());
        let expected_uri = root_uri.clone();
        let mock_io = Arc::clone(&io);
        let mock_server = tokio::spawn(async move {
            let mut saw_initialized = false;
            let mut saw_did_change_cfg = false;
            let mut cfg_acked = false;
            let mut wf_acked = false;
            let mut queued_doc_sym: Option<u64> = None;

            while let Some(msg) = outbound_rx.recv().await {
                if let Some(method) = msg.get("method").and_then(Value::as_str) {
                    match method {
                        "initialize" => {
                            assert_eq!(msg["params"]["capabilities"]["workspace"]["workspaceFolders"], true);
                            assert_eq!(msg["params"]["capabilities"]["workspace"]["configuration"], true);
                            let id = msg["id"].as_u64().unwrap();
                            conn::dispatch_message(
                                &mock_io,
                                &serde_json::json!({
                                    "jsonrpc": "2.0",
                                    "id": id,
                                    "result": { "capabilities": { "documentSymbolProvider": true } }
                                }),
                            );
                        }
                        "initialized" => {
                            saw_initialized = true;
                        }
                        "workspace/didChangeConfiguration" => {
                            assert!(saw_initialized, "didChangeConfiguration must follow initialized");
                            saw_did_change_cfg = true;
                            // Mimic Pyright requesting workspace/configuration and workspace/workspaceFolders.
                            let cfg_ack = conn::dispatch_message(
                                &mock_io,
                                &serde_json::json!({
                                    "jsonrpc": "2.0",
                                    "id": 9001,
                                    "method": "workspace/configuration",
                                    "params": {
                                        "items": [
                                            { "scopeUri": expected_uri, "section": "python" },
                                            { "scopeUri": expected_uri, "section": "python.analysis" },
                                            { "scopeUri": expected_uri, "section": "pyright" }
                                        ]
                                    }
                                }),
                            )
                            .expect("client must answer workspace/configuration");
                            assert_eq!(cfg_ack["result"].as_array().unwrap().len(), 3);
                            cfg_acked = true;

                            let wf_ack = conn::dispatch_message(
                                &mock_io,
                                &serde_json::json!({
                                    "jsonrpc": "2.0",
                                    "id": 9002,
                                    "method": "workspace/workspaceFolders",
                                    "params": null
                                }),
                            )
                            .expect("client must answer workspace/workspaceFolders");
                            assert_eq!(wf_ack["result"][0]["uri"], expected_uri);
                            wf_acked = true;

                            if let Some(doc_id) = queued_doc_sym.take() {
                                conn::dispatch_message(
                                    &mock_io,
                                    &serde_json::json!({
                                        "jsonrpc": "2.0",
                                        "id": doc_id,
                                        "result": [{ "name": "FlowSpec", "kind": 5, "range": { "start": { "line": 0, "character": 0 }, "end": { "line": 1, "character": 0 } }, "selectionRange": { "start": { "line": 0, "character": 6 }, "end": { "line": 0, "character": 14 } } }]
                                    }),
                                );
                                break;
                            }
                        }
                        "textDocument/documentSymbol" => {
                            let id = msg["id"].as_u64().unwrap();
                            if saw_did_change_cfg && cfg_acked && wf_acked {
                                conn::dispatch_message(
                                    &mock_io,
                                    &serde_json::json!({
                                        "jsonrpc": "2.0",
                                        "id": id,
                                        "result": [{ "name": "FlowSpec", "kind": 5, "range": { "start": { "line": 0, "character": 0 }, "end": { "line": 1, "character": 0 } }, "selectionRange": { "start": { "line": 0, "character": 6 }, "end": { "line": 0, "character": 14 } } }]
                                    }),
                                );
                                break;
                            } else {
                                queued_doc_sym = Some(id);
                            }
                        }
                        _ => {}
                    }
                }
            }
            assert!(saw_did_change_cfg, "client must send workspace/didChangeConfiguration");
            assert!(cfg_acked && wf_acked);
        });

        tokio::time::timeout(Duration::from_secs(3), async {
            server.initialize(&root_uri, dir.path()).await.unwrap();
            let doc_uri = file_to_uri(&dir.path().join("flowspec.py"));
            let res = server
                .send_request(
                    "textDocument/documentSymbol",
                    serde_json::json!({ "textDocument": { "uri": doc_uri } }),
                )
                .await
                .unwrap();
            assert_eq!(res[0]["name"], "FlowSpec");
        })
        .await
        .expect("Pyright-style init + documentSymbol must complete without hanging");

        mock_server.await.unwrap();
    }
}
