```node
node : turn-lifecycle
status : enabled
summary : 一轮对话归内核持有，主循环控制流冻结（取消 > 步数 > 停止），输入只从请求缝隙进入，先落库再执行，取消只封口不抹历史。
x : 522
y : 558
w : 398
h : 414
domain : agent
```

**背景：** 若把一轮对话绑定到前端 tab 或网络连接，或在执行中途随意侵入主循环、绕开落库执行工具、取消时回滚历史，会导致掉线丢任务、状态撕裂与悬空工具调用。

**目标一句话：** 一轮对话是内核持有的独占执行单元，主循环控制流冻结且能力仅经 `AgentDeps` 注入，输入只经请求缝隙进入，先落库再执行，取消只做收尾不抹历史。

**必须做到：**
- **内核持有、先占位再启动**：turn 生命周期归内核所有，界面关闭或连接断开不影响当前回合跑完与收尾；同一会话一次只跑一轮，启动前预占回合位，启动失败立刻还位。
- **固定主循环与单口注入**：每步严格按「检查取消与步数 → 按需压缩 → 单次同步请求缝隙 → 组装视图 → 调用模型 → 落库输出 → 执行工具并落库结果」推进（即使发生压缩也只同步一次上下文）；终止优先级恒为取消 > 步数上限 > 模型停止（压缩期间被取消归为 `TurnOutcome::Cancelled`）；上下文、模型、持久化与工具执行全经 `AgentDeps` 注入，主循环不持有业务状态。
- **输入唯一缝隙**：运行中的用户消息与系统提醒只经 `sync_request_seam` 进入下一次请求；排队消息在落库前仅为输入，落库失败必须归还队列。
- **先落库再执行**：模型返回的 authority Items 必须先经 `persist_new` 提交，再对完整的工具调用执行 `execute_tools` 并提交输出；提交后下一步从真源重新派生视图。
- **取消封口与所有权收尾**：取消或流中断不擦除已产出内容或已完成副作用，未执行或被打断的调用必须补齐中断结果，绝不留悬空 `FunctionCall`；收尾按 turn 身份核对所有权，即使终态落库失败也必须发布完成通知。

**绝对不做：**
- 把 turn 生命周期绑在前端 tab 或网络连接上，或为单个业务需求改动主循环控制流与终止优先级。
- 让输入绕过请求缝隙直接篡改模型上下文，或在模型输出落库前执行工具。
- 取消时删掉已产出内容、回滚已发生副作用，或跳过中断补位留下悬空工具调用。
- 把「已发布完成通知」等同于「终态已落库」。

**靠什么：**
- 依据：[run](src/agent/core.rs#run)、[persist_or_stop](src/agent/core.rs#persist_or_stop)、[interrupted_outputs](src/agent/core.rs#interrupted_outputs)、[AgentDeps](src/agent/deps.rs#AgentDeps)、[TurnOutcome](src/agent/outcome.rs#TurnOutcome)、[AgentRuntime.AgentDeps.compact_if_needed](src/runtime/exec.rs#AgentRuntime.AgentDeps.compact_if_needed)、[sync_request_seam](src/runtime/exec.rs#sync_request_seam)、[SessionManager.finish_turn](src/session/manager.rs#SessionManager.finish_turn)、[emit_turn_completed](src/runtime/mod.rs#emit_turn_completed)
- 上层：[agent](knowledge/domains/agent.md)
- 相关：[session-context](knowledge/domains/session-context.md)、[turn-llm-binding](knowledge/contracts/agent/turn-llm-binding.md)、[session-service](knowledge/contracts/session-context/session-service.md)、[stream-projection](knowledge/contracts/session-context/stream-projection.md)、[context-compact](knowledge/contracts/session-context/context-compact.md)
