```node
node : agent-harness-philosophy
status : enabled
summary : agent harness 顶层原则：内核极薄且主循环固定，能力经 Context 与 Tool 注入，以日志为唯一真源。
x : 34
y : 890
w : 470
h : 537
```

**一句话：** 内核极薄——agent 的能力不写死在主循环里，而由上层装配并注入。

**必须做到：**

- **主循环保持固定**：循环只负责编排「检查取消与步数 → 组装视图 → 调用模型 → 执行工具或结束」，终止优先级固定为取消 > 步数 > 模型停止。
- **能力经双支柱注入**：Context 决定「模型看到什么」，Tool 决定「模型能做什么」；两者各有唯一入口，按管线运行。
- **日志为唯一真源**：会话是一份完整业务日志，界面视图、模型投影、回退与提醒都从日志派生，提醒作为独立事件落盘。
- **工具一视同仁**：内置、Custom 与 MCP 工具走同一套契约、出口和权限门闸；权限单管线求值（只收紧、不放宽），配置经唯一入口写入。
- **运行边界清晰**：子 agent 是独立完整会话且不嵌套；项目能力落在工作区基座共享；内核作为独立进程运行，本地与远程只差连接方式。

**绝对不允许：**

- 为新增业务功能去改动主循环控制流。
- 绕过 Context 或 Tool 管线做隐形提示词注入或旁路调用。
- 在会话日志之外维护第二套状态，或让权限、配置出现多头写入。
- 靠不断堆砌新工具解决工程问题——能靠管线兜底的，绝不靠加工具凑数。

框架展开：[session](knowledge/framework/session.md)、[context](knowledge/framework/context.md)、[tools](knowledge/framework/tools.md)、[config](knowledge/framework/config.md)。
契约展开：[item-authority](knowledge/contracts/session/item-authority.md)、[platform-knobs](knowledge/contracts/config/platform-knobs.md)。
上层：[product-brief](knowledge/product-brief.md)、[agent-design](knowledge/design/agent-design.md)。
依据：[core.rs](src/agent/core.rs)、[deps.rs](src/agent/deps.rs)、[pipeline.rs](src/tool/pipeline.rs)。
