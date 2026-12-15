```node
node : tool-call-contract
status : enabled
summary : 工具只管声明契约和干活，双关校验、运行环境注入与外部连接池由框架单点兜底，全工具集字段与报错风格保持一致。
x : 1224
y : 540
domain : tools
```

**背景：** 模型只能传调用参数，没法自证工作区位置、权限或取消状态；如果工具的身份、入参校验和字段风格各自为政，既容易校验漏网，也会让模型在调用不同工具时频繁猜错。

**目标一句话：** 工具本身只负责声明契约和完成业务操作，入参校验、运行环境注入和外部连接池全由框架单点兜底，同一套工具集在字段与报错心智上保持统一。

**必须做到：**
- **命名空间清晰、单点注入运行环境**：内置核心工具统一平铺在 `tools.<工具名>`，外部插件工具挂在 `tools.<服务名>.<工具名>`；工作区根路径、权限范围与取消信号全由执行器一次性注入，工具绝不从模型参数里自己推导环境。
- **先过双关校验再干活**：所有工具入参先过声明式格式校验（禁止多传就直接拒报，未禁止就静默忽略，没有“带警告勉强继续”的中间态），通过后再做业务语义校验，任一关不过直接拦截。
- **外部插件工具走统一连接池**：内核工具、内置工具与外部插件统一实现同一套工具抽象，协议与进程管理只留在适配层；外部插件服务必须经连接池按需懒启动、配置变更自动热重启，并确保外层超时完整包住整次调用。
- **字段心智统一、只读探索温和返回**：分页统一用 `has_more`、行号统一从 1 开始、批处理下标与偏移从 0 开始、超时统一毫秒、时间戳统一标准 UTC、列表必须声明完整元素结构不留黑盒；只读探索遇到路径不存在、目录误读、语言不支持等常见情况返回结构化提示，不直接抛错打断整段代码，只有参数非法、越界、无权限或系统故障才报硬错。

**绝对不做：**
- 绕过执行器自行拼装运行环境，或从模型参数反推工作区与权限事实。
- 把测试专用捷径或无限制路径模式带进生产执行链路。
- 放行未过格式与语义校验的参数，或绕过连接池直调外部插件服务。

**靠什么：**
- 依据：[Tool.name](src/tool/trait_.rs#Tool.name)、[Tool.execute](src/tool/trait_.rs#Tool.execute)、[Tool.call](src/tool/trait_.rs#Tool.call)、[Tool.call_inner](src/tool/trait_.rs#Tool.call_inner)、[Tool.mcp_annotations](src/tool/trait_.rs#Tool.mcp_annotations)、[Tool.validate_input](src/tool/trait_.rs#Tool.validate_input)、[Tool.transport_spec](src/tool/trait_.rs#Tool.transport_spec)、[Tool.dynamic_code_spec](src/tool/trait_.rs#Tool.dynamic_code_spec)、[ToolExecutionContext](src/tool/trait_.rs#ToolExecutionContext)、[CodeToolContract](crates/litecode-codemode/src/contract.rs#CodeToolContract)、[check_tool_input](src/tool/schema_validate.rs#check_tool_input)、[schema_validate](crates/litecode-codemode/src/schema_validate.rs#schema_validate)、[run_tool](src/tool/executor.rs#run_tool)、[McpTool.new](src/tools/mcp_tool.rs#McpTool.new)、[McpConnectionPool](src/mcp/pool.rs#McpConnectionPool)、[McpConnectionPool.get_or_create](src/mcp/pool.rs#McpConnectionPool.get_or_create)、[McpStdioClient.call_tool](src/mcp/client.rs#McpStdioClient.call_tool)、[mcp_members](src/tool/registry.rs#mcp_members)、[mcp_catalog_id](src/config/global_db/tools.rs#mcp_catalog_id)
- 上层：[tools](knowledge/domains/tools.md)
- 相关：[tool-pipeline](knowledge/contracts/tools/tool-pipeline.md)、[tool-authorization](knowledge/contracts/tools/tool-authorization.md)、[tool-result-delivery](knowledge/contracts/tools/tool-result-delivery.md)
