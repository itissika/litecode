```node
node : tool-request-entry
status : enabled
summary : 所有来源收口到唯一能力目录：成员名只认先注册主人，核心检索与 LSP 按配置意图在 turn 组装期显隐。
x : 2124
y : 702
w : 398
h : 531
domain : tools-permission
```

**解决什么：** 工具来源涵盖内置、子代理、Custom 与 MCP，但设置页、Agent 选工具与权限归属必须共用同一份目录，避免「设置里看得见、Agent 调不到」。[capability_catalog](src/tool/capability.rs#capability_catalog)

**必须做到：**

- **唯一目录与不撞名：** 目录只构建一份，每个成员名只归先注册的能力卡；撞名记录错误并上报，后注册的同名成员直接失效，不因单个坏定义拖垮整轮。[push_capability](src/tool/capability.rs#push_capability)
- **核心卡与可选内置：** `exec` 能力卡统一拥有 `["exec_command", "stop_command"]`；`webfetch` / `websearch` 是普通可选内置工具（无独立引擎进程）。
- **配置意图过滤：** `code_search` 与 `lsp` 固定为 Core 能力卡，对模型是否可见在 turn 组装期（[build_tool_list_with_resolution](src/tool/registry.rs#build_tool_list_with_resolution)）纯按配置意图过滤——`code_search` 取决于 `global_retrieval_enabled` 与工作区 `desired`，`lsp` 取决于工作区 `desired`。
- **设置页投影：** 设置页与 Agent 面板同取 Daemon 聚合的 `GET /api/settings/available-tools`（每张卡带 `origin_scope` 与工作区信息），面板后缀只是字段投影，不是第二份目录。[available_tools_payload_in](src/tool/availability.rs#available_tools_payload_in)

**绝对不允许：** 各自翻配置拼第二份工具清单；选工具只能从唯一目录筛选。

**守它的测试：** [colliding_custom_name_cannot_drop_the_builtin_tool](src/tool/registry.rs#colliding_custom_name_cannot_drop_the_builtin_tool)、[duplicate_member_names_are_reported_not_merged](src/tool/capability.rs#duplicate_member_names_are_reported_not_merged)。

上游：[tool-call-contract](knowledge/contracts/tools/tool-call-contract.md)。相关：[tool-identity](knowledge/contracts/tools/tool-identity.md)、[tool-execution-context](knowledge/contracts/tools/tool-execution-context.md)、[config](knowledge/framework/config.md)。
