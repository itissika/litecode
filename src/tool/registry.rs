//! Unified MCP-first tool registry: kernel loop primitives (`subagent.*`, `bot.*`) + MCP servers.

use std::collections::HashMap;
use std::sync::Arc;

use crate::config::global_db::tools::non_transport_name_rejection;
use crate::config::resolved::ResolvedConfig;
use crate::config::schema::{AgentProfile, McpServerDefinition};
use crate::mcp::McpToolSchema;
use crate::runtime::RuntimeHandle;
use crate::session::SessionService;
use crate::session::manager::SessionManager;
use crate::tool::capability::{CapabilitySource, MemberSpec, capability_catalog};
use crate::tool::project::project_tools;
use crate::tool::trait_::Tool;
use crate::tools::{
    code::{CodeTool, CodeToolHost},
    mcp_tool::{McpServerConnection, McpTool},
    subagent::{
        SubagentLaunchTool, SubagentListTool, SubagentSendTool, SubagentStopTool,
        SubagentWaitTool,
    },
};

fn mcp_members(
    resolved: &ResolvedConfig,
    profile: &AgentProfile,
    capability_id: &str,
    server_id: &str,
    pool_key: &str,
    mcp_def: &McpServerDefinition,
    mcp_schemas: &HashMap<String, Vec<McpToolSchema>>,
    mcp_pool: Arc<crate::mcp::McpConnectionPool>,
) -> crate::types::Result<Vec<Arc<dyn Tool>>> {
    let Some(tool_schemas) = mcp_schemas.get(server_id) else {
        return Ok(Vec::new());
    };
    let allowed_tools = profile
        .tools
        .get(capability_id)
        .and_then(|binding| binding.allowed_tools.as_ref());
    let mut seen = std::collections::HashSet::new();
    let mut tools = Vec::new();
    for tool in tool_schemas {
        if non_transport_name_rejection(&tool.name).is_some() {
            tracing::warn!(tool = %tool.name, "dropping MCP tool that uses reserved name");
            continue;
        }
        if !seen.insert(tool.name.clone()) {
            tracing::warn!(
                server = %server_id,
                tool = %tool.name,
                "dropping duplicate MCP tool name"
            );
            continue;
        }
        if allowed_tools.is_some_and(|allowed| !allowed.contains(&tool.name)) {
            continue;
        }
        tools.push(Arc::new(McpTool::from_schema(
            server_id,
            tool,
            McpServerConnection {
                tool_name: tool.name.clone(),
                server_name: pool_key.to_string(),
                def: mcp_def.clone(),
                cwd: Some(resolved.workspace_root().to_path_buf()),
                pool: Arc::clone(&mcp_pool),
            },
        )) as Arc<dyn Tool>);
    }
    Ok(tools)
}

fn subagent_tools(
    runtime: &RuntimeHandle,
    agent_id: &str,
    depth: u32,
    parent_cancel: tokio_util::sync::CancellationToken,
    sessions: &Arc<SessionManager>,
    parent_session_id: &str,
    parent_profile: &AgentProfile,
    members: &[MemberSpec],
) -> Vec<Arc<dyn Tool>> {
    let service = Arc::new(SessionService::new(Arc::clone(sessions)));
    let mut tools: Vec<Arc<dyn Tool>> = Vec::new();
    for member in members {
        match member.id.as_str() {
            "subagent.launch" => tools.push(Arc::new(
                SubagentLaunchTool::new(
                    runtime.clone(),
                    agent_id,
                    depth,
                    parent_cancel.clone(),
                    Arc::clone(&service),
                    parent_session_id.to_string(),
                )
                .with_profile(parent_profile.clone()),
            )),
            "subagent.wait" => tools.push(Arc::new(
                SubagentWaitTool::new(Arc::clone(&service))
                    .with_hub(Arc::clone(&runtime.subagent_hub)),
            )),
            "subagent.stop" => tools.push(Arc::new(SubagentStopTool::new(Arc::clone(&service)))),
            "subagent.send" => tools.push(Arc::new(SubagentSendTool::new(
                runtime.clone(),
                Arc::clone(&service),
                depth,
            ))),
            "subagent.list" => tools.push(Arc::new(SubagentListTool::new(Arc::clone(&service)))),
            _ => {}
        }
    }
    tools
}

pub async fn build_tool_list(
    runtime: &RuntimeHandle,
    agent_id: &str,
    depth: u32,
    parent_cancel: tokio_util::sync::CancellationToken,
    parent_session_id: &str,
    sessions: Arc<SessionManager>,
    code_host: Option<Arc<CodeToolHost>>,
) -> crate::types::Result<Vec<Arc<dyn Tool>>> {
    let resolution = crate::bot::resolve_agent_for_session(
        &runtime.resolved,
        runtime.bots().map(Arc::as_ref),
        parent_session_id,
        agent_id,
    );
    build_tool_list_with_resolution(
        runtime,
        resolution,
        agent_id,
        depth,
        parent_cancel,
        parent_session_id,
        sessions,
        code_host,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
pub async fn build_tool_list_with_resolution(
    runtime: &RuntimeHandle,
    resolution: Option<crate::bot::AgentResolution>,
    agent_id: &str,
    depth: u32,
    parent_cancel: tokio_util::sync::CancellationToken,
    parent_session_id: &str,
    sessions: Arc<SessionManager>,
    code_host: Option<Arc<CodeToolHost>>,
) -> crate::types::Result<Vec<Arc<dyn Tool>>> {
    let resolved = &runtime.resolved;
    let mcp_pool = &runtime.mcp_pool;

    let catalog = capability_catalog(resolved);
    for error in &catalog.errors {
        tracing::error!(error = %error, "capability catalog rejected one definition");
    }
    let (profile, bot) = match resolution {
        Some(resolution) => (resolution.profile, resolution.bot),
        None => (AgentProfile::default(), None),
    };
    let selected = catalog.selected_for_profile(&profile, depth);

    // Only mount built-in `coding` and `mind` MCP servers into the frozen Core surface.
    // External plugin/user MCP servers are resolved lazily in `CodeTool::execute_code`
    // so adding, modifying, or toggling plugins never mutates the LLM-facing tool prefix.

    let mcp_defs = runtime.builtin_mcp_servers(&profile, agent_id);
    let mut mcp_schemas: HashMap<String, Vec<McpToolSchema>> = HashMap::new();
    for capability in &selected {
        let CapabilitySource::Mcp { server_id } = &capability.source else {
            continue;
        };
        let Some((pool_key, mcp_def)) = mcp_defs.get(server_id) else {
            continue;
        };
        match mcp_pool
            .start(
                pool_key,
                mcp_def,
                Some(resolved.workspace_root().to_path_buf()),
            )
            .await
        {
            Ok(schemas) => {
                mcp_schemas.insert(server_id.clone(), schemas);
            }
            Err(error) => {
                tracing::warn!("Failed to start MCP server '{}': {}", server_id, error);
            }
        }
    }

    let mut tools: Vec<Arc<dyn Tool>> = Vec::new();
    for capability in selected {
        match &capability.source {
            CapabilitySource::Subagent => {
                tools.extend(subagent_tools(
                    runtime,
                    agent_id,
                    depth,
                    parent_cancel.clone(),
                    &sessions,
                    parent_session_id,
                    &profile,
                    &capability.members,
                ));
            }
            CapabilitySource::Mcp { server_id } => {
                if let Some((pool_key, mcp_def)) = mcp_defs.get(server_id) {
                    tools.extend(mcp_members(
                        resolved,
                        &profile,
                        &capability.id,
                        server_id,
                        pool_key,
                        mcp_def,
                        &mcp_schemas,
                        Arc::clone(&runtime.mcp_pool),
                    )?);
                }
            }
        }
    }

    if let Some(_bot) = bot
        && let Some(bots) = runtime.bots()
    {
        for tool in crate::tools::bot::bot_tools(Arc::clone(bots)) {
            if let Some(index) = tools
                .iter()
                .position(|existing| existing.name() == tool.name())
            {
                tools[index] = tool;
                continue;
            }
            tools.push(tool);
        }
    }

    Ok(assemble_projected_tools(tools, code_host))
}

fn assemble_projected_tools(
    tools: Vec<Arc<dyn Tool>>,
    host: Option<Arc<CodeToolHost>>,
) -> Vec<Arc<dyn Tool>> {
    let tools = strip_reserved_transport_names(tools);
    let projected = project_tools(tools);
    for rejection in &projected.rejected {
        tracing::warn!(
            tool = %rejection.name,
            reason = %rejection.reason,
            "code tool removed from run_code surface"
        );
    }
    let names = projected.whitelist();
    if projected.code_tools.is_empty() {
        return Vec::new();
    }
    let Some(host) = host else {
        tracing::error!("code tools unavailable: no code host to bind run_code");
        return Vec::new();
    };
    let Some(surface) = projected.code_surface else {
        tracing::error!("code tools unavailable: JS contract surface was not assembled");
        return Vec::new();
    };
    tracing::info!("code mode active: bundling {names:?}");
    vec![Arc::new(CodeTool::from_surface(
        projected.code_tools,
        surface,
        host,
    ))]
}

fn strip_reserved_transport_names(tools: Vec<Arc<dyn Tool>>) -> Vec<Arc<dyn Tool>> {
    tools
        .into_iter()
        .filter(|tool| {
            if tool.is_code_transport() {
                return true;
            }
            if let Some(reason) = non_transport_name_rejection(tool.name()) {
                tracing::warn!(tool = tool.name(), reason, "dropping reserved transport name");
                return false;
            }
            true
        })
        .collect()
}
