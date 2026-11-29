//! Daemon-wide shared embedding broker plus its lazy `embed-worker` child.
//!
//! Workspace workers talk TCP loopback to [`EmbedBroker`]; the child holds the
//! sole ORT session and exits after an idle TTL so RAM returns to the OS.

pub mod broker;
pub mod protocol;
pub mod remote;
pub mod server;

pub use broker::EmbedBroker;
pub use protocol::{EmbedPriority, HandshakeInfo, Request, Response};
pub use remote::RemoteEmbedder;
pub use server::run_embed_worker_loop;

/// Loopback address of the daemon-wide broker, e.g. `127.0.0.1:51234`.
pub const ENV_EMBED_ADDR: &str = "LITECODE_EMBED_ADDR";
/// Random per-daemon auth token; requests with a mismatch are closed.
pub const ENV_EMBED_TOKEN: &str = "LITECODE_EMBED_TOKEN";
/// Idle TTL before `embed-worker` exits and the OS reclaims ORT arena pages.
pub const ENV_EMBED_IDLE_SECS: &str = "LITECODE_EMBED_IDLE_SECS";
pub const DEFAULT_IDLE_SECS: u64 = 60;
/// Index chunks are small so query work preempts between them.
pub const CHUNK_SIZE: usize = 32;
