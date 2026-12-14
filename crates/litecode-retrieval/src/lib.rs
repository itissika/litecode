//! Shared Attach-or-Embed code retrieval engine, lexical/AST enrichment, and loopback IPC.
//!
//! Cargo features:
//! - `ipc-client` (default): lightweight loopback NDJSON-RPC 2.0 client/server (`tokio` + `serde_json`)
//! - `lexical`: ripgrep-as-library text search, workspace filter/exclude policy, tree-sitter enclosing scopes, hit shaping
//! - `semantic`: full ORT/Tantivy/USearch semantic engine, `EmbedBroker`/`RemoteEmbedder`, and out-of-process worker IPC
//! - `ort-cuda`: enables CUDA execution provider on `ort`

pub mod code_tokenize;
pub mod engine_wire;
pub mod error;
pub mod lap;
pub mod mem;
pub mod model_probe;
pub mod process;
pub mod progress;
pub mod tools_config;
pub mod types;

#[cfg(feature = "lexical")]
pub mod filter;
#[cfg(feature = "lexical")]
pub mod shaping;

#[cfg(any(feature = "lexical", feature = "semantic"))]
pub mod code_search;

#[cfg(feature = "semantic")]
pub mod code_search_engine;
#[cfg(feature = "semantic")]
pub mod code_search_ipc;
#[cfg(feature = "semantic")]
pub mod embed_service;

#[cfg(feature = "ipc-client")]
pub mod ipc;

pub use engine_wire::{
    CodeSearchToolArgs, CodeSearchToolClamp, CodeSearchToolHit, CodeSearchToolOutput,
    DaemonGlobalStatus, EmbedWorkerView, EmbeddingModelStatus, EngineStatusSnapshot,
    LspEngineDetailView, LspInstallProgressView, LspInstallTaskView, RetrievalEngineDetailView,
    WorkspaceEnginesConfig, WorkspaceEnginesDetail, WorkspaceEnginesPatch,
};
pub use model_probe::{
    BUNDLED_MODEL_REL, ONNX_Q8Q4_REL, embedding_model_ready, expected_model_dir,
    is_model_dir_ready, litecode_bundles_dir, model_dir, probe_embedding_model,
};
pub use error::{Error, Result};
pub use process::WorkerSpawnConfig;
pub use progress::{
    CorpusError, CorpusPhase, CorpusProgress, CorpusState, FailReason, ProgressEngine,
    RetrievalEngineState, RetrievalProgress, merge_total,
};
pub use types::{
    CodeSearchHit, CodeSearchRequest, CodeSearchResponse, DEFAULT_MIN_SCORE, DEFAULT_TOP_K,
    MAX_TOP_K, SearchHit,
};

#[cfg(feature = "ipc-client")]
pub use ipc::{
    AttachConfig, DiscoveryRecord, ENV_ENGINE_IPC_TOKEN, ENV_RETRIEVAL_IPC_ADDR, RetrievalClient,
    RetrievalIpcClient, RetrievalIpcServer, RetrievalWorkspaceHandler,
};

#[cfg(feature = "semantic")]
pub use code_search_engine::{
    CodeSearchEngine, SEARCH_CANCELLED, SEARCH_QUEUE_WAIT, SEARCH_WORKER_BUSY,
    is_search_worker_busy,
};
#[cfg(feature = "semantic")]
pub use embed_service::{
    ENV_EMBED_ADDR, ENV_EMBED_IDLE_SECS, ENV_EMBED_TOKEN, EmbedBroker, RemoteEmbedder,
    run_embed_worker_loop,
};
#[cfg(feature = "semantic")]
pub use ipc::EngineResolverHandler;
