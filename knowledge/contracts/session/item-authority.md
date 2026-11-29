```node
node : item-authority
status : enabled
summary : 会话正文与流事件统一使用经 authority 再导出的 Responses Item 与 StreamEvent，禁止自造平行消息方言。
x : 5094
y : 1062
domain : harness-core
```

**一句话：** 内核 transcript 和流事件只有一套权威类型——`async_openai::types::responses` 经 `authority` 再导出的类型，绝不再造第二套消息方言。

**必须做到：**

- 会话存储、视图派生、流式投影与回放全程使用 `authority` 再导出的 Responses Item 和流事件类型。
- 由死亡清单测试和 `types/transcript` 规则持续守门，确保全链路语义一致不漂移。

**绝对不允许：**

- 另起炉灶定义平行的 `Message`、`ContentBlock` 或自制 `StreamEvent` 结构体。
- 在日志真源和模型请求之间夹入第二套自定义消息模型。

依据：[user_message](src/types/transcript.rs#user_message)、[death_list_gate.rs](src/types/death_list_gate.rs)。
上层：[agent-harness-philosophy](knowledge/harness/agent-harness-philosophy.md)。
