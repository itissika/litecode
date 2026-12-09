```node
node : subagent-lifecycle
status : enabled
summary : 子会话是独立完整的会话，走同一套回合基座；Hub 只转发完成通知，父取消不连带杀子会话。
domain : agent
x : 990
y : 692
w : 398
h : 396
```

**背景：** 如果把 subagent 做成挂在父回合里的临时回调，或让调度器另起一套运行状态，并发控制、历史持久化与取消语义都会与主会话割裂。

**目标一句话：** 子会话是走同一套 `SessionService` 回合基座的独立完整会话，Hub 只做完成路由、不持有运行状态。

**必须做到：**
- **复用同一回合基座**：启动、发消息与人类操作共用同一条 `SessionService` 预占与启动路径，停止走同一套取消路径；Hub 仅路由完成通知。
- **独立会话与事件隔离**：每个子会话拥有独立持久会话行（含父子关系与深度）与执行配置，事件按自身会话分发，不混入父回合。
- **三种父发子模式**：支持 `queue`（默认排队新开回合）、`steer`（注入当前回合下一请求缝隙）与 `stop_and_send`（停掉当前回合再起新回合）；用户对子会话保持只读。
- **单层不可嵌套**：深度上限固定为一层、禁止派生孙会话，不设单个父会话的子会话并发上限。
- **取消不向下传播**：取消父回合不会隐式取消子会话，停止子会话必须显式指定目标。
- **持久事实与直接事件投递**：结果从子会话持久记录读取，Hub 在子会话结算/停止/删除时直接向父会话的 `ContextBox` 投递 `ctx/event`（同子会话带 `replace_key` 防积压）；正常结算带 `WakeIfWatched` 经统一 `context_wake` 唤醒父会话，用户手动停止或删除仅以 `NoWake` 分别准确投递 `stopped by user` / `deleted by user`（删除无跳转目标）。

**绝对不做：**
- 让 Hub 维护第二套运行真相或接管子会话生命周期。
- 取消父回合时隐式连带取消子会话，或允许子会话继续嵌套派生孙会话。
- 用隐形提示词注入替代持久结果和显式完成提醒。

**靠什么：**
- 依据：[turn.rs](src/tools/subagent/turn.rs)、[hub.rs](src/tools/subagent/hub.rs)、[SessionService.start_turn](src/session/service/conversation.rs#SessionService.start_turn)
- 上层：[agent](knowledge/domains/agent.md)
- 相关：[tools](knowledge/domains/tools.md)、[session-service](knowledge/contracts/session-context/session-service.md)、[turn-lifecycle](knowledge/contracts/agent/turn-lifecycle.md)
