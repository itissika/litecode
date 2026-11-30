```node
node : session-service
status : enabled
summary : 会话业务与垃圾桶软删守卫统一走 SessionService，SessionManager 只供原语。
domain : session-context
x : 5688
y : 720
```

**背景：** 如果 UI、subagent 与后台自动回合各自拼装回合启动、回退或软删逻辑，预占释放、队列清理与垃圾桶只读守卫会立刻分叉。

**目标一句话：** 会话业务动作唯一入口是 `SessionService`，`SessionManager` 只提供原子原语，已移入垃圾桶的会话树对一切写路径只读封锁。

**必须做到：**
- **统一业务入口与原语分层**：启动、停止、回退、手动压缩、队列流转、垃圾桶操作统一走 `SessionService`；`SessionManager` 只管预占、排他租约、seq 与写入、收尾，service 只编排原语不另造状态或写路径。
- **业务面与支撑面隔离**：生命周期、对话回合、权限、观测属于业务面并映射为对外契约；投影读取、runtime 构造、压缩 worker、启动/GC、权限路由与自动回合装配属于内部支撑面，自动回合不对外暴露启动动作。
- **长动作全程持租约**：会话回退租约覆盖到投影刷新与帧发出之后，文件回退覆盖到工作区恢复与结果帧发出之后；手动压缩先取得独占 episode 与全部输入再交 worker。
- **垃圾桶递归软删与只读守卫**：移入垃圾桶仅允许对非 bot 托管、无在跑子会话的根会话执行，按 `trashed_at` 递归覆盖整棵子树；恢复同样以根会话为单元递归清零，清空垃圾桶永久删除所有已软删根会话树。所有写 RPC 经 `is_trashed_async` 拦截，全部后台 `auto_turn`（`try_begin_pending_flush` 与 `plan_idle_turn`）遇 `trashed_at` 一律跳过，仅保留只读、恢复与清空。

**绝对不做：**
- 在 UI、subagent 或自动回合中各自拼装回合启动流程。
- 让 `SessionService` 绕过原语直写库，或把 `SessionManager` 变成第二业务入口。
- 把内部支撑面（runtime 句柄、压缩 worker、自动回合触发器）或“何时自动继续”的决策权暴露为外部 API。
- 允许直接软删/恢复子会话、软删含运行中子会话的树，或放任写 RPC 与后台 `auto_turn` 写入已进垃圾桶的会话。

**靠什么：**
- 依据：[SessionService](src/session/service.rs#SessionService)、[SessionService.start_turn](src/session/service/conversation.rs#SessionService.start_turn)、[SessionService.revert_to_user_anchor](src/session/service/conversation.rs#SessionService.revert_to_user_anchor)、[SessionService.begin_file_revert](src/session/service/conversation.rs#SessionService.begin_file_revert)、[SessionService.start_manual_compaction](src/session/service/conversation.rs#SessionService.start_manual_compaction)、[SessionService.trash_session](src/session/service/lifecycle.rs#SessionService.trash_session)、[SessionService.restore_session](src/session/service/lifecycle.rs#SessionService.restore_session)、[SessionService.empty_trash](src/session/service/lifecycle.rs#SessionService.empty_trash)、[SessionService.is_trashed_async](src/session/service/lifecycle.rs#SessionService.is_trashed_async)、[set_trashed_tree](src/session/data/sqlite/folders.rs#set_trashed_tree)、[try_begin_pending_flush](src/runtime/pending_auto_turn.rs#try_begin_pending_flush)、[plan_idle_turn](src/runtime/idle_auto_turn.rs#plan_idle_turn)、[SessionManager](src/session/manager.rs#SessionManager)、[session_layer_does_not_absorb_the_hub](tests/architecture_layers.rs#session_layer_does_not_absorb_the_hub)
- 上层：[session-context](knowledge/domains/session-context.md)
- 相关：[session-write-path](knowledge/contracts/session-context/session-write-path.md)、[turn-reservation](knowledge/contracts/session-context/turn-reservation.md)、[turn-lifecycle](knowledge/contracts/agent/turn-lifecycle.md)
