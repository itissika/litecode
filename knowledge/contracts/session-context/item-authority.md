```node
node : item-authority
status : enabled
summary : 会话正文与流事件统一使用 authority 导出的 Responses Item 与 StreamEvent。
domain : session-context
x : 5094
y : 1062
```

**背景：** 在日志真源、模型请求与流式回放之间若各自维护自定义消息结构，字段映射与语义会在演进中不断漂移并引入无意义转换层。

**目标一句话：** 内核 transcript 正文与流事件只有一套权威类型——经 `authority` 再导出的 Responses `Item` 与 `StreamEvent`，绝不并存第二套消息方言。

**必须做到：**
- **全链路单一权威类型**：会话存储、视图派生、流式投影与回放全程直接使用 `authority` 再导出的 Responses `Item` 和 `StreamEvent`。
- **机械门禁守门**：通过死亡清单测试与 `types/transcript` 构造规则持续防回归，保证全链路类型与语义一致。

**绝对不做：**
- 另起炉灶定义平行的 `Message`、`ContentBlock` 或自制 `StreamEvent` 结构体。
- 在日志真源与模型请求之间夹入第二套自定义消息模型。

**靠什么：**
- 依据：[user_message](src/types/transcript.rs#user_message)、[death_list_gate.rs](src/types/death_list_gate.rs)
- 上层：[session-context](knowledge/domains/session-context.md)
- 相关：[session-model](knowledge/contracts/session-context/session-model.md)、[stream-projection](knowledge/contracts/session-context/stream-projection.md)
