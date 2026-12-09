```node
node : session-context
status : enabled
summary : 会话业务日志是唯一真源，一工作区单写者落盘且带软删写守卫；发给模型的上下文视图每步实时派生，绝不篡改原始日志。
domain : session-context
x : 34
y : 350
w : 440
h : 460
```

**背景：** 如果界面历史、模型上下文和持久化记录各存一套状态，回退、压缩、多端同步和软删很快会互相打架、出现数据分叉。

**目标一句话：** 业务日志是唯一真源，模型请求视图每步从日志实时派生，任何压缩、裁剪或提醒都绝不覆写已封口事实。

**必须做到：**
- **单调顺序与不可变边界**：日志以 `kind / body / seq / state` 落盘，`seq` 单调分配；在途行允许以同 `seq` 封口，封口后（`settled`）正文不可覆写；回退只删尾，绝不复用旧 `seq`。
- **单写者与唯一业务入口**：每工作区只配一个 writer actor + 只读连接池，底层仅暴露 `append / seal / truncate` 三原语；UI、subagent 与后台自动回合统一走 `SessionService`。
- **主子等价与垃圾桶守卫**：主子会话共享同一底层模型，但子会话删除权只归人类；移入垃圾桶（`trashed_at`）递归覆盖子树，全链路写 RPC 与后台 `auto_turn` 一律拦截，仅保留只读、恢复与清空。
- **上下文实时派生、不回写日志**：每步调用模型前经 `ContextPipeline.build_view` 从日志派生的工作集实时组装请求副本；历史摘要只走 `compact_input`，媒体超预算只由 `drop_stale_media` 裁剪请求副本，上下文投递先落日志再经 `render_context_item` 渲染。
- **提交边界清晰**：准备视图与提交增量各走单入口，失败即停；已提交后的下游失败就是提交后失败，绝不伪装回滚。

**绝对不做：**
- 绕过 writer actor 直写数据库，或覆写已封口日志正文。
- 持久化第二份“模型专用历史”，或为了省 token / 适配模型去篡改已落盘的媒体与历史行。
- 放任任何写 RPC 或后台自动回合绕过 `trashed_at` 守卫写入已进垃圾桶的会话，或给父 Agent 开放删除子会话权限。
- 往上下文窗口里做不入日志、不值 token 成本的隐式注入。

**靠什么：**
- 依据：[service.rs](src/session/service.rs)、[SessionService.trash_session](src/session/service/lifecycle.rs#SessionService.trash_session)、[ContextPipeline.build_view](src/context_pipeline/mod.rs#ContextPipeline.build_view)、[compact_input](src/context_pipeline/compact.rs#compact_input)、[drop_stale_media](src/context_pipeline/media_budget.rs#drop_stale_media)、[render_context_item](src/session/context_box.rs#render_context_item)
- 上层：[agent](knowledge/domains/agent.md)
- 下层：[session-model](knowledge/contracts/session-context/session-model.md)、[session-service](knowledge/contracts/session-context/session-service.md)、[session-write-path](knowledge/contracts/session-context/session-write-path.md)、[item-authority](knowledge/contracts/session-context/item-authority.md)、[stream-projection](knowledge/contracts/session-context/stream-projection.md)、[turn-reservation](knowledge/contracts/session-context/turn-reservation.md)、[reminder-log](knowledge/contracts/session-context/reminder-log.md)、[context-view](knowledge/contracts/session-context/context-view.md)、[context-budget](knowledge/contracts/session-context/context-budget.md)、[context-compact](knowledge/contracts/session-context/context-compact.md)
- 相关：[turn-lifecycle](knowledge/contracts/agent/turn-lifecycle.md)、[subagent-lifecycle](knowledge/contracts/agent/subagent-lifecycle.md)
