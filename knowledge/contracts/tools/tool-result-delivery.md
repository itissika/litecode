```node
node : tool-result-delivery
status : enabled
summary : 负责结果按 call_id 配对、按调用顺序回放、编码失败降级以及落库孤儿清理与尾部封口。
x : 2394
y : 378
w : 416
h : 537
domain : tools-permission
```

**目标：** 界定执行结束后的交付边界——保证每个调用都有且仅有一条结果、严格按模型发出顺序回放，并确保持久化日志中不存在孤儿结果或悬空调用（执行期取消/超时信号归 [tool-call-lifecycle](knowledge/contracts/tools/tool-call-lifecycle.md)）。

**必须做到：**

- **配对与保序：** 结果按 `call_id` 配对后，严格按模型原始调用顺序回放，不按完成先后乱序交付。
- **缺失与编码兜底：** 整组取消或未跑完的调用补中断输出；单条结果编码失败时降级为错误文本，绝不静默丢弃。
- **持久化一致性：** 落库前丢弃无对应调用的孤儿结果，并对尾部未回答的调用做封口。
- **恢复语义：** 恢复阶段补齐的「中断」默认只进内存临时视图不写盘；仅当日志尾部确实无法收尾时才追加落盘封口，且保持文案一致。

**绝对不做：**

- 按并发完成先后交付结果。
- 让模型看到缺少结果的悬空调用，或把孤儿结果写入数据库。

依据：[outputs_from_tool_results](src/tool/executor.rs#outputs_from_tool_results)、[interrupted_outputs](src/agent/core.rs#interrupted_outputs)、[function_call_output_item](src/tool/executor.rs#function_call_output_item)、[Session.commit_turn_delta_with_orphan_cleanup](src/session/data/sqlite/session.rs#Session.commit_turn_delta_with_orphan_cleanup)、[Session.pad_unanswered_calls](src/session/data/sqlite/session.rs#Session.pad_unanswered_calls)、[Session.seal_tail_unanswered_calls](src/session/data/sqlite/session.rs#Session.seal_tail_unanswered_calls)、[seal_tail_unanswered_calls](src/session/data/writer.rs#seal_tail_unanswered_calls)。

上层：[tool-call-contract](knowledge/contracts/tools/tool-call-contract.md)。
相关：[tool-call-lifecycle](knowledge/contracts/tools/tool-call-lifecycle.md)、[tool-identity](knowledge/contracts/tools/tool-identity.md)。
