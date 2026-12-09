```node
node : agent-loop
status : enabled
summary : 主循环控制流冻结：取消 > 步数 > 停止；先落库再执行工具；能力仅经 AgentDeps 注入。
domain : agent
x : 5094
y : 612
```

**背景：** 如果业务逻辑直接侵入 Agent 主循环或绕开落库直接执行工具，turn 生命周期、工具管线与会话真源会同时失序，任何新能力都会破坏可回放性。

**目标一句话：** 主循环只编排固定控制流，终止优先级恒为取消 > 步数 > 模型停止，一切扩展能力只通过 `AgentDeps` 注入。

**必须做到：**
- **固定控制流**：每步严格按「检查取消与步数 → 按需压缩 → 单次同步请求缝隙 → 组装视图 → 调用模型 → 落库输出 → 执行工具并落库结果」推进，即使发生压缩也只同步一次上下文。
- **固定终止优先级**：取消优先于步数上限，步数上限优先于模型自然停止；自动压缩期间被取消也归为 `TurnOutcome::Cancelled`。
- **先落库再执行**：模型返回的 authority Items 必须先经 `persist_new` 提交，再对完整的工具调用执行 `execute_tools` 并提交输出。
- **取消封口不擦除**：取消或流中断时保留已产出 Items，未执行或被打断的调用必须补齐中断结果，不留悬空 `FunctionCall`。
- **能力单口注入**：上下文准备、模型调用、持久化与工具执行全部通过 `AgentDeps` 抽象注入，主循环不持有业务状态。

**绝对不做：**
- 为单个业务需求修改主循环控制流或破坏终止优先级。
- 在模型输出落库前执行工具，或取消时抹除已产出内容。
- 跳过中断补位逻辑，导致下一轮看到悬空工具调用。

**靠什么：**
- 依据：[run](src/agent/core.rs#run)、[persist_or_stop](src/agent/core.rs#persist_or_stop)、[interrupted_outputs](src/agent/core.rs#interrupted_outputs)、[AgentDeps](src/agent/deps.rs#AgentDeps)、[TurnOutcome](src/agent/outcome.rs#TurnOutcome)、[AgentRuntime.AgentDeps.compact_if_needed](src/runtime/exec.rs#AgentRuntime.AgentDeps.compact_if_needed)
- 上层：[agent](knowledge/domains/agent.md)、[turn-lifecycle](knowledge/contracts/agent/turn-lifecycle.md)
- 相关：[context-compact](knowledge/contracts/session-context/context-compact.md)
