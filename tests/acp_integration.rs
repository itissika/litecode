use std::sync::Arc;
use std::time::Duration;

use litecode::acp::{
    AcpConfigFile, AcpPermissionRequest, AcpSessionUpdate, AcpStdioClient, PermissionHandler,
};
use serde_json::json;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

const MOCK_ACP_PY: &str = r#"
import json, sys

def send(obj):
    sys.stdout.write(json.dumps(obj) + "\n")
    sys.stdout.flush()

sessions = {}
next_perm = 1

for line in sys.stdin:
    line = line.strip()
    if not line:
        continue
    msg = json.loads(line)
    method = msg.get("method")
    req_id = msg.get("id")
    params = msg.get("params") or {}

    if method == "initialize":
        ci = params.get("clientInfo") or {}
        assert ci.get("name") == "litecode", f"unexpected clientInfo.name: {ci}"
        assert ci.get("title") == "LiteCode", f"unexpected clientInfo.title: {ci}"
        send({
            "jsonrpc": "2.0",
            "id": req_id,
            "result": {
                "protocolVersion": 1,
                "agentCapabilities": {
                    "loadSession": True,
                    "promptCapabilities": {"image": True},
                    "sessionCapabilities": {"resume": {}},
                },
                "agentInfo": {"name": "mock-agy", "version": "1.0.0"},
            },
        })
    elif method == "session/new":
        sid = "acp-sess-1"
        sessions[sid] = {
            "cwd": params.get("cwd"),
            "mcpServers": params.get("mcpServers", []),
            "model": "gemini-neon",
        }
        send({
            "jsonrpc": "2.0",
            "id": req_id,
            "result": {
                "sessionId": sid,
                "configOptions": [
                    {
                        "id": "model",
                        "name": "Model",
                        "category": "model",
                        "type": "select",
                        "currentValue": "gemini-neon",
                        "options": [
                            {"value": "gemini-neon", "name": "Gemini Neon"},
                            {"value": "gemini-helium", "name": "Gemini Helium"},
                        ],
                    },
                    {
                        "id": "unsupported_bool",
                        "name": "Ignored Boolean",
                        "type": "boolean",
                        "currentValue": True,
                    },
                ],
            },
        })
    elif method == "session/set_config_option":
        sid = params.get("sessionId")
        val = params.get("value")
        if sid in sessions:
            sessions[sid]["model"] = val
        send({
            "jsonrpc": "2.0",
            "id": req_id,
            "result": {
                "configOptions": [
                    {
                        "id": "model",
                        "name": "Model",
                        "category": "model",
                        "type": "select",
                        "currentValue": val,
                        "options": [
                            {"value": "gemini-neon", "name": "Gemini Neon"},
                            {"value": "gemini-helium", "name": "Gemini Helium"},
                        ],
                    }
                ]
            },
        })
    elif method == "session/prompt":
        sid = params.get("sessionId")
        prompt = params.get("prompt", [])
        text = prompt[0].get("text", "") if prompt else ""
        mcp_names = [m.get("name") for m in sessions.get(sid, {}).get("mcpServers", [])]

        # Emit an update for a DIFFERENT sessionId; client MUST NOT leak it into `sid`.
        send({
            "jsonrpc": "2.0",
            "method": "session/update",
            "params": {
                "sessionId": "other-unrelated-session",
                "update": {
                    "sessionUpdate": "agent_message_chunk",
                    "content": {"type": "text", "text": "LEAKED_TEXT"},
                },
            },
        })
        send({
            "jsonrpc": "2.0",
            "method": "session/update",
            "params": {
                "sessionId": sid,
                "update": {
                    "sessionUpdate": "current_mode_update",
                    "currentModeId": "code",
                },
            },
        })
        send({
            "jsonrpc": "2.0",
            "method": "session/update",
            "params": {
                "sessionId": sid,
                "update": {
                    "sessionUpdate": "agent_thought_chunk",
                    "content": {"type": "text", "text": "thinking..."},
                },
            },
        })
        send({
            "jsonrpc": "2.0",
            "method": "session/update",
            "params": {
                "sessionId": sid,
                "update": {
                    "sessionUpdate": "tool_call",
                    "toolCallId": "tc-1",
                    "title": "litecode-tools.run_code",
                    "status": "in_progress",
                    "rawInput": {"code": "tools.files.stat({})"},
                },
            },
        })
        # Ask client for permission
        perm_id = f"p-{next_perm}"
        next_perm += 1
        send({
            "jsonrpc": "2.0",
            "id": perm_id,
            "method": "session/request_permission",
            "params": {
                "sessionId": sid,
                "toolCall": {"toolCallId": "tc-1", "title": "Run tool"},
                "options": [
                    {"optionId": "opt-allow", "kind": "allow_once", "name": "Allow"},
                    {"optionId": "opt-deny", "kind": "reject_once", "name": "Deny"},
                ],
            },
        })
        reply_line = sys.stdin.readline()
        reply = json.loads(reply_line)
        selected = reply.get("result", {}).get("outcome", {}).get("optionId", "none")

        send({
            "jsonrpc": "2.0",
            "method": "session/update",
            "params": {
                "sessionId": sid,
                "update": {
                    "sessionUpdate": "tool_call_update",
                    "toolCallId": "tc-1",
                    "status": "completed",
                    "rawOutput": f"perm={selected}",
                },
            },
        })
        model = sessions.get(sid, {}).get("model", "")
        send({
            "jsonrpc": "2.0",
            "method": "session/update",
            "params": {
                "sessionId": sid,
                "update": {
                    "sessionUpdate": "agent_message_chunk",
                    "content": {
                        "type": "text",
                        "text": f"echo:{text}|model={model}|mcp={','.join(mcp_names)}|perm={selected}",
                    },
                },
            },
        })
        send({"jsonrpc": "2.0", "id": req_id, "result": {"stopReason": "end_turn"}})
"#;

#[tokio::test]
async fn acp_stdio_client_end_to_end_with_mcp_injection_options_and_permissions() {
    let dir = tempfile::tempdir().unwrap();
    let script_path = dir.path().join("mock_acp.py");
    std::fs::write(&script_path, MOCK_ACP_PY).unwrap();

    let client = AcpStdioClient::spawn(
        "agy",
        "python3",
        &[script_path.to_string_lossy().to_string()],
        dir.path(),
    )
    .expect("spawn mock ACP python server");

    let caps = client.ensure_initialized().await.expect("initialize");
    assert_eq!(caps.protocol_version, Some(1));
    assert!(caps.load_session);
    assert!(caps.resume_session);
    assert_eq!(caps.agent_name.as_deref(), Some("mock-agy"));

    let mcp_servers = vec![json!({
        "name": "litecode-tools",
        "command": "/usr/local/bin/litecode-tools",
        "args": ["--mode", "run-code", "--workspace", dir.path().to_string_lossy()],
        "env": []
    })];
    let setup = client
        .session_new(dir.path(), mcp_servers)
        .await
        .expect("session/new");
    assert_eq!(setup.session_id, "acp-sess-1");
    assert!(client.has_open_session("acp-sess-1"));
    // Unadvertised boolean option must be filtered out per ACP v1 spec
    assert_eq!(setup.config_options.len(), 1);
    assert_eq!(setup.config_options[0].current_value, "gemini-neon");

    // Switch model inside the same ACP session via session/set_config_option
    let updated = client
        .set_config_option(&setup.session_id, "model", "gemini-helium", false)
        .await
        .expect("set_config_option");
    assert_eq!(updated[0].current_value, "gemini-helium");

    let (tx, mut rx) = mpsc::unbounded_channel();
    let perm_handler: PermissionHandler = Arc::new(|req: AcpPermissionRequest| {
        Box::pin(async move {
            let allow_id = req
                .options
                .iter()
                .find(|o| o.kind == "allow_once")
                .map(|o| o.option_id.clone())
                .unwrap_or_default();
            json!({ "outcome": { "outcome": "selected", "optionId": allow_id } })
        })
    });

    let stop = client
        .session_prompt(
            &setup.session_id,
            vec![json!({ "type": "text", "text": "hello-acp" })],
            Duration::from_secs(10),
            CancellationToken::new(),
            tx,
            perm_handler,
        )
        .await
        .expect("session/prompt");
    assert_eq!(stop, "end_turn");

    let mut saw_thought = false;
    let mut saw_tool_call = false;
    let mut saw_tool_done = false;
    let mut saw_mode_update = false;
    let mut final_msg = String::new();
    while let Ok(ev) = rx.try_recv() {
        match ev {
            AcpSessionUpdate::AgentThoughtChunk(t) if t.contains("thinking") => {
                saw_thought = true;
            }
            AcpSessionUpdate::CurrentModeUpdated(m) if m == "code" => {
                saw_mode_update = true;
            }
            AcpSessionUpdate::ToolCall { title, .. } if title == "litecode-tools.run_code" => {
                saw_tool_call = true;
            }
            AcpSessionUpdate::ToolCallUpdate { status, output, .. }
                if status.as_deref() == Some("completed") =>
            {
                assert_eq!(output.as_deref(), Some("perm=opt-allow"));
                saw_tool_done = true;
            }
            AcpSessionUpdate::AgentMessageChunk(t) => final_msg.push_str(&t),
            _ => {}
        }
    }
    assert!(saw_thought);
    assert!(saw_mode_update);
    assert!(saw_tool_call);
    assert!(saw_tool_done);
    assert!(!final_msg.contains("LEAKED_TEXT"));
    assert_eq!(
        final_msg,
        "echo:hello-acp|model=gemini-helium|mcp=litecode-tools|perm=opt-allow"
    );

    // Ensure AcpConfigFile default injects litecode-tools and claude_api_only defaults false
    let default_cfg = AcpConfigFile::default();
    assert!(default_cfg.inject_litecode_tools);
    assert!(!default_cfg.claude_api_only);
    client.shutdown();
}
