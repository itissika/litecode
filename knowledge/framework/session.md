```node
node : session
status : enabled
domain : harness-core
summary : 会话以业务日志（kind / body / seq / state）为唯一真源，单写者顺序落盘；子会话与主会话底层完全等价，只按入口区分权限。
x : 34
y : 350
w : 308
h : 373
```

**一句话**：会话的唯一真源是业务日志（`kind` / `body` / `seq` / `state`），一工作区一写者串行落盘；子会话与主会话在底层完全等价，差别只在谁能操作哪些入口。

**必须做到**：
- **顺序与不可变边界**：`seq` 单调分配、身份稳定；在途行允许更新并以同一个 `seq` 封口，封口后（`settled`）正文不可覆写；回退只删行，绝不复用旧 `seq` 身份。
- **三原语与单入口**：底层只暴露 `append` / `seal` / `truncate` 三个原语，Surface 从日志折叠而成；每个工作区只配一个 writer actor + 只读连接池。UI、subagent 与后台自动回合统一走 `SessionService`（见 [session-service](knowledge/contracts/session/session-service.md)），manager 只负责预占、锁与写入原语。
- **主子会话边界清晰**：`Item` 只是 `item/*` 载荷与模型投影，不等同于全部业务日志；子会话与主会话共享同一套底层模型，但人类对子会话只读（同时保留删除子会话的权限），父 Agent 只能经 `subagent` 工具启动、查看、发消息与停止，不具备删除子会话能力。

**绝对不允许**：
- 业务消费者绕过 writer actor 自行打开数据库写入，或覆写已封口行的正文。
- 给父 Agent 开放删除子会话的能力（子会话删除权只归人类）。

契约展开：[session-model](knowledge/contracts/session/session-model.md)、[turn-lifecycle](knowledge/contracts/agent/turn-lifecycle.md)。
上层：[agent-design](knowledge/design/agent-design.md)。
依据：[service.rs](src/session/service.rs)、[mod.rs](src/tools/subagent/mod.rs)。
