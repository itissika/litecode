```node
node : context-view
status : enabled
summary : 模型视图每步从日志工作集实时派生且绝不回写，历史媒体仅单次可见并降级为文字占位。
domain : session-context
x : 748
y : 556
w : 336
h : 434
```

**背景：** 库里的日志回答“发生了什么”，模型视图回答“这一步该看到什么”；若把视图缓存成第二份存储或把媒体裁剪、协议适配写回日志，历史真源就会被污染。

**目标一句话：** 模型请求视图每步从权威工作集实时派生一次性副本，任何适配、单次媒体降级与压缩折叠都绝不回写原始日志。

**必须做到：**
- **每步派生一次性副本**：每步经 `ContextPipeline.build_view` 从权威工作集派生 `PreparedView`，补齐、协议适配与媒体剥离只改请求副本。
- **单次媒体视图与签名重基准**：模型仅在当次请求可见最新新增的用户或工具媒体（`fresh_from = last_model_produced + 1`），历史媒体由 `drop_stale_media` 在请求副本中降级为文字占位（绝不重发、避免重复计费与旧画面干扰推理），并重标受影响的带签名推理；压缩请求强制走 `strip_all_media` 硬门禁，任何情况下绝不携带媒体。库中只留轻量 `litecode-media:` 原址引子（零 Base64 落库）；工具归一化媒体在内存瞬态池发完即丢，用户上传媒体在 `.litecode/media/` 受 100 MB 有界 LRU 管控。
- **唯一有损出口为压缩**：不静默截短对话历史；唯一有损收缩路径是压缩摘要替换已持久前缀，未提交尾部不被吞。
- **提交边界与读回硬停**：提交前失败不落检查点、日志不变；提交后重载失败不回滚已落库检查点；读回失败记为“未验证”不算成功，每步取 surface 失败必须报错停，不拿旧视图续跑。
- **回退作废旧尾部**：回退立即令旧的未提交尾部失效，后续提交绝不能把已丢弃内容重新接回。

**绝对不做：**
- 把模型视图当第二份存储持久化，或把适配、媒体降级结果写回日志。
- 静默截短对话历史，或把历史媒体重新塞回后续模型请求。
- 把未提交尾部压进摘要，或将读回失败当作成功继续用旧视图执行。
- 在回退之后把已丢弃的尾部内容重新接回工作集。

**靠什么：**
- 依据：[PreparedView](src/context_pipeline/view.rs#PreparedView)、[ContextPipeline.build_view](src/context_pipeline/mod.rs#ContextPipeline.build_view)、[ContextPipeline.commit_step](src/context_pipeline/mod.rs#ContextPipeline.commit_step)、[ContextPipeline.commit_step_with_turn](src/context_pipeline/mod.rs#ContextPipeline.commit_step_with_turn)、[ContextPipeline.sync_turn_working](src/context_pipeline/mod.rs#ContextPipeline.sync_turn_working)、[drop_stale_media](src/context_pipeline/media_budget.rs#drop_stale_media)、[strip_all_media](src/context_pipeline/media_budget.rs#strip_all_media)、[check_request_media_budget](src/context_pipeline/media_budget.rs#check_request_media_budget)、[normalize_media](src/context_pipeline/media/normalize.rs#normalize_media)、[resolve_view_media](src/session/media.rs#resolve_view_media)、[rebuild_committed_surface](src/context_pipeline/compact.rs#rebuild_committed_surface)、[readback_failure_action](src/context_pipeline/compact.rs#readback_failure_action)、[AgentRuntime.compact_if_needed](src/runtime/exec.rs#AgentRuntime.compact_if_needed)、[session_seq_g2_pipeline_reloads_fold_not_summary_plus_kept](src/types/death_list_gate.rs#session_seq_g2_pipeline_reloads_fold_not_summary_plus_kept)
- 上层：[session-context](knowledge/domains/session-context.md)
- 下层：[context-budget](knowledge/contracts/session-context/context-budget.md)、[context-compact](knowledge/contracts/session-context/context-compact.md)
- 相关：[session-model](knowledge/contracts/session-context/session-model.md)
