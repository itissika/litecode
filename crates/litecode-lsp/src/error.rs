//! Error types for `litecode-lsp`.

use thiserror::Error;

#[derive(Debug, Error)]
pub enum Error {
    #[error("{0}")]
    Config(String),

    #[error("{0}")]
    InvalidInput(String),

    #[error("{0}")]
    Unavailable(String),

    #[error("{reason}")]
    ServerMissing {
        command: String,
        server_id: String,
        reason: String,
    },

    #[error("{0}")]
    Cancelled(String),

    #[error("{0}")]
    ToolExecution(String),

    #[error("io error: {0}")]
    Io(#[from] std::io::Error),

    #[error("json error: {0}")]
    Json(#[from] serde_json::Error),
}

pub type Result<T> = std::result::Result<T, Error>;
