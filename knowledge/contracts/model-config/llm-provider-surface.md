```node
node : llm-provider-surface
status : enabled
summary : LLM 产品面唯一流式入口，按目录协议路由 codec，方言不外泄且无平行非流式入口。
domain : model-config
x : 5364
y : 1566
```

**背景：** 如果各供应商协议方言泄漏到业务层，或同时存在流式与非流式两套产品入口，运行时投影、turn 绑定与客户端事件回放就会分叉失控。

**目标一句话：** 产品层只面对 `LlmProvider`、`ModelRequest` 与 authority Items，所有调用唯一经 `complete_with_stream_events` 按目录协议分派到对应 codec。

**必须做到：**
- **唯一流式产品入口**：所有 `LlmProvider` 实现必须显式提供 `complete_with_stream_events`，并在完成过程中发射 authority `StreamEvents`，绝不另开平行非流式产品入口。
- **按协议目录选型**：通过 `provider_from_model` 与 `codec::build` 按 `EndpointKind` 穷举路由到 `ResponsesCodec`、`ChatCompletionsCodec` 或 `MessagesCodec`，不按供应商 ID 分支。
- **方言隔离在 codec 内**：线协议编码、头渲染与鉴权全部收敛在 `llm::codec` 内；codec 只做协议塑形，不越权替上游做内容裁剪策略。
- **终态与错误语义统一**：`response.completed` 与 `response.incomplete` 产出最终 Items，用户中止停止读流并以同一 `item_id` 封口为 `incomplete`，`response.failed` / `error` 保持为错误。

**绝对不做：**
- 在任何 `LlmProvider` 实现中静默丢弃 `on_event` 回调。
- 开设绕过流式事件通道的第二套非流式产品调用入口。
- 在 codec 内按 provider id 写特判，或把供应商线协议类型泄漏到产品层。

**靠什么：**
- 依据：[LlmProvider](src/llm/provider.rs#LlmProvider)、[provider_from_model](src/llm/mod.rs#provider_from_model)、[build](src/llm/codec/mod.rs#build)、[ResponsesCodec.LlmProvider.complete_with_stream_events](src/llm/codec/responses.rs#ResponsesCodec.LlmProvider.complete_with_stream_events)、[ChatCompletionsCodec.LlmProvider.complete_with_stream_events](src/llm/codec/chat.rs#ChatCompletionsCodec.LlmProvider.complete_with_stream_events)、[MessagesCodec.LlmProvider.complete_with_stream_events](src/llm/codec/messages.rs#MessagesCodec.LlmProvider.complete_with_stream_events)
- 上层：[model-config](knowledge/domains/model-config.md)
- 下层：[llm-stream-contract](knowledge/contracts/model-config/llm-stream-contract.md)
- 相关：[turn-llm-binding](knowledge/contracts/agent/turn-llm-binding.md)
