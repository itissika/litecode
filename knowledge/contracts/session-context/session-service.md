```node
node : session-service
status : enabled
summary : 会话业务唯一入口是 SessionService，SessionManager 提供独占占位与排他租约原语，垃圾桶软删对全链路写路径只读封锁。
x : 5688
y : 720
domain : session-context
```

**背景：** 如果 UI、subagent 与后台自动回合各自拼装回合启动、并发占位、回退或软删逻辑，会导致会话永久锁死、跨轮误关、预占泄漏与垃圾桶写穿透。

**目标一句话：** 会话业务动作唯一入口是 `SessionService`，`SessionManager` 守住单会话独占占位、排他租约与原子原语，已移入垃圾桶的会话树对一切写路径只读封锁。

**必须做到：**
- **统一业务入口与原语分层**：启动、停止、回退、手动压缩、队列流转与垃圾桶操作统一走 `SessionService`；`SessionManager` 只管预占、排他租约、seq 写入与收尾，service 只编排原语不另造状态或写路径。
- **单会话独占占位与收尾核对**：活动状态严格按 `Idle -> StartingTurn -> RunningTurn` 演进，取消与回退走 `Exclusive` 与 `RunningTurn` 互斥（忙碌时新请求直接拒绝不覆盖）；预占与 `TurnGuard` 计数严格配对，任何 spawn 失败或提前返回必还位；收尾只认匹配自身 `turn_id` 的轮次。
- **业务面与支撑面隔离**：生命周期、对话回合、权限、观测属于业务面并映射对外契约；投影读取、runtime 构造、压缩 worker、启动/GC、权限路由与自动回合装配属于内部支撑面，自动回合不对外暴露启动动作。
- **长动作全程持租约**：会话回退租约覆盖到投影刷新与帧发出之后；手动压缩先取得独占 episode 与全部输入再交 worker。
- **垃圾桶递归软删与只读守卫**：移入垃圾桶仅允许对非 bot 托管、无在跑子会话的根会话执行，按 `trashed_at` 递归覆盖整棵子树；恢复以根会话为单元递归清零，清空垃圾桶永久删除所有已软删根会话树。所有写 RPC 经 `is_trashed_async` 拦截，全部后台 `auto_turn`（`try_begin_pending_flush` 与 `plan_idle_turn`）遇 `trashed_at` 一律跳过，仅保留只读、恢复与清空。

**绝对不做：**
- 在 UI、subagent 或自动回合中各自拼装回合启动流程，或在业务侧维护第二套“会话是否忙碌”状态标志。
- 预占后漏释放导致会话永久锁死，或不核对 `turn_id` 误关其他轮次。
- 让 `SessionService` 绕过原语直写库，把 `SessionManager` 变成第二业务入口，或将内部支撑面暴露为外部 API。
- 允许直接软删/恢复子会话、软删含运行中子会话的树，或放任写 RPC 与后台 `auto_turn` 写入已进垃圾桶的会话。

**靠什么：**
- 依据：[SessionService](src/session/service.rs#SessionService)、[SessionService.start_turn](src/session/service/conversation.rs#SessionService.start_turn)、[SessionService.revert_to_user_anchor](src/session/service/conversation.rs#SessionService.revert_to_user_anchor)、[SessionService.start_manual_compaction](src/session/service/conversation.rs#SessionService.start_manual_compaction)、[SessionService.trash_session](src/session/service/lifecycle.rs#SessionService.trash_session)、[SessionService.restore_session](src/session/service/lifecycle.rs#SessionService.restore_session)、[SessionService.empty_trash](src/session/service/lifecycle.rs#SessionService.empty_trash)、[SessionService.is_trashed_async](src/session/service/lifecycle.rs#SessionService.is_trashed_async)、[set_trashed_tree](src/session/data/sqlite/folders.rs#set_trashed_tree)、[try_begin_pending_flush](src/runtime/pending_auto_turn.rs#try_begin_pending_flush)、[plan_idle_turn](src/session/service.rs#SessionService)、[SessionManager](src/session/manager.rs#SessionManager)、[SessionActivity](src/session/manager.rs#SessionActivity)、[SessionManager.reserve_turn](src/session/manager.rs#SessionManager.reserve_turn)、[SessionManager.release_turn_reservation](src/session/manager.rs#SessionManager.release_turn_reservation)、[SessionManager.start_turn](src/session/manager.rs#SessionManager.start_turn)、[SessionManager.finish_turn](src/session/manager.rs#SessionManager.finish_turn)、[TurnGuard.begin_turn](src/config/turn_guard.rs#TurnGuard.begin_turn)、[TurnGuard.end_turn](src/config/turn_guard.rs#TurnGuard.end_turn)、[session_layer_does_not_absorb_the_hub](tests/architecture_layers.rs#session_layer_does_not_absorb_the_hub)
- 上层：[session-context](knowledge/domains/session-context.md)
- 相关：[session-model](knowledge/contracts/session-context/session-model.md)、[turn-lifecycle](knowledge/contracts/agent/turn-lifecycle.md)
