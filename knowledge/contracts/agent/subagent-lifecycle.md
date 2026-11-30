```node
node : subagent-lifecycle
status : enabled
summary : 子会话是独立完整的会话，走同一套回合基座；Hub 只负责转发完成通知，父会话取消不连带杀掉子会话。
x : 990
y : 692
w : 398
h : 396
domain : agent
```

**一句话：** subagent 不是挂在父回合里的临时回调，而是一个完整独立的会话；调度工具只是 `SessionService` 回合基座的另一种入口。

**必须做到：**

- 启动、发消息和人类操作共用同一条 `SessionService` 预占与启动路径，停止走同一套取消路径；Hub 只做完成路由，不持有运行状态或生命周期。
- 每个子会话都有自己的持久会话行（记录父子关系与深度）和独立执行配置，事件按自身会话分发，不混进父回合。
- 父会话给子会话发消息支持三种模式（`send.mode`）：`queue`（默认，子会话在跑时排队，当前回合结束后逐条新开回合）、`steer`（注入当前回合的下一个请求缝隙）、`stop_and_send`（停掉当前回合再起新回合）；用户对子会话保持只读。
- 深度上限固定为一层、不可嵌套，不设单个父会话的子会话并发上限。
- 取消不向下传播：取消父回合不会顺手取消子会话，想停哪个子会话必须显式指定。
- 完成靠持久事实和显式唤醒：结果从子会话持久记录读取，父邮箱对每个子会话只留最新一条；运行中的父会话在请求缝隙收到完成提醒，空闲父会话满足条件时被唤醒消费。
- 被停止的回合结果只进邮箱、不唤醒父会话；用户手动停止或删除子会话时，以 `stopped by user` / `deleted by user` 通知父会话，父会话自己操作时不给自己发通知。

**绝对不允许：**

- 让 Hub 自己维护第二套运行真相或接管子会话生命周期。
- 取消父回合时隐式连带取消子会话。
- 允许子会话再嵌套派生孙会话。
- 用隐形注入替代持久结果和显式完成提醒。

上层：[tools](knowledge/domains/tools.md)。
依据：[turn.rs](src/tools/subagent/turn.rs)、[hub.rs](src/tools/subagent/hub.rs)、[SessionService.start_turn](src/session/service/conversation.rs#SessionService.start_turn)、[session-service](knowledge/contracts/session-context/session-service.md)。
