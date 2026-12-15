```node
node : context-delivery
status : enabled
summary : 去中心化上下文投递契约：内核只提供只读活脊骨视图与通用 ContextBox，活状态与一次性事件分离、原子落盘且同缝隙隐藏状态自动合并。
x : 5094
y : 1962
domain : session-context
```

**背景：** 过去中心化的 `src/reminder/` 引擎把具体业务耦合进了会话内核与上下文管线，一边在存储层解析业务字段，一边在请求缝隙做非原子排空与回滚，导致错报、重复、漏报且改业务要跨多层打补丁。

**目标一句话：** 上下文维护职责反转回外部提供方自治；内核只提供业务无关的只读活脊骨视图（`ContextSpineView`）和通用投递箱（`ContextBox` + 原子 `CommitContextBatch`），落盘即冻结正文，视图只做纯渲染。

**必须做到：**
- **内核零业务耦合**：`src/session/`、`src/context_pipeline/` 与 `src/agent/` 不含任何具体业务枚举、业务文案拼接、工具输出业务字段解析或跨源互斥特判。
- **状态与事件分离**：活状态（`ctx/state`）由提供方自主决定投递时机（`env` 按 `(key, version)` 实时差分；`todo`/`plan`/`memory` 相互解耦，平时不复读模型自身工具调用，仅在压缩后 `has_checkpoint` 首次恢复投递），随压缩与回退自动离开 `ContextSpineView` 并自然重投；一次性异步事件（`ctx/event`）由提供方直接投递并按 `event_id` 经 `session_operations` 保证持久幂等。
- **单通道原子落盘与防洪水合并**：请求缝隙在压缩之后单次执行，按「非破坏性 `peek_all` → 单事务 `CommitContextBatch` → 成功后 `ack`」提交，失败不丢项；同一缝隙的多个隐藏 `ctx/state` 自动合并为单条 `ctx/state` 行（`1 行 = 1 seq = 1 user Item`），保护模型权重与 Prompt Cache 前缀稳定。
- **视图纯渲染与老库只读回放**：模型视图经 `render_context_item` 直接渲染冻结 `text`；历史 SQLite 中的 `reminder/*` 行以只读 `EventType::LegacyReminder` 正常加载并保持原可见性，禁止新写。

**绝对不做：**
- 在内核中按业务来源名写特判、拼接业务文案、解析工具输出 JSON，或为兼容旧引擎保留双轨壳。
- 在请求缝隙做「先排空内存邮箱 → 逐条写盘 → 失败回滚」的脆弱胶水。
- 在单个事件里夹带其他状态源的快照，或做不入日志的临时隐式注入。

**靠什么：**
- 依据：[context_box.rs](src/session/context_box.rs)、[render_context_item](src/session/context_box.rs#render_context_item)、[merge_hidden_states](src/session/context_box.rs#merge_hidden_states)、[Session.commit_context_batch](src/session/data/sqlite/session.rs#Session.commit_context_batch)、[context_providers.rs](src/runtime/context_providers.rs)、[context_wake.rs](src/runtime/context_wake.rs)
- 上层：[session-context](knowledge/domains/session-context.md)
- 相关：[session-model](knowledge/contracts/session-context/session-model.md)、[context-compact](knowledge/contracts/session-context/context-compact.md)
