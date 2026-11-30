```node
node : ask-surface
status : enabled
summary : 人机协作卡统一走 PermissionCard：按 kind 分流三种形态，出站回执共用 agent/permission。
domain : client-ux
x : 4500
y : 666
w : 470
h : 506
```

**背景：** 权限授权、审批确认与多题询问都属于会话级阻塞交互；若为不同场景另起独立弹层或旁路协议，会拆散投影纪律并导致多会话全局闸误伤或回执对不上 `request_id`。

**目标一句话：** 所有会话级人机阻塞询问统一收敛到 `PermissionCard` 单一表面，按 `kind` 分流形态，回执一律经 `agent/permission` 携带 `request_id` 出站。

**必须做到：**
- **单一入口按 kind 分流**：统一由 `PermissionCard` 承接会话内阻塞卡，按 `kind` 分为 `permission`（允许一次/总是允许/拒绝）、`approval`（批准/拒绝与可选自由文本）与 `ask_user`（多题提交/取消），实时事件缺省 `kind` 时默认按 `permission` 消费。
- **快照与实时同形**：重连快照 `pending_permissions` 与实时 `agent/permission_request` 共享同一结构，经 `PendingPermission` 映射后按会话独立挂载。
- **统一回执通道**：三种形态的交互结果一律通过 `agent/permission` RPC 按 `request_id` 回传服务端，未收到服务端回执前保留卡片状态；取消回合仅发 `agent/cancel`，不伪造拒绝。

**绝对不做：**
- 为 `approval` 或 `ask_user` 另造第二套全局弹窗，或把阻塞交互卡塞进普通消息气泡流。
- 绕过 `agent/permission` 新增平行回执 RPC，或按工具名/会话名而非 `request_id` 配对回执。

**靠什么：**
- 依据：[PermissionRequest](web/src/api/types.ts#PermissionRequest)、[PermissionCard](web/src/components/PermissionModal.tsx#PermissionCard)、[PendingPermission](web/src/stores/turnStore.ts#PendingPermission)、[AskUserCard](web/src/components/AskUserCard.tsx#AskUserCard)
- 上层：[client-ux](knowledge/domains/client-ux.md)
- 相关：[client-projection](knowledge/contracts/client-ux/client-projection.md)、[connection-ask-registry](knowledge/contracts/client-ux/connection-ask-registry.md)、[tool-pipeline](knowledge/contracts/tools/tool-pipeline.md)
