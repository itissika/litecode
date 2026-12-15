```node
node : tool-call-contract
status : enabled
summary : 工具身份与实现契约：name/call_id 分离、双关校验与执行上下文单点注入。
domain : tools
x : 1224
y : 540
```

**背景：** 模型只提供调用参数，无法自证工作区、权限路径模式或取消状态；若工具身份、参数校验与执行环境装配分散在各实现中，既会造成校验漏网，也会让工具私自越权或混用测试路径。

**目标一句话：** 工具只负责声明身份、schema 与资源并完成业务操作，入参双关校验与执行上下文由执行器单点把关注入。

**必须做到：**
- **身份与命名空间分离**：`Tool::name()` 是工具身份，`call_id` 是单次调用身份，二者不混用；生产模型层只暴露 `run_code`，工具挂在 `tools.*` 下；MCP 能力卡与命名空间为 `mcp_<server_id>`（底层 `tools/call` 仍传原始名），同 server 重名去重并告警，跨能力同名走运行期 first-match；目录/绑定键（core id、custom 名、`mcp_<server_id>`）只管装配与绑定。
- **三路 Schema 形状校验**：入参先经 `prepare_input` 与 `schema_arguments` 取视图，再由 `check_tool_input` 按三路取 schema——`run_code` 传输入口走 `transport_spec`，Custom / MCP 走 `dynamic_code_spec`，内置工具走 `sdk/src/api.d.ts` 生成的 `builtin_input_schema`。
- **多传参数无中间态与语义校验**：schema 设 `additionalProperties: false` 时多传键直接拒报 `unknown parameter`，未关死则静默忽略，不存在带 Warning 继续执行；形状通过后才调 `validate_input` 做业务语义校验，任一关不过不进入实现。
- **执行上下文单点注入**：每次生产调用在 `run_tool` 内一次性构造 `ToolExecutionContext`（工作区根取本轮上下文、`path_mode` 取权限引擎裁决、取消令牌为本轮子令牌），工具必须经 `Tool.execute` 消费。
- **单工具实现边界**：通过 `Tool.effects` 声明读写资源键供调度加锁，专注业务操作并返回结构化 `ToolCallResult`，不独自裁决授权、不手写信号前缀、不私造超限落盘。
- **只读探索软失败与硬错边界**：只读探索工具（`read`/`glob`/`grep`/`stat`/`lsp`/`code_search`/`knowledge_*`）遇到可预期探索信号（路径不存在统一 `"not_found"`、目录误读、文件超限、语言不支持、节点缺失、引擎未就绪）返回结构化成功信号而非抛错中断整批 `run_code`；仅参数非法、沙箱越界、权限拒绝、取消或不可恢复系统异常返回硬错。
- **跨工具字段心智统一**：分页/截断统一 `has_more`；行号统一 1-based（区间 `start_line`/`end_line`、单点 `line`），批处理下标 `index` 与分页偏移 `offset` 统一 0-based；超时入参统一 `timeout_ms`，时间戳输出统一 RFC3339 UTC；路径过滤统一 `glob`；写后与查询 LSP 诊断共用同一结构化 `diagnostics`；内置列表工具必须声明完整元素 schema，禁止 `items: { type: "object" }` 黑盒。

**绝对不做：**
- 绕过执行器自行拼装 `ToolExecutionContext`，或从模型参数推导工作区与权限事实。
- 将同步测试包装 `Tool.call` 或 `ToolPathMode::All` 兜底引入生产 `executor.rs` 路径。
- 在工具实现内放行未过形状/语义校验的参数，或把 `call_id` 当成工具唯一身份。

**靠什么：**
- 依据：[Tool.name](src/tool/trait_.rs#Tool.name)、[Tool.execute](src/tool/trait_.rs#Tool.execute)、[Tool.call](src/tool/trait_.rs#Tool.call)、[Tool.call_inner](src/tool/trait_.rs#Tool.call_inner)、[Tool.effects](src/tool/trait_.rs#Tool.mcp_annotations)、[Tool.prepare_input](src/tool/trait_.rs#Tool.validate_input)、[Tool.schema_arguments](src/tool/trait_.rs#Tool.dynamic_code_spec)、[Tool.transport_spec](src/tool/trait_.rs#Tool.transport_spec)、[Tool.dynamic_code_spec](src/tool/trait_.rs#Tool.dynamic_code_spec)、[ToolExecutionContext](src/tool/trait_.rs#ToolExecutionContext)、[CodeToolContract](crates/litecode-codemode/src/contract.rs#CodeToolContract)、[check_tool_input](src/tool/schema_validate.rs#check_tool_input)、[schema_validate](crates/litecode-codemode/src/schema_validate.rs#schema_validate)、[run_tool](src/tool/executor.rs#run_tool)、[McpTool.new](src/tools/mcp_tool.rs#McpTool.new)、[mcp_members](src/tool/registry.rs#mcp_members)、[mcp_catalog_id](src/config/global_db/tools.rs#mcp_catalog_id)
- 上层：[tools](knowledge/domains/tools.md)
- 相关：[tool-pipeline](knowledge/contracts/tools/tool-pipeline.md)、[tool-authorization](knowledge/contracts/tools/tool-authorization.md)、[tool-result-delivery](knowledge/contracts/tools/tool-result-delivery.md)、[tool-adapters](knowledge/contracts/tools/tool-adapters.md)、[tool-web](knowledge/contracts/tools/tool-web.md)
