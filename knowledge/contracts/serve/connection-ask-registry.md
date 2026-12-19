```node
node : connection-ask-registry
status : enabled
summary : 权限询问由 agent 线程等待回执，连接只负责登记与转发，没人回答记中止而非拒绝。
x : 5094
y : 2448
domain : serve
```

**背景：** 多会话复用同一 WebSocket 连接时，若连接循环直接阻塞等待用户点选，单次提问就会卡死整条连接；而将断连或取消误记为“用户拒绝”，则会污染审计记录与持久许可。

**目标一句话：** 权限询问由 agent 线程在 bridge 上等待回执，连接仅负责按 `request_id` 登记与转发，无人作答一律记 `Aborted` 而非 `Deny`。

**必须做到：**
- **等待与转发解耦**：agent 线程经 bridge 持有 `reply_tx` 阻塞等待，连接层只在 `pending_asks` 表登记并转发，绝不在连接循环里等待回执。
- **以 `request_id` 唯一配对**：每次询问的 `request_id` 由 bridge 现场生成，回执只认 `request_id`，不按工具名或会话名模糊匹配。
- **活回合准入与乱序暂存**：仅当对应 turn 仍存活时才登记并写入待办权限，迟到询问当场中止并丢弃抢跑 grant；先到的无主 grant 暂存 `stray_grants`，等对应 Ask 抵达后配对。
- **明确区分点击与中止**：用户点击后按 id 回发回执，仅勾选“总是允许”时追加运行时许可；停止、取消、断连或退出时一律回 `Aborted` 并清理待办行。

**绝对不做：**
- 把无人作答（取消、停止、断连）记成 `Deny`——`Deny` 仅代表用户明确拒绝，`Aborted` 代表无人回答。
- 在 WS 连接主循环里同步等待单次询问回执，阻塞同连接上的其他会话消息。
- 悄悄丢弃早到但暂未配对的 grant，导致连续确认串到错误工具。

**靠什么：**
- 依据：[WsPermissionBridge.PermissionSink.ask](src/client_protocol/permission_bridge.rs#WsPermissionBridge.PermissionSink.ask)、[PendingAsk](src/client_protocol/connection.rs#PendingAsk)、[SessionManager.upsert_pending_permission](src/session/manager.rs#SessionManager.upsert_pending_permission)、[apply_permission_grant](src/client_protocol/connection.rs#apply_permission_grant)、[take_stray_grant_for](src/client_protocol/connection.rs#take_stray_grant_for)、[abort_all_pending_asks](src/client_protocol/connection.rs#abort_all_pending_asks)、[retain_pending_on_disconnect](src/client_protocol/connection.rs#retain_pending_on_disconnect)、[retain_and_clear_pending](src/client_protocol/connection.rs#retain_and_clear_pending)、[AskOutcome](src/permission/grants.rs#AskOutcome)、[retain_pending_on_disconnect_does_not_deny](src/client_protocol/connection.rs#retain_pending_on_disconnect_does_not_deny)、[concurrent_asks_resolve_independently](src/client_protocol/connection.rs#concurrent_asks_resolve_independently)
- 上层：[serve](knowledge/domains/serve.md)
- 相关：[client-projection](knowledge/contracts/serve/client-projection.md)、[ask-surface](knowledge/contracts/client-ux/ask-surface.md)、[tool-authorization](knowledge/contracts/tools/tool-authorization.md)
