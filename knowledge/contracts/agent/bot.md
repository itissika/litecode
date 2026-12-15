```node
node : bot
status : enabled
summary : Bot 身份层：1:1 绑定普通会话、锁死 default 规格、按位置隔离可见性、审批默认拒绝。
x : 6156
y : 342
domain : agent
```

**背景：** 多 Bot 协作需要稳定的身份、组织可见性与无人值守权限边界；若另造会话类型、复制工具目录或把配置散落多处，会话语义与权限策略会立刻分裂。

**目标一句话：** Bot 是建立在普通会话之上的产品身份层，由 `BotRecord` 承载唯一权威，复用既有回合与工具底座并按组织位置隔离可见性。

**必须做到：**
- **一比一绑定普通会话**：每个 Bot 创建时绑定唯一普通 session，复用既有 turn、事件、取消与历史语义；仅删除 Bot 时连带删除其会话，会话缺失报 `SessionMissing` 而不自动删记录或读时重建。
- **唯一权威与完整能力底座**：`BotRecord` 是身份、位置与绑定的唯一真源，消费方身份一律从中派生；Bot 固定运行在内置 `default` 规格之上，完整继承核心工具与全量子代理能力（在 Bot 架构之上自然获得 subagent 微架构），`BotBody` 承载角色说明与非核心工具覆盖，model 仍归 session，核心差异在于持久单一会话的长期记忆维护。
- **只读平台段与固定拼接**：引擎按 `harness → DEFAULT_PROMPT → # Bot Role（人类手写角色说明，可选） → 平台固定段 → citations` 拼接，仅注入 Bot 自身会话；绝不拼入 `AGENTS.md` / `CLAUDE.md`（与普通会话一致，保持前缀冻结）；平台段只读、只写规则不列实时名单。
- **组织位置与可见性隔离**：位置在无 / 文件夹 / 父 Bot 三选一，删父时直接子节点顶替其位置；`tools.bot.list` 与 `tools.bot.send` 仅可见「自己 + 祖先链 + 同父兄弟（根互为兄弟）+ 自身子树」，越界与不存在统一报 `NotFound`。
- **同底座异步投递**：`tools.bot.send` 优先按 id、按名须在可见范围内唯一，复用普通消息队列与回合，携带 `[from bot id=... name=...]` 来源信封且仅保证入队不等待回复；`tools.bot.create` 挂在调用者下并受 `MAX_BOTS_PER_WORKSPACE` 配额约束。
- **无人值守权限与回合快照**：Permission/Approval 经 `BotPermissionSink` 默认拒绝不弹卡，工具收到拒绝结果后循环继续；`ask_user` 走前台提问通道且无专属超时；Bot 正文与工具集在 turn 启动时冻结。

**绝对不做：**
- 为 Bot 新增第二套 session 类型、消息总线或 settings 隐藏 profile。
- 允许从普通会话面单独删除 Bot 会话，或向越界调用者泄露目标 Bot 是否存在。
- 在 `tools.bot.send` 按名匹配歧义时做 first-match，或在平台段写入实时 Bot 名单。
- 把核心工具绑定或 `allowed_subagents` 放权给 `BotBody` 覆写，或在运行中热改当前 turn 快照。

**靠什么：**
- 依据：[BotService](src/bot/service.rs#BotService)、[BotRecord](src/bot/service.rs#BotRecord)、[BotBody](src/bot/service.rs#BotBody)、[BotPosition](src/bot/service.rs#BotPosition)、[MAX_BOTS_PER_WORKSPACE](src/bot/service.rs#MAX_BOTS_PER_WORKSPACE)、[resolve_agent_for_session](src/bot/resolve.rs#resolve_agent_for_session)、[platform_prompt](src/bot/resolve.rs#platform_prompt)、[BotPermissionSink](src/bot/permission.rs#BotPermissionSink)、[build_system_prompt_for_bot](src/context_pipeline/system.rs#build_system_prompt_for_bot)、[bot_tools](src/tools/bot.rs#bot_tools)
- 上层：[agent](knowledge/domains/agent.md)
- 相关：[turn-lifecycle](knowledge/contracts/agent/turn-lifecycle.md)、[session-service](knowledge/contracts/session-context/session-service.md)

**其他补充：** Bot 侧子代理同样遵循人类独占删除权；防子代理无限膨胀采取简单限额策略（限定最大子代理数量），不引入复杂自动清理。
