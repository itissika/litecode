```node
node : client-projection
status : enabled
summary : 客户端只按 session 与 seq 镜像服务端事实行，快照与增量负责补缺口，乐观气泡没有日志身份。
domain : client-ux
x : 270
y : 558
w : 416
h : 414
```

**背景：** 客户端为了交互流畅需要本地缓存与乐观展示，但如果据此演化出独立于服务端日志的消息状态机，重连、回退与多标签切换必然出现行错乱或幽灵消息。

**目标一句话：** 客户端只做 `(session, seq)` 服务端事实行的幂等投影，绝不维护第二份会话真源。

**必须做到：**
- **按 `(session, seq)` 镜像**：同一 `seq` 整行替换；行生命周期严格按 Rust `LogState` 序列化与前端 TS 契约消费，不靠临时启发式猜测“已定稿”。
- **双游标严格分离**：存活尾部游标仅用于回退删尾，分配高水位游标仅用于重连补缺口，二者互不混用。
- **乐观展示无日志身份**：排队消息与乐观气泡仅作临时展示，只有服务端落库行才算事实；断线不强求立刻清空 pending 展示。
- **幂等重连与防回流**：重连通过快照加增量补齐缺口，重复加载按 `seq` 幂等覆盖，陈旧快照不得复活已回退或删除的行。
- **视图与执行解耦**：流式平滑只做显示缓冲不改事实顺序；子会话按各自 `session` 独立分发；关 tab 或断连只结束视图，不取消内核执行。

**绝对不做：**
- 在前端另造脱离 `(session, seq)` 的消息真源或旧对话方言（由死亡清单测试守门封禁）。
- 混用存活尾部游标与分配高水位游标，或允许过期快照把已删行重新写回列表。
- 在关闭 tab 或断开连接时顺手取消正在运行的回合。

**靠什么：**
- 依据：[LogState](src/session/model.rs#LogState)、[protocol.rs](src/client_protocol/protocol.rs)、[messageStore.ts](web/src/stores/messageStore.ts)
- 上层：[client-ux](knowledge/domains/client-ux.md)
- 下层：[connection-ask-registry](knowledge/contracts/client-ux/connection-ask-registry.md)
- 相关：[session-model](knowledge/contracts/session-context/session-model.md)
