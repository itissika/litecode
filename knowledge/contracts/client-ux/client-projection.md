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

**一句话：** 客户端可以缓存和乐观展示，但不能把前端状态变成第二份会话真源。

**必须做到：**

- 按 `(session, seq)` 镜像服务端权威行，同一个 `seq` 整行替换；行生命周期由 Rust `LogState` 序列化与前端 TS 契约共同约束，客户端按契约消费，不靠临时兜底猜「已定稿」。
- 严格区分两个游标：存活尾部用于回退时删尾，分配高水位用于重连时补缺口，两者不可混用。
- 排队消息和乐观气泡只作临时展示，不拥有永久日志身份，只有服务端落库行才算事实；断线不保证立刻清掉 pending 展示。
- 重连通过快照加增量补齐缺口，重复加载按 `seq` 幂等覆盖，陈旧快照不得把已删除的行拉回来。
- 流式平滑只做显示缓冲，不改变事实顺序；死亡清单测试守门，封禁客户端自造第二套对话语义。
- 子会话事件按各自 `session` 独立分发；关闭 tab 或断开连接只结束视图，不取消内核里的执行。

**绝对不允许：**

- 在前端另造一套脱离 `(session, seq)` 的消息真相或对话状态机。
- 混用存活尾部游标与分配高水位游标。
- 让过期的快照把已经回退或删除的日志行重新塞回列表。
- 在关闭 tab 或断连时顺手取消正在运行的回合。

契约展开：[connection-ask-registry](knowledge/contracts/client-ux/connection-ask-registry.md)。
上层：[client-ux](knowledge/domains/client-ux.md)。相关：[session-model](knowledge/contracts/session-context/session-model.md)。
依据：[LogState](src/session/model.rs#LogState)、[protocol.rs](src/client_protocol/protocol.rs)、[messageStore.ts](web/src/stores/messageStore.ts)。
