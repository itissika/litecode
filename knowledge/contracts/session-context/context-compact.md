```node
node : context-compact
status : enabled
summary : 压缩仅追加检查点、读时折叠摘要与保留段，每会话单任务经落库并读回校验通过才算成功。
domain : session-context
x : 5364
y : 612
```

**背景：** 长对话必须收缩上下文窗口，但若直接删改日志、机械截断或把内存拼装结果喂给模型，会破坏历史真源、拆断工具调用对并引发并发竞态。

**目标一句话：** 压缩只改模型看到的折叠视图、绝不改写日志事实；单会话同时只跑一个 episode，按 keep-recent + LLM 摘要追加检查点并读回校验通过才算成功。

**必须做到：**
- **追加检查点与读时折叠**：库里只追加 `compacted` 检查点、旧行原样留存；唯一落地路径是 keep-recent + LLM 摘要，落库后从 fold 重载工作集，绝不在内存直拼交付。
- **keep-recent 切割边界**：`find_keep_recent_cut` 必须保持 `FunctionCall` 与 `FunctionCallOutput` 同窗、assistant 段完整且不切到 leading summary 之前；整段落在窗口内切不出可丢弃前缀时跳过压缩。
- **单会话单任务与阈值边界**：每会话同一时刻只有一个压缩 episode（手动遇在跑直接拒绝，自动与超限恢复等待当前结果）；遵循 80% 准备线、等待线 `hard_limit - max(2%, 4096)` 与 100% 硬拒发线；普通压缩仅覆盖已封口历史，新消息与未提交尾部不参与触发判定但计入发送上限。
- **超限恢复输入**：模型报上下文超限时摘要输入切换为完整历史加当前新消息，放不下从最老丢弃、不拆工具对且至少保留最新用户消息；提交的检查点仍只覆盖已封口历史。
- **提交与读回校验分离**：写库是提交事实，读回并校验出可用 surface 才算完整成功；提交前失败不写库，提交后失败不回滚；读回失败先少量重试，仍失败标为“未验证”交由对话自行读回判定，失败仅释放任务且同轮不重开，每步取 surface 失败必须报错停。
- **唯一终态与取消边界**：episode 终态互斥唯一（成功 / 失败 / 取消）；正常 turn 结束或取消不中断压缩，仅回退、截断、删除前先取消并等待进入不再提交终态，同时阻断新压缩进场。

**绝对不做：**
- 机械裁剪历史，或在无已封口旧历史时硬压、放行本身已超限的新消息。
- 改写或删除库中旧行，或在内存直拼“摘要 + 保留段”绕开库直接喂给下一轮。
- 将读回失败当成成功，或把“已进入提交阶段的取消”误判为“一定未落库”。
- 因单个 turn 结束而掐断会话级压缩任务。

**靠什么：**
- 依据：[compact_input](src/context_pipeline/compact.rs#compact_input)、[commit_plan](src/context_pipeline/compact.rs#commit_plan)、[CompactPolicy.run_episode](src/context_pipeline/compact.rs#CompactPolicy.run_episode)、[CompactionInput](src/context_pipeline/compact.rs#CompactionInput)、[build_compaction_input](src/context_pipeline/compact.rs#build_compaction_input)、[rebuild_committed_surface](src/context_pipeline/compact.rs#rebuild_committed_surface)、[readback_failure_action](src/context_pipeline/compact.rs#readback_failure_action)、[find_keep_recent_cut](src/context_pipeline/keep_recent.rs#find_keep_recent_cut)、[tests.tool_pair_not_split](src/context_pipeline/keep_recent.rs#tests.tool_pair_not_split)、[SessionManager.try_begin_compaction_episode](src/session/manager.rs#SessionManager.try_begin_compaction_episode)、[CompactionEpisodeLease](src/session/manager.rs#CompactionEpisodeLease)、[SessionManager.try_begin_revert](src/session/manager.rs#SessionManager.try_begin_revert)、[SessionManager.remove_session_unchecked](src/session/manager.rs#SessionManager.remove_session_unchecked)、[ContextMeter.hard_limit](src/context_pipeline/context_meter.rs#ContextMeter.hard_limit)、[compact_wait_margin](src/context_pipeline/limits.rs#compact_wait_margin)、[AgentRuntime.compact_if_needed](src/runtime/exec.rs#AgentRuntime.compact_if_needed)、[AgentRuntime.call_model](src/runtime/exec.rs#AgentRuntime.call_model)、[SessionMutation](src/session/data/command.rs#SessionMutation)、[run](src/agent/core.rs#run)、[SessionController.start_manual_compact](src/client_protocol/controller/session_lifecycle.rs#SessionController.start_manual_compact)、[session_seq_g2_pipeline_reloads_fold_not_summary_plus_kept](src/types/death_list_gate.rs#session_seq_g2_pipeline_reloads_fold_not_summary_plus_kept)
- 上层：[context-view](knowledge/contracts/session-context/context-view.md)
- 相关：[session-model](knowledge/contracts/session-context/session-model.md)、[session-write-path](knowledge/contracts/session-context/session-write-path.md)、[turn-reservation](knowledge/contracts/session-context/turn-reservation.md)、[context-budget](knowledge/contracts/session-context/context-budget.md)
