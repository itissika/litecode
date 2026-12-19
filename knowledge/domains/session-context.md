```node
node : session-context
status : enabled
summary : 会话事实日志是唯一真源且封口不可篡改，写入串行受软删守卫保护；发给模型的上下文每步实时派生，绝不回写原始日志。
x : 34
y : 350
w : 440
h : 460
domain : session-context
```

**背景：** 如果界面历史、模型上下文和持久化存储各自维护一套状态，回退、压缩、多端同步和删除很快会互相打架、造成数据分叉。

**目标一句话：** 业务事实日志是唯一真源，模型请求视图每步从日志实时派生，任何压缩、裁剪或提醒都绝不覆写已封口事实。

**必须做到：**
- **顺序单调与已封口不可变**：会话事实按严格单调顺序记录，未完成记录允许原地封口，一旦封口正文永久不可篡改；回退只截断尾部，绝不复用旧序号。
- **单写者与统一业务入口**：每个工作区的会话持久化严格串行写入、读写分离，所有端与后台任务共用唯一业务入口；提交边界清晰，已落盘后的下游失败绝不伪装回滚。
- **主子同构与软删守卫**：主会话与子会话共享同一底层模型，但删除权只归人类；移入垃圾桶的会话及其子树全链路拦截写入与后台推进，仅保留只读、恢复与彻底清空。
- **上下文实时派生、不污染真源**：每次调用模型前都从事实日志实时组装请求视图；历史压缩与媒体预算裁剪只作用于当次请求或派生摘要，任何上下文投递都先入日志再渲染。

**绝对不做：**
- 绕过统一写入口直写存储，或修改、覆写已经封口的事实正文。
- 持久化第二份“模型专用历史”，或为了省 token 与适配模型去篡改已落盘的历史和媒体。
- 放任任何写入或后台自动回合穿透垃圾桶守卫，或允许父代理删除子会话。
- 往模型上下文里塞入不入日志、无明确收益的隐式注入。

**靠什么：**
- 依据：[service.rs](src/session/service.rs)、[SessionService.trash_session](src/session/service/lifecycle.rs#SessionService.trash_session)、[ContextPipeline.build_view](src/context_pipeline/mod.rs#ContextPipeline.build_view)、[compact_input](src/context_pipeline/compact.rs#compact_input)、[drop_stale_media](src/context_pipeline/media_budget.rs#drop_stale_media)、[render_context_item](src/session/context_box.rs#render_context_item)
- 上层：[product-brief](knowledge/product-brief.md)
- 下层：[session-model](knowledge/contracts/session-context/session-model.md)、[session-service](knowledge/contracts/session-context/session-service.md)、[stream-projection](knowledge/contracts/session-context/stream-projection.md)、[context-view](knowledge/contracts/session-context/context-view.md)、[context-delivery](knowledge/contracts/session-context/context-delivery.md)、[context-budget](knowledge/contracts/session-context/context-budget.md)、[context-compact](knowledge/contracts/session-context/context-compact.md)
- 相关：[agent](knowledge/domains/agent.md)、[turn-lifecycle](knowledge/contracts/agent/turn-lifecycle.md)、[subagent-lifecycle](knowledge/contracts/agent/subagent-lifecycle.md)
