//! Workspace-domain WebSocket requests.
//!
//! These requests share `/ws` with agent sessions but deliberately do not
//! depend on session subscriptions or client-side agent projections.

use tokio::sync::mpsc::UnboundedSender;

use crate::client_protocol::connection::emit;
use crate::client_protocol::protocol::{
    JsonRpcErrorBody, JsonRpcRequestEnvelope, JsonRpcResponse, methods,
};
use crate::runtime::RuntimeHandle;

fn ok_response(id: serde_json::Value, result: serde_json::Value) -> JsonRpcResponse {
    JsonRpcResponse {
        jsonrpc: "2.0".into(),
        id,
        result: Some(result),
        error: None,
    }
}

fn err_response(id: serde_json::Value, code: i64, message: impl Into<String>) -> JsonRpcResponse {
    JsonRpcResponse {
        jsonrpc: "2.0".into(),
        id,
        result: None,
        error: Some(JsonRpcErrorBody {
            code,
            message: message.into(),
            data: None,
        }),
    }
}

fn lsp_tool_for_method(method: &str, params: &serde_json::Value) -> Option<(&'static str, serde_json::Value)> {
    let uri = params
        .pointer("/textDocument/uri")
        .and_then(|v| v.as_str())
        .and_then(|u| url::Url::parse(u).ok())
        .and_then(|u| u.to_file_path().ok())
        .map(|p| p.display().to_string());
    let line = params
        .pointer("/position/line")
        .and_then(|v| v.as_u64())
        .map(|l| l + 1);
    let character = params
        .pointer("/position/character")
        .and_then(|v| v.as_u64())
        .map(|c| c + 1);
    match method {
        "textDocument/definition" => Some((
            "go_to_definition",
            serde_json::json!({ "path": uri?, "line": line?, "character": character? }),
        )),
        "textDocument/references" => Some((
            "find_references",
            serde_json::json!({ "path": uri?, "line": line?, "character": character? }),
        )),
        "textDocument/implementation" => Some((
            "go_to_implementation",
            serde_json::json!({ "path": uri?, "line": line?, "character": character? }),
        )),
        "textDocument/hover" => Some((
            "hover",
            serde_json::json!({ "path": uri?, "line": line?, "character": character? }),
        )),
        "textDocument/documentSymbol" => {
            Some(("document_symbol", serde_json::json!({ "path": uri? })))
        }
        "workspace/symbol" => Some((
            "workspace_symbol",
            serde_json::json!({ "query": params.get("query").and_then(|v| v.as_str()).unwrap_or("") }),
        )),
        _ => None,
    }
}

pub fn is_workspace_method(method: &str) -> bool {
    matches!(
        method,
        methods::LSP_REQUEST
            | methods::TERMINAL_CREATE
            | methods::TERMINAL_WRITE
            | methods::TERMINAL_RESIZE
            | methods::TERMINAL_CLOSE
            | methods::BASH_TAIL
            | methods::BASH_KILL
    )
}

/// Handle a workspace-domain request independently of `SessionController`.
pub async fn handle_jsonrpc(
    runtime: &RuntimeHandle,
    sink: &UnboundedSender<serde_json::Value>,
    terminal_hub: &std::sync::Arc<crate::terminal::TerminalHub>,
    caller: &crate::terminal::ConnectionId,
    rpc: JsonRpcRequestEnvelope,
) {
    let id = rpc.id;
    match rpc.method.as_str() {
        methods::LSP_REQUEST => {
            #[derive(serde::Deserialize)]
            struct Params {
                method: String,
                params: serde_json::Value,
                #[serde(default, rename = "rpc_id")]
                _rpc_id: Option<u64>,
            }
            let params: Params = match serde_json::from_value(rpc.params) {
                Ok(params) => params,
                Err(error) => {
                    emit(
                        sink,
                        serde_json::to_value(err_response(
                            id,
                            -32602,
                            format!("Invalid params: {error}"),
                        ))
                        .unwrap(),
                    );
                    return;
                }
            };
            let Some((tool_name, tool_args)) = lsp_tool_for_method(&params.method, &params.params)
            else {
                emit(
                    sink,
                    serde_json::to_value(err_response(
                        id,
                        -32601,
                        format!("unsupported LSP method: {}", params.method),
                    ))
                    .unwrap(),
                );
                return;
            };
            if let Err(error) = runtime.ensure_builtin_core_running().await {
                emit(
                    sink,
                    serde_json::to_value(err_response(id, -32001, error.to_string())).unwrap(),
                );
                return;
            }
            match runtime
                .mcp_pool
                .call_running_tool(crate::mcp::BUILTIN_CORE_POOL_KEY, tool_name, tool_args, 30)
                .await
            {
                Ok(result) => {
                    let payload = result
                        .get("structuredContent")
                        .cloned()
                        .unwrap_or(result);
                    emit(
                        sink,
                        serde_json::to_value(ok_response(id, serde_json::json!({ "result": payload })))
                            .unwrap(),
                    );
                }
                Err(error) => emit(
                    sink,
                    serde_json::to_value(err_response(id, -32000, error.to_string())).unwrap(),
                ),
            }
        }
        methods::TERMINAL_CREATE => {
            #[derive(serde::Deserialize)]
            struct Params {
                #[serde(default = "default_cols")]
                cols: u16,
                #[serde(default = "default_rows")]
                rows: u16,
                #[serde(default)]
                cwd: Option<String>,
            }
            fn default_cols() -> u16 {
                80
            }
            fn default_rows() -> u16 {
                24
            }
            let params: Params = match serde_json::from_value(rpc.params) {
                Ok(params) => params,
                Err(error) => {
                    emit(
                        sink,
                        serde_json::to_value(err_response(
                            id,
                            -32602,
                            format!("Invalid params: {error}"),
                        ))
                        .unwrap(),
                    );
                    return;
                }
            };
            let hub = std::sync::Arc::clone(terminal_hub);
            let caller = caller.clone();
            // Default the terminal cwd to the workspace root (no thread-local paths).
            let default_cwd = runtime.workspace_root().to_path_buf();
            let cwd = match params
                .cwd
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                None => Some(default_cwd),
                Some(rel) => match crate::workspace::Sandbox::new(default_cwd.clone())
                    .and_then(|sandbox| sandbox.resolve(rel))
                {
                    Ok(abs) => Some(abs),
                    Err(error) => {
                        emit(
                            sink,
                            serde_json::to_value(err_response(
                                id,
                                -32602,
                                format!("Invalid terminal cwd: {error}"),
                            ))
                            .unwrap(),
                        );
                        return;
                    }
                },
            };
            let opts = crate::terminal::CreateOptions {
                cols: params.cols,
                rows: params.rows,
                cwd,
            };
            match tokio::task::spawn_blocking(move || hub.create(&caller, opts)).await {
                Ok(Ok(created)) => emit(
                    sink,
                    serde_json::to_value(ok_response(
                        id,
                        serde_json::json!({ "id": created.id, "shell": created.shell }),
                    ))
                    .unwrap(),
                ),
                Ok(Err(error)) => emit(
                    sink,
                    serde_json::to_value(err_response(id, -32000, error.to_string())).unwrap(),
                ),
                Err(error) => emit(
                    sink,
                    serde_json::to_value(err_response(id, -32000, error.to_string())).unwrap(),
                ),
            }
        }
        methods::TERMINAL_WRITE => {
            #[derive(serde::Deserialize)]
            struct Params {
                id: String,
                data: String,
            }
            let params: Params = match serde_json::from_value(rpc.params) {
                Ok(params) => params,
                Err(error) => {
                    emit(
                        sink,
                        serde_json::to_value(err_response(
                            id,
                            -32602,
                            format!("Invalid params: {error}"),
                        ))
                        .unwrap(),
                    );
                    return;
                }
            };
            let hub = std::sync::Arc::clone(terminal_hub);
            let caller = caller.clone();
            match tokio::task::spawn_blocking(move || {
                hub.write(&caller, &params.id, params.data.as_bytes())
            })
            .await
            {
                Ok(Ok(())) => emit(
                    sink,
                    serde_json::to_value(ok_response(id, serde_json::json!({ "ok": true })))
                        .unwrap(),
                ),
                Ok(Err(error)) => emit(
                    sink,
                    serde_json::to_value(err_response(id, -32000, error.to_string())).unwrap(),
                ),
                Err(error) => emit(
                    sink,
                    serde_json::to_value(err_response(id, -32000, error.to_string())).unwrap(),
                ),
            }
        }
        methods::TERMINAL_RESIZE => {
            #[derive(serde::Deserialize)]
            struct Params {
                id: String,
                cols: u16,
                rows: u16,
            }
            let params: Params = match serde_json::from_value(rpc.params) {
                Ok(params) => params,
                Err(error) => {
                    emit(
                        sink,
                        serde_json::to_value(err_response(
                            id,
                            -32602,
                            format!("Invalid params: {error}"),
                        ))
                        .unwrap(),
                    );
                    return;
                }
            };
            let hub = std::sync::Arc::clone(terminal_hub);
            let caller = caller.clone();
            match tokio::task::spawn_blocking(move || {
                hub.resize(&caller, &params.id, params.cols, params.rows)
            })
            .await
            {
                Ok(Ok(())) => emit(
                    sink,
                    serde_json::to_value(ok_response(id, serde_json::json!({ "ok": true })))
                        .unwrap(),
                ),
                Ok(Err(error)) => emit(
                    sink,
                    serde_json::to_value(err_response(id, -32000, error.to_string())).unwrap(),
                ),
                Err(error) => emit(
                    sink,
                    serde_json::to_value(err_response(id, -32000, error.to_string())).unwrap(),
                ),
            }
        }
        methods::TERMINAL_CLOSE => {
            #[derive(serde::Deserialize)]
            struct Params {
                id: String,
            }
            let params: Params = match serde_json::from_value(rpc.params) {
                Ok(params) => params,
                Err(error) => {
                    emit(
                        sink,
                        serde_json::to_value(err_response(
                            id,
                            -32602,
                            format!("Invalid params: {error}"),
                        ))
                        .unwrap(),
                    );
                    return;
                }
            };
            let hub = std::sync::Arc::clone(terminal_hub);
            let caller = caller.clone();
            match tokio::task::spawn_blocking(move || hub.close(&caller, &params.id)).await {
                Ok(Ok(())) => emit(
                    sink,
                    serde_json::to_value(ok_response(id, serde_json::json!({ "ok": true })))
                        .unwrap(),
                ),
                Ok(Err(error)) => emit(
                    sink,
                    serde_json::to_value(err_response(id, -32000, error.to_string())).unwrap(),
                ),
                Err(error) => emit(
                    sink,
                    serde_json::to_value(err_response(id, -32000, error.to_string())).unwrap(),
                ),
            }
        }
        methods::BASH_TAIL => {
            #[derive(serde::Deserialize)]
            struct Params {
                bash_id: String,
            }
            let params: Params = match serde_json::from_value(rpc.params) {
                Ok(params) => params,
                Err(error) => {
                    emit(
                        sink,
                        serde_json::to_value(err_response(
                            id,
                            -32602,
                            format!("Invalid params: {error}"),
                        ))
                        .unwrap(),
                    );
                    return;
                }
            };
            match crate::serve::mcp_projection::read_coding_job_tail(
                &runtime.mcp_pool,
                &params.bash_id,
            )
            .await
            {
                Some(view) => emit(
                    sink,
                    serde_json::to_value(ok_response(
                        id,
                        serde_json::json!({
                            "text": view.text,
                            "truncated_on_disk": view.truncated_on_disk,
                            "alive": view.alive,
                            "draining": view.draining,
                            "exit_code": view.exit_code,
                        }),
                    ))
                    .unwrap(),
                ),
                None => emit(
                    sink,
                    serde_json::to_value(err_response(
                        id,
                        -32000,
                        format!("bash job '{}' not found", params.bash_id),
                    ))
                    .unwrap(),
                ),
            }
        }
        methods::BASH_KILL => {
            #[derive(serde::Deserialize)]
            struct Params {
                bash_id: String,
            }
            let params: Params = match serde_json::from_value(rpc.params) {
                Ok(params) => params,
                Err(error) => {
                    emit(
                        sink,
                        serde_json::to_value(err_response(
                            id,
                            -32602,
                            format!("Invalid params: {error}"),
                        ))
                        .unwrap(),
                    );
                    return;
                }
            };
            let sink = sink.clone();
            let pool = std::sync::Arc::clone(&runtime.mcp_pool);
            let bash_id = params.bash_id;
            tokio::spawn(async move {
                let payload = match crate::serve::mcp_projection::stop_coding_job(&pool, &bash_id)
                    .await
                {
                    Some((alive, exit_code)) => serde_json::json!({
                        "ok": true,
                        "alive": alive,
                        "exit_code": exit_code,
                        "gone": false,
                    }),
                    None => serde_json::json!({
                        "ok": true,
                        "alive": false,
                        "exit_code": null,
                        "gone": true,
                    }),
                };
                emit(&sink, serde_json::to_value(ok_response(id, payload)).unwrap());
            });
        }
        _ => unreachable!("workspace router only receives workspace methods"),
    }
}

#[cfg(test)]
mod tests {}
