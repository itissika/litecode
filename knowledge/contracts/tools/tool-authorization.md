```node
node : tool-authorization
status : enabled
summary : 权限门闸只负责放行与拦截：先验参再过系统硬底线和内置预设，外部插件默认放行，子代理绝不弹窗。
x : 1494
y : 360
domain : tools
```

**背景：** 权限系统要解决的是“哪些操作可以直接做、哪些必须问人、哪些绝对禁止”，而不是充当系统沙箱。把边界讲清楚，才能避免用户误以为放行等于安全隔离，也避免临时授权击穿硬底线。

**目标一句话：** 工具调用先过参数校验，再依次经过“豁免名单 → 系统硬底线 → 内置安全预设”做权限判定；放行只代表流程不拦截，不代表工具运行在沙箱里。

**必须做到：**
- **把概念界限讲清楚**：统一入口不等于沙箱隔离，发出取消也不等于底层进程立刻停住；权限判定为放行，只代表不需要弹窗确认。
- **先验参、再判权**：参数格式和语义校验必须走在权限判定前面，参数本身不合法就直接拒绝；内置无副作用工具（计划、待办、提问、知识库、子代理调度、Bot 等）直接免审放行。
- **系统硬底线不可突破**：无论什么模式或用户怎么授权，写敏感系统路径、执行高危危险命令一律无条件拒绝；处于 `plan` 模式时，写文件只能落在 `.litecode/plan/` 目录下。
- **权限预设由系统写死，不开放复杂规则表**：日常主力与执行类内置 Agent 默认全放行；`plan` 和 `explore` 默认处于安全只读模式——安全模式下只读操作自动放行，修改类操作需弹窗确认（只读命令行白名单除外）。用户自己安装启用的外部插件（MCP）在不触发硬底线和安全模式时默认放行。
- **子代理不弹窗、临时授权有边界**：子代理遇到需要确认的操作一律直接拒绝，绝不在后台弹窗打扰；用户点的“总是允许”只在当前进程内存生效（按工作区和 Agent 隔离，1 小时过期、最多 100 条、不写盘），且只能放行原本需要确认的操作；单轮对话内权限快照固定，不随中途改配置飘移。

**绝对不做：**
- 允许用户授权或外部插件绕过系统硬底线，或把“放行”包装成沙箱安全保证。
- 在子代理运行期间弹出人工审批卡，或让不同工作区共用临时授权。
- 在参数校验通过前就做权限判定，或把临时授权用来推翻硬拒绝。

**靠什么：**
- 依据：[authorize](src/tool/authorize.rs#authorize)、[PermissionEngine.evaluate_tool](src/permission/engine.rs#PermissionEngine.evaluate_tool)、[PermissionEngine.evaluate_tool_with_owner](src/permission/engine.rs#PermissionEngine.evaluate_tool_with_owner)、[PermissionEngine.resolver](src/permission/engine.rs#PermissionEngine.resolver)、[check_floor](src/permission/floor.rs#check_floor)、[grant_runtime](src/permission/grants.rs#grant_runtime)、[GRANT_TTL](src/permission/grants.rs#GRANT_TTL)、[MAX_GRANTS_PER_AGENT](src/permission/grants.rs#MAX_GRANTS_PER_AGENT)
- 上层：[tools](knowledge/domains/tools.md)
- 相关：[tool-pipeline](knowledge/contracts/tools/tool-pipeline.md)、[tool-call-contract](knowledge/contracts/tools/tool-call-contract.md)
