```node
node : context
status : enabled
summary : 上下文视图每步从会话日志实时算出来，不是第二份历史存储；摘要只走 compact，媒体裁剪只改请求副本、绝不回写日志。
x : 288
y : 350
w : 452
h : 499
domain : harness-core
```

**一句话**：发给模型的请求视图是每一步从会话日志实时算出来的临时副本，不是第二份对话历史；历史压缩、媒体裁剪与提醒拼装都守着明确的函数边界，绝不篡改原始日志。

**必须做到**：
- **视图实时计算**：每步调用模型前经 `ContextPipeline.build_view` 从日志派生的工作集拼出请求副本，再由 `AgentRuntime.AgentDeps.call_model` 发出，不在数据库外另存一套对话历史。
- **摘要与媒体适配各有单入口**：历史摘要只走 `compact_input`（自动预算触发或手动触发）；图片等媒体超预算或超出模型能力时，只由 `drop_stale_media` 裁剪当前请求副本，原日志里的历史事实一字不动。
- **提醒入日志、统一渲染**：系统提醒先作为独立 `seq` 的业务日志事实落库，构建视图时再通过 `render_item` 渲染进请求，不做游离在日志之外的临时注入。
- **提交边界清晰**：`run` 循环里准备视图与提交增量各走单入口，失败即停；消息是否已落库只看提交边界，提交后下游失败就是提交后失败，绝不伪装成回滚。

**绝对不允许**：
- 持久化第二份“模型专用上下文历史”，让视图与会话日志分叉。
- 为了省 token 或适配模型能力去覆写已落盘的媒体或历史日志。
- 往上下文窗口里塞不走日志、不值 token 成本的隐式注入。

契约展开：[context-view](knowledge/contracts/context/context-view.md)、[reminder-log](knowledge/contracts/session/reminder-log.md)。
上层：[agent-design](knowledge/design/agent-design.md)。
依据：[mod.rs](src/context_pipeline/mod.rs)、[mod.rs](src/reminder/mod.rs)、[ContextPipeline.build_view](src/context_pipeline/mod.rs#ContextPipeline.build_view)、[AgentRuntime.AgentDeps.call_model](src/runtime/exec.rs#AgentRuntime.AgentDeps.call_model)、[compact_input](src/context_pipeline/compact.rs#compact_input)、[drop_stale_media](src/context_pipeline/media_budget.rs#drop_stale_media)、[run](src/agent/core.rs#run)、[render_item](src/reminder/mod.rs#render_item)。
