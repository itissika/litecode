```node
node : stream-projection
status : enabled
summary : 一次模型调用的输出只落一份日志，流式到达时开行并就地更新，调用返回时用权威结果封口。
x : 5364
y : 1458
domain : session-context
```

**背景：** 若流式增量与模型最终返回值各自写库，同一条输出会变成两份不同 `seq` 的记录，造成推理错序且重载无法自愈。

**目标一句话：** 一次模型调用的每个输出项只对应日志中唯一一行，流式到达时开行并就地更新，返回时用权威结果封口。

**必须做到：**
- **单调用独立映射**：每次模型调用维护独立的 `provider item id -> seq` 映射，仅在当次调用生命周期内有效。
- **一项一行单点更新**：首次感知某 item 时（added、首个 delta 或终态补开）开出唯一一行，后续所有增量只就地更新该行。
- **权威结果封口**：调用返回时以返回列表中的权威 `Item` 封口，不拿流里最后一次拼接结果冒充终态。
- **写失败即调用失败**：任意日志写入失败必须令整次模型调用失败，绝不允许“调用成功但日志残缺”。

**绝对不做：**
- 流式过程和调用返回值各写一份日志记录。
- 拿流式内容冒充完整终态；缺失权威列表时可用流内容封口，但必须显式标记为 `incomplete`。
- 吞掉日志写入错误让模型调用假装成功。

**靠什么：**
- 依据：[StreamProjection](src/runtime/stream_projection.rs#StreamProjection)、[StreamProjection.settle](src/runtime/stream_projection.rs#StreamProjection.settle)、[death_list_gate.rs](src/types/death_list_gate.rs)
- 上层：[session-context](knowledge/domains/session-context.md)
- 相关：[session-model](knowledge/contracts/session-context/session-model.md)、[turn-lifecycle](knowledge/contracts/agent/turn-lifecycle.md)、[llm-stream-contract](knowledge/contracts/llm/llm-stream-contract.md)
