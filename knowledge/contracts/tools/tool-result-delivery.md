```node
node : tool-result-delivery
status : enabled
summary : 按 call_id 配对保序回放、编码失败降级，清理孤儿结果并封口悬空调用。
domain : tools
x : 2124
y : 378
```

**背景：** 并发执行下各工具完成先后不一，且中途取消、结果编码异常或进程崩溃都可能留下缺少回答的悬空调用或无主孤儿结果，直接破坏模型对话上下文与持久化日志一致性。

**目标一句话：** 每次工具调用都产出且仅产出一份结果，严格按模型原始调用顺序回放，并确保持久化日志无孤儿结果、无尾部悬空调用。

**必须做到：**
- **配对与严格保序**：执行结果按 `call_id` 配对后，严格按模型发出调用的原始顺序组装回放，不受并发完成先后影响。
- **缺失与编码兜底**：整组取消或未跑完的调用统一补中断输出；单条结果编码失败时降级为错误文本交付，绝不静默丢弃。
- **落库孤儿清理**：提交 turn 增量落库前丢弃无对应调用记录的孤儿结果，确保每条持久化结果都有合法 `call_id` 归属。
- **恢复补齐与尾部封口**：恢复阶段对未回答调用默认只在内存临时视图补齐「中断」输出、不主动写盘；仅当日志尾部确实无法收尾时才追加落盘封口，且保持中断文案一致。

**绝对不做：**
- 按并发任务完成先后乱序向模型交付工具结果。
- 让模型上下文中出现缺少结果的悬空调用，或把无对应调用的孤儿结果写入 SQLite。
- 在编码失败或异常中断时静默吞掉单条调用结果。

**靠什么：**
- 依据：[outputs_from_tool_results](src/tool/executor.rs#outputs_from_tool_results)、[function_call_output_item](src/tool/executor.rs#function_call_output_item)、[interrupted_outputs](src/agent/core.rs#interrupted_outputs)、[Session.commit_turn_delta_with_orphan_cleanup](src/session/data/sqlite/session.rs#Session.commit_turn_delta_with_orphan_cleanup)、[Session.pad_unanswered_calls](src/session/data/sqlite/session.rs#Session.pad_unanswered_calls)、[Session.seal_tail_unanswered_calls](src/session/data/sqlite/session.rs#Session.seal_tail_unanswered_calls)、[seal_tail_unanswered_calls](src/session/data/writer.rs#seal_tail_unanswered_calls)
- 上层：[tools](knowledge/domains/tools.md)
- 相关：[tool-pipeline](knowledge/contracts/tools/tool-pipeline.md)、[tool-call-contract](knowledge/contracts/tools/tool-call-contract.md)、[tool-output-shaping](knowledge/contracts/tools/tool-output-shaping.md)
