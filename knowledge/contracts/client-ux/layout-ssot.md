```node
node : layout-ssot
status : enabled
summary : 每个工作区的面板布局只由自己的 Dockview 实例说了算，多工作区经 workbench 门面按可见性分级保活。
x : 5094
y : 1386
domain : client-ux
```

**一句话：** 任意工作区里一个面板开没开、停在哪，只有一个地方能回答——该工作区自己的 Dockview 实例，且全应用只能通过按 `workspaceId` 作用域化的 `workbench` 门面操作它。

**必须做到：**

- 面板增删、移动、弹出和跨区窗口注册统一走 `workbench` 门面，后台恢复不得误操作前台实例。[openPanel](web/src/dockview/workbench/commands.ts#openPanel)、[movePanelToMain](web/src/dockview/workbench/commands.ts#movePanelToMain)、[startWorkbench](web/src/dockview/workbench/lifecycle.ts#startWorkbench)
- 左侧固定不可拖动的 `ShellRail`（工作区列表与展开的会话列表）永远留在 Dockview 舞台之外，不进入任意工作区的 `toJSON` 快照；Dockview 内不再注册旧 `sessions` 面板，旧布局经 [dropRetiredPanels](web/src/dockview/config/layoutMigration.ts#dropRetiredPanels) 清理。
- 舞台内工作区按稳定的 `liveIds` DOM 顺序挂载，避免 `insertBefore` 重排触发滚动条重置；侧栏浮层统一挂在 `ShellRail` 的 `data-overlay-boundary` 边界内。[ShellRail](web/src/dockview/shell/ShellRail.tsx#ShellRail)、[WorkspaceStage](web/src/dockview/shell/WorkspaceStage.tsx#WorkspaceStage)
- 多工作区按可见性分级保活（Tier 0/1/2）：前台工作区全活（Tier 0）；切走后隐藏保活（Tier 1），使用 `visibility: hidden` + `pointer-events: none` + `inert`，切回时在 rAF 中按真实尺寸调用 `api.layout(w, h)` 自愈，原生视图按 `useWorkspaceVisible()` 收起；超配额冷区卸载前先 `flushSave()` 刷盘（Tier 2）。
- 存在打开 Popout 窗口或活动终端（`ptyCounts[wsId] > 0`）的工作区，永远禁止进入 Tier 2 卸载。[tierOf](web/src/stores/workbenchTierStore.ts#tierOf)
- 跨区状态一律按 `workspaceId` 分桶（如 `restoreGate`、`placement`、`pendingOpens`），不留全局单布尔或全局队列；Daemon 始终保证至少一个可渲染默认工作区，前端不设「零工作区」占位态。
- 设置面板是工作区无关的浮层，挂在所有 Dockview 舞台之外，不进入任何工作区的 `toJSON` 或 Tier 簿记；它可以挂载冷区，但不能改 Dockview 层级，也不能把未挂载行设成 active。
- 状态树严格三层嵌套（全局 → 工作区 → 工作区模块桶 `byWorkspace[wsId]`），`/ws` 保持 Daemon 级多路复用单连接，切工作区不断连重连。

**绝对不允许：**

- 在业务 store 里另存一份「哪些 tab 开着」的清单，或用互斥 flag 双向联动两个 store。
- 绕过 `workbench` 门面直接改 Dockview 的 panel 集合，或使用 `display: none` 隐藏 Tier 1 工作区。
- 把含 Popout 窗口或活动 PTY（`ptyCounts[wsId] > 0`）的工作区降级到 Tier 2 卸载。
- 维护顶层活跃工作区镜像或 `syncActiveWorkspace` 扇出同步。

依据：[placement.test.ts](web/src/dockview/workbench/placement.test.ts)、[guard.test.ts](web/src/dockview/workbench/guard.test.ts)、[architecture.test.ts](web/src/stores/architecture.test.ts)。
上层：[client-ux](knowledge/domains/client-ux.md)、[model-config](knowledge/domains/model-config.md)。
