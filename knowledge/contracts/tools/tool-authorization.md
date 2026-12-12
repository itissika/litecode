```node
node : tool-authorization
status : enabled
summary : 控制边界与权限门闸：先验参再过 floor 与首命中求值，子代理 Ask 转 Deny。
domain : tools
x : 1494
y : 360
```

**背景：** 工具声明能力与资源、系统与用户决定政策、管线负责求值执行，三者接缝清晰才能防止把统一入口误当沙箱、或让用户临时授权击穿硬底线。

**目标一句话：** 每次调用在参数校验通过后按「豁免 → 硬底线 floor → 首命中策略」单向收紧求值，`Allow` 仅表示不阻塞而非隔离保证。

**必须做到：**
- **控制接缝清醒**：明确区分三组边界——统一入口 ≠ 统一沙箱、提供上下文 ≠ 消费上下文、发出取消 ≠ 底层已停；策略返回 `Allow` 只代表门闸放行，不代表工具运行在受控沙箱内。
- **求值顺序与豁免**：`run_tool` 严格按 `parse_tool_arguments` → `check_tool_input` → `evaluate_tool` 执行，任一前置失败即 `Denied`；`core_none_tools`（`plan`/`todo`/`ask_user`/`knowledge`/`subagent_tools`/`litecode_workspace`/`bot`）及其点号成员经 `member_owner` 归属到能力卡 binding 直接 `Allow`。
- **硬底线 floor 不可放宽**：非豁免工具必先过 `check_floor`——`write`/`edit` 命中敏感系统路径、`bash` 命中危险命令均无条件 `Deny`，任何策略与用户授权不得覆盖。
- **策略来源与首命中求值**：内置工具取 binding 的 `ToolPolicy` 与同源 `path_mode`，无 binding 时 `unwrap_or_default()` 为 `allow_all`；Custom 工具规则按 workspace 覆盖 global，仅「Safe 档且规则非空」才逐条求值，其余走 `allow_all`；求值取首命中规则，否则回落 `default`。
- **子代理降级、临时授权与快照**：`subagent` 视图在引擎层把 `Ask` 直接转为 `Deny`（运行中不弹窗审批）；仅当求值为 `Ask` 且存在 runtime grant（`Allow`）时才软化；`always` 授权为进程内 static，按 `(workspace_root, agent)` + `(tool, rule_id)` 保存，TTL 为 1 小时、上限 100 条且不落盘；`PermissionEngine` 持有首次 turn 构造的 resolved 快照，不随磁盘配置逐次刷新。

**绝对不做：**
- 用用户 `always` 授权或 custom 规则绕过 `check_floor` 硬底线，或把 `Allow` 宣传为沙箱隔离保证。
- 在 `subagent` 运行期弹出审批请求，或把跨工作区的 `always` 授权混用于同一 agent 名。
- 在参数解析与 schema 校验之前做授权求值，或在 `Ask` 之外的状态应用 runtime grant。

**靠什么：**
- 依据：[authorize](src/tool/authorize.rs#authorize)、[PermissionEngine.evaluate_tool](src/permission/engine.rs#PermissionEngine.evaluate_tool)、[PermissionEngine.custom_tool_rules](src/permission/engine.rs#PermissionEngine.evaluate_tool_with_annotations)、[PermissionEngine.effective_policy](src/permission/engine.rs#PermissionEngine.evaluate_tool)、[PermissionEngine.resolver](src/permission/engine.rs#PermissionEngine.resolver)、[check_floor](src/permission/floor.rs#check_floor)、[evaluate](src/permission/engine.rs#PermissionEngine.evaluate_tool_with_annotations)、[grant_runtime](src/permission/grants.rs#grant_runtime)、[GRANT_TTL](src/permission/grants.rs#GRANT_TTL)、[MAX_GRANTS_PER_AGENT](src/permission/grants.rs#MAX_GRANTS_PER_AGENT)
- 上层：[tools](knowledge/domains/tools.md)
- 相关：[tool-pipeline](knowledge/contracts/tools/tool-pipeline.md)、[tool-call-contract](knowledge/contracts/tools/tool-call-contract.md)、[tool-web](knowledge/contracts/tools/tool-web.md)
