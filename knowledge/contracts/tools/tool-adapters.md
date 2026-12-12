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
- **三类来源共用契约**：全部实现 `Tool`（`name` 声明身份、`execute` 返回 `ToolCallResult`）；内置 schema 源自 `sdk/src/api.d.ts` 生成的 `builtin_input_schema`，Custom 与 MCP 经 `dynamic_code_spec` 提供。
- **内置工具直连上下文**：进程内 Rust 实现直接消费注入的 `ToolExecutionContext`；`exec_command` 经非交互管道 `supervise_pipe` 运行（`stdin` 接 `/dev/null`，非 PTY），属业务实现而非协议分支。
- **Custom 子进程协议**：参数 JSON 写入 stdin，stdout 弹性解析（对象、数组、纯文本皆可，对象支持 `level` 与 `media`）；非零退出优先解 `{"error":{code,message,retryable,details}}` 信封。
- **MCP 经连接池单一出口**：`McpConnectionPool` 在专用 hub 线程按 server 统一托管进程生命周期（`McpRunState`）、启停握手、`tools/list` 与 `tools/call`；`McpTool` 只是带命名空间前缀的薄适配，经 `hub_call` 调用，并在返回 future 内 `await` 连接池，确保外层超时包住完整调用。

**绝对不做：**
- 为内置、Custom 或 MCP 在公共执行管线中开设特例分支。
- 绕过 `McpConnectionPool` 握手直调 MCP 服务，或在返回 future 之前执行同步阻塞导致外层 timeout 失效。
- 在适配层自造结果信号前缀、超限落盘或媒体物化逻辑。

**靠什么：**
- 依据：[Tool.execute](src/tool/trait_.rs#Tool.execute)、[Tool.dynamic_code_spec](src/tool/trait_.rs#Tool.dynamic_code_spec)、[builtin_input_schema](src/tool/code_contract.rs#builtin_input_schema)、[builtin_servers.rs](src/mcp/builtin_servers.rs)、[JobRegistry.run_command](crates/coding-mcp/src/jobs.rs#JobRegistry.run_command)、[McpConnectionPool](src/mcp/pool.rs#McpConnectionPool)、[McpTool](src/tools/mcp_tool.rs#McpTool)、[hub_call](src/tools/mcp_tool.rs#hub_call)、[McpConnectionPool.get_or_create](src/mcp/pool.rs#McpConnectionPool.get_or_create)、[McpConnectionPool.start](src/mcp/pool.rs#McpConnectionPool.start)、[McpConnectionPool.stop](src/mcp/pool.rs#McpConnectionPool.stop)、[McpRunState](src/mcp/pool.rs#McpRunState)、[McpStdioClient.call_tool](src/mcp/client.rs#McpStdioClient.call_tool)
- 上层：[tools](knowledge/domains/tools.md)
- 相关：[tool-call-contract](knowledge/contracts/tools/tool-call-contract.md)、[tool-pipeline](knowledge/contracts/tools/tool-pipeline.md)、[tool-output-shaping](knowledge/contracts/tools/tool-output-shaping.md)
