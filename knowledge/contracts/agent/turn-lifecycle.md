```node
node : turn-lifecycle
status : enabled
summary : 一轮对话归内核所有，输入只从请求缝隙进入，先落库再执行，取消只是收尾而非抹掉历史。
domain : agent
x : 522
y : 558
w : 398
h : 414
```

**背景：** 若把一轮对话绑定到前端 tab 或网络连接，或在执行中途随意改写上下文、取消时回滚历史，会导致掉线丢任务、状态撕裂与悬空工具调用。

**目标一句话：** 一轮对话是内核持有的独占执行单元，输入只经请求缝隙进入，先落库再执行，取消只做收尾不抹历史。

**必须做到：**
- **内核持有、与连接解耦**：turn 生命周期归内核所有，界面关闭或连接断开不影响当前回合跑完与收尾。
- **先占位再启动**：同一会话一次只跑一轮，启动前预占回合位，启动失败立刻还位。
- **输入唯一缝隙**：运行中的用户消息与系统提醒都经 `sync_request_seam` 进入下一次请求；排队消息在落库前仅为输入，落库失败必须归还队列。
- **先落库再执行**：模型输出先提交真源，再执行其中完整的工具调用；工具结果提交后，下一步从真源重新派生视图。
- **取消封口与所有权收尾**：取消不擦除已产出内容或已完成副作用，未执行/被打断的调用补齐中断结果；收尾按 turn 身份核对所有权，即使终态落库失败也必须发布完成通知。

**绝对不做：**
- 把 turn 生命周期绑在前端 tab 或网络连接上。
- 让输入绕过请求缝隙直接篡改模型上下文。
- 取消时删掉已产出内容、回滚已发生副作用，或留下无结果的工具调用。
- 把「已发布完成通知」等同于「终态已落库」。

**靠什么：**
- 依据：[run](src/agent/core.rs#run)、[persist_or_stop](src/agent/core.rs#persist_or_stop)、[interrupted_outputs](src/agent/core.rs#interrupted_outputs)、[sync_request_seam](src/runtime/exec.rs#sync_request_seam)、[SessionManager.finish_turn](src/session/manager.rs#SessionManager.finish_turn)、[emit_turn_completed](src/runtime/mod.rs#emit_turn_completed)
- 上层：[agent](knowledge/domains/agent.md)
- 下层：[agent-loop](knowledge/contracts/agent/agent-loop.md)、[turn-llm-binding](knowledge/contracts/agent/turn-llm-binding.md)、[turn-reservation](knowledge/contracts/session-context/turn-reservation.md)、[stream-projection](knowledge/contracts/session-context/stream-projection.md)
- 相关：[session-context](knowledge/domains/session-context.md)
