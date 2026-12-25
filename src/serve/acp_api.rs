//! Daemon-level external ACP CLI status and global config (`/api/daemon/acp`),
//! backed by `~/.litecode/acp.json` and live local binary probes for the 4 official CLIs.

use axum::Json;
use axum::Router;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post, put};
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::acp::{
    AcpCliOverride, AcpConfigFile, AcpPresetId, probe_preset, read_acp_config, write_acp_config,
};
use crate::serve::daemon::DaemonState;

pub fn router() -> Router<DaemonState> {
    Router::new()
        .route("/acp", get(get_acp_status))
        .route("/acp/probe", post(post_probe_acp))
        .route("/acp/config", put(put_acp_config))
}

#[derive(Serialize)]
struct ApiOk<T: Serialize> {
    ok: bool,
    data: T,
}

#[derive(Serialize)]
struct ApiErr {
    ok: bool,
    error: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct AcpCliStatusItem {
    pub id: AcpPresetId,
    pub display_name: String,
    pub protocol_kind: String,
    pub default_command: String,
    pub enabled: bool,
    pub installed: bool,
    pub available: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command_override: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolved_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    pub install_hint: String,
    pub login_hint: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct DaemonAcpStatusBody {
    pub inject_litecode_tools: bool,
    pub claude_api_only: bool,
    pub clis: Vec<AcpCliStatusItem>,
}

#[derive(Debug, Clone, Deserialize, TS)]
pub struct PutAcpConfigBody {
    #[serde(default)]
    pub inject_litecode_tools: Option<bool>,
    #[serde(default)]
    pub claude_api_only: Option<bool>,
    #[serde(default)]
    pub cli_id: Option<AcpPresetId>,
    #[serde(default)]
    pub enabled: Option<bool>,
    #[serde(default)]
    pub command_override: Option<String>,
}

async fn build_acp_status(cfg: &AcpConfigFile) -> DaemonAcpStatusBody {
    let mut clis = Vec::with_capacity(AcpPresetId::ALL.len());
    for id in AcpPresetId::ALL {
        let spec = id.spec();
        let ov = cfg.cli_override(id);
        let probe = probe_preset(spec, ov.command_override.as_deref()).await;
        let available = ov.enabled && probe.installed;
        clis.push(AcpCliStatusItem {
            id,
            display_name: spec.display_name.to_string(),
            protocol_kind: spec.protocol_kind.to_string(),
            default_command: spec.default_command.to_string(),
            enabled: ov.enabled,
            installed: probe.installed,
            available,
            command_override: ov.command_override,
            resolved_path: probe.resolved_path,
            version: probe.version,
            error: probe.error,
            install_hint: spec.install_hint.to_string(),
            login_hint: spec.login_hint.to_string(),
        });
    }
    DaemonAcpStatusBody {
        inject_litecode_tools: cfg.inject_litecode_tools,
        claude_api_only: cfg.claude_api_only,
        clis,
    }
}

async fn get_acp_status(State(_daemon): State<DaemonState>) -> Response {
    let cfg = read_acp_config();
    let body = build_acp_status(&cfg).await;
    Json(ApiOk {
        ok: true,
        data: body,
    })
    .into_response()
}

async fn post_probe_acp(State(_daemon): State<DaemonState>) -> Response {
    let cfg = read_acp_config();
    let body = build_acp_status(&cfg).await;
    Json(ApiOk {
        ok: true,
        data: body,
    })
    .into_response()
}

async fn put_acp_config(
    State(daemon): State<DaemonState>,
    Json(req): Json<PutAcpConfigBody>,
) -> Response {
    let mut cfg = read_acp_config();
    if let Some(inject) = req.inject_litecode_tools {
        cfg.inject_litecode_tools = inject;
    }
    if let Some(api_only) = req.claude_api_only {
        cfg.claude_api_only = api_only;
    }
    if let Some(id) = req.cli_id {
        let entry = cfg.clis.entry(id).or_insert_with(AcpCliOverride::default);
        if let Some(enabled) = req.enabled {
            entry.enabled = enabled;
        }
        if let Some(cmd) = req.command_override {
            let trimmed = cmd.trim().to_string();
            entry.command_override = if trimmed.is_empty() {
                None
            } else {
                Some(trimmed)
            };
        }
    }
    if let Err(err) = write_acp_config(&cfg) {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(ApiErr {
                ok: false,
                error: err.to_string(),
            }),
        )
            .into_response();
    }
    // Shut down stale pooled ACP processes if command/toggle changed.
    for mw in daemon.mounted_workspaces() {
        let rt = mw.state.runtime.read().expect("runtime lock").clone();
        rt.acp_pool.shutdown_all().await;
    }
    let body = build_acp_status(&cfg).await;
    Json(ApiOk {
        ok: true,
        data: body,
    })
    .into_response()
}
