```node
node : tool-adapters
status : enabled
summary : 内置/Custom/MCP 共用 Tool 契约，协议留适配层，MCP 经连接池托管。
domain : tools
x : 2394
y : 702
```

**背景：** 工具横跨进程内 Rust、Custom 子进程与 MCP JSON-RPC 服务三类接入形态；若把协议差异渗入公共管线，或让 MCP 绕过连接池直调，就会导致管线按来源分叉、超时失灵或「目录有工具、执行无连接」。

**目标一句话：** 内置、Custom 与 MCP 统一实现 `Tool` 契约，协议与进程管理只留在各自适配层及 `McpConnectionPool` 单一出口。

**必须做到：**
- **三类来源共用契约**：全部实现 `Tool`（`name` 声明身份、`owner_capability_id` 声明权限归属、`execute` 返回 `ToolCallResult`）；内置 schema 源自 `litecode-codemode` 的 `builtin_input_schema`，Custom 与 MCP 经 `dynamic_code_spec` 提供。
- **双轨 MCP 接入**：外部通用工具集收敛为单一独立二进制 `litecode-tools`（支持外部独立 `--mode run-code` 与 LiteCode 挂载 `--mode direct`，统一提供文件/Shell/LSP/Knowledge/CodeSearch）；强宿主耦合的交互与会话工具（`ask_user`、`plan_*`、`todo_write`、`memory_*`、`session_search`）留在 LiteCode 进程内 `src/tools/internal_mind/`，经 `McpTransport::InProcess` 内存双工管道挂载。
- **MCP 经连接池单一出口**：`McpConnectionPool` 在专用 hub 线程按 server 统一托管生命周期（`McpRunState`）、启停握手、`tools/list` 与 `tools/call`；`McpTool` 对已适配内置 MCP（`core`、`mind`）展平为 `tools.<tool>`，对外部第三方 MCP 保留 `tools.<server>.<tool>`，并在返回 future 内 `await` 连接池确保外层超时包住完整调用。

**绝对不做：**
- 为内置、Custom 或 MCP 在公共执行管线中开设特例分支。
- 绕过 `McpConnectionPool` 握手直调 MCP 服务，或在返回 future 之前执行同步阻塞导致外层 timeout 失效。
- 在适配层自造结果信号前缀、超限落盘或媒体物化逻辑。

**靠什么：**
- 依据：[Tool.execute](src/tool/trait_.rs#Tool.execute)、[Tool.dynamic_code_spec](src/tool/trait_.rs#Tool.dynamic_code_spec)、[CodeToolContract](crates/litecode-codemode/src/contract.rs#CodeToolContract)、[builtin_servers.rs](src/mcp/builtin_servers.rs)、[internal_mind](src/tools/internal_mind/mod.rs)、[JobRegistry](crates/litecode-tools/src/jobs.rs#JobRegistry)、[McpConnectionPool](src/mcp/pool.rs#McpConnectionPool)、[McpTool](src/tools/mcp_tool.rs#McpTool)、[hub_call](src/tools/mcp_tool.rs#hub_call)、[McpConnectionPool.get_or_create](src/mcp/pool.rs#McpConnectionPool.get_or_create)、[McpConnectionPool.start](src/mcp/pool.rs#McpConnectionPool.start)、[McpConnectionPool.stop](src/mcp/pool.rs#McpConnectionPool.stop)、[McpRunState](src/mcp/pool.rs#McpRunState)、[McpStdioClient.call_tool](src/mcp/client.rs#McpStdioClient.call_tool)
- 上层：[tools](knowledge/domains/tools.md)
- 相关：[tool-call-contract](knowledge/contracts/tools/tool-call-contract.md)、[tool-pipeline](knowledge/contracts/tools/tool-pipeline.md)、[tool-output-shaping](knowledge/contracts/tools/tool-output-shaping.md)
