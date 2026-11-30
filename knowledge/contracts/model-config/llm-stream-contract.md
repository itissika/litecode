```node
node : llm-stream-contract
status : enabled
summary : 流契约单口闸门：工具 delta 前先开行，中止按原 item_id 封口为 incomplete。
domain : model-config
x : 5094
y : 1512
```

**背景：** 不同模型供应商的流式事件顺序差异很大，若工具参数 delta 早于 `output_item.added` 到达，或中断时另拼方言，会导致工具名迟到、前端投影开行失败与悬空调用。

**目标一句话：** 所有 codec 的实时权威流事件必须经过 `forward_stream_event` 单口闸门，保证先开行再推 delta、用户中止按原 `item_id` 封口。

**必须做到：**
- **唯一转发闸门**：所有 codec 发射权威流事件都必须经 `forward_stream_event` 转发，不得直接调用 `on_event`。
- **先开行后 delta**：任意工具调用的 `function_call_arguments.delta` 到达前，同一 `item_id` 必先发出 `output_item.added`；若上游遗漏，由闸门自动合成，后续补到非空工具名时再发补丁 `added`。
- **中断原位封口**：用户中止或流中断时立即停止读取 SSE，经 `StreamItemAccumulator` 与 `mark_items_incomplete` 用已打开的同一 `item_id` 将未完成项封口为 `incomplete`。
- **重连与压缩隔离**：断流重连与压缩请求的作用域边界受控，避免错误把中断流拼成损坏的终态。

**绝对不做：**
- 绕过 `forward_stream_event` 直接把上游流事件推给 `on_event`。
- 对早期空工具名直接 fail-closed 报错，阻断晚到工具名的供应商流。
- 在中止时用 raw delta 另拼一套平行方言，而不沿用已打开的 `item_id`。

**靠什么：**
- 依据：[forward_stream_event](src/llm/codec/stream_contract.rs#forward_stream_event)、[StreamItemAccumulator](src/llm/codec/stream_contract.rs#StreamItemAccumulator)、[mark_items_incomplete](src/llm/codec/stream_contract.rs#mark_items_incomplete)、[scope_compaction](src/llm/reconnect.rs#scope_compaction)
- 上层：[model-config](knowledge/domains/model-config.md)、[llm-provider-surface](knowledge/contracts/model-config/llm-provider-surface.md)
- 相关：[stream-projection](knowledge/contracts/session-context/stream-projection.md)
