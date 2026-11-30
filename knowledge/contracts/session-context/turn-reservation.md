```node
node : turn-reservation
status : enabled
summary : 一个会话同一时刻只执行一件事，开始前先占位、结束或失败必还位，收尾只认自己的 turn_id。
domain : session-context
x : 5094
y : 2952
```

**背景：** 会话并发启动多轮对话或在异常路径漏释放占位，会导致会话永久卡死、状态覆盖或跨轮误关别人的执行实例。

**目标一句话：** 一个会话同一时刻只允许一个活动占位，开始前先预占、任何结束或失败路径必须归还，且收尾只认归属自身的 `turn_id`。

**必须做到：**
- **三段状态与互斥排他**：活动状态严格按 `Idle -> StartingTurn -> RunningTurn` 演进，仅占位成功者可进入 `RunningTurn`；取消与回退走 `Exclusive` 与 `RunningTurn` 互斥，先等当前轮结束再接管；忙碌时新请求直接拒绝，不排队不覆盖。
- **占位与全局计数严格配对**：预占时 `TurnGuard` 计数 `+1`，释放时 `-1`，一进一出绝不落单。
- **失败路径必还位**：spawn 失败或任意提前返回都必须立刻退回占位与计数。
- **按 `turn_id` 核对收尾**：收尾动作只关闭匹配自身 `turn_id` 的轮次，对不上则不做任何状态变更。

**绝对不做：**
- 预占后漏释放导致会话被永久锁死。
- 不核对 `turn_id` 直接改写会话活动状态，误关其他轮次。
- 在业务侧维护第二套“会话是否忙碌”的状态标志。

**靠什么：**
- 依据：[SessionActivity](src/session/manager.rs#SessionActivity)、[SessionManager.reserve_turn](src/session/manager.rs#SessionManager.reserve_turn)、[SessionManager.release_turn_reservation](src/session/manager.rs#SessionManager.release_turn_reservation)、[SessionManager.start_turn](src/session/manager.rs#SessionManager.start_turn)、[SessionManager.finish_turn](src/session/manager.rs#SessionManager.finish_turn)、[TurnGuard.begin_turn](src/config/turn_guard.rs#TurnGuard.begin_turn)、[TurnGuard.end_turn](src/config/turn_guard.rs#TurnGuard.end_turn)
- 上层：[turn-lifecycle](knowledge/contracts/agent/turn-lifecycle.md)
- 相关：[session-service](knowledge/contracts/session-context/session-service.md)
