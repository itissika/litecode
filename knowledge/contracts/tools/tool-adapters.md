```node
node : tool-adapters
status : enabled
summary : 内置、Custom、MCP 共用同一工具契约，协议与接入差异只留在各自适配层。
x : 2394
y : 702
w : 380
h : 500
domain : tools-permission
```

**解决什么：** 工具来自内置、Custom 子进程与 MCP 服务三类来源，但对模型与执行器必须表现为同一种契约：同一个名字、同一套 schema 校验、同一种 `ToolCallResult`。差异只允许留在适配层，避免管线按来源分叉。

**必须做到：** 三类来源都实现 `Tool`（`name` 声明身份，`execute` 返回 `ToolCallResult`）；内置工具的输入 schema 由 [sdk/src/api.d.ts](sdk/src/api.d.ts) 构建生成进 [code_contract](src/tool/code_contract.rs#builtin_input_schema)，Custom 与 MCP 通过 [dynamic_code_spec](src/tool/trait_.rs#Tool.dynamic_code_spec) 提供。[Tool.execute](src/tool/trait_.rs#Tool.execute)

- **内置：** 进程内 Rust 实现，直接使用执行上下文（工作区、会话、取消）；`exec_command` 通过非交互管道 [supervise_pipe](src/terminal/agent_jobs.rs#supervise_pipe) 运行命令（`stdin` 接 `/dev/null`，非 PTY），这属于业务实现而非协议适配。
- **Custom：** 子进程协议。参数 JSON 写 stdin，stdout 弹性解析（对象、数组、纯文本都收，对象可带 `level` 与 `media`）；非零退出先解 `{"error":{code,message,retryable,details}}` 信封。[result_from_stdout](src/tools/custom.rs#result_from_stdout)
- **MCP：** JSON-RPC 协议。`execute` 在返回的 future 内 `await` 连接池，不在返回 future 前同步阻塞，确保外层超时能包住完整调用。[McpTool](src/tools/mcp_tool.rs#McpTool)

**绝对不允许：**

- 为某类来源在公共执行管线里开特例分支。
- 在返回 future 之前执行阻塞工作，导致外层 timeout 失效。
- 在适配层自造结果前缀、落盘或媒体物化逻辑。

上游：[tool-implementation-contract](knowledge/contracts/tools/tool-implementation-contract.md)。相关：[tool-identity](knowledge/contracts/tools/tool-identity.md)、[tool-output-shaping](knowledge/contracts/tools/tool-output-shaping.md)、[mcp-connection-pool](knowledge/contracts/tools/mcp-connection-pool.md)。
