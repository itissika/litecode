```node
node : layout-ssot
status : enabled
summary : 每个工作区的面板布局只由自己的 Dockview 实例说了算，多工作区经 workbench 门面按可见性分级保活。
domain : client-ux
x : 5094
y : 1386
```

**背景：** 多工作区并行时，如果业务 store 另存 tab 清单或直接操纵 Dockview，后台恢复会误伤前台布局，切区隐藏也会导致滚动条重置、PTY 丢失或 Popout 窗口被误卸载。

**目标一句话：** 任意工作区的面板布局只以该工作区自己的 Dockview 实例为唯一真源，全应用必须经按 `workspaceId` 作用域化的 `workbench` 门面操作并分级保活。

**必须做到：**
- **统一经 workbench 门面操作**：面板增删、移动、弹出与跨区窗口注册全部经 `workbench` 门面按 `workspaceId` 路由，后台恢复不得误操作前台实例。
- **外壳与浮层留在舞台之外**：左侧 `ShellRail` 与工作区无关的设置浮层永远留在 Dockview 外，不进入任何工作区的 `toJSON` 快照或 Tier 簿记；旧 `sessions` 面板经迁移清理，舞台按稳定 `liveIds` 顺序挂载防滚动条重置，侧栏浮层锚定在 `data-overlay-boundary` 内。
- **可见性分级保活（Tier 0/1/2）**：前台工作区全活（Tier 0）；切走后以 `visibility: hidden` + `pointer-events: none` + `inert` 隐藏保活（Tier 1），切回时在 rAF 中调用 `api.layout(w, h)` 自愈；超配额冷区卸载（Tier 2）前必须先 `flushSave()` 刷盘。
- **活动资源防卸载保护**：存在已打开 Popout 窗口或活动终端（`ptyCounts[wsId] > 0`）的工作区永远禁止降级到 Tier 2 卸载。
- **三层状态桶与单 WS 复用**：跨区状态按 `workspaceId` 分桶（`restoreGate`/`placement`/`pendingOpens`），状态树严格遵循“全局 → 工作区 → `byWorkspace[wsId]`”，`/ws` 保持 Daemon 级多路复用单连接且前端不设“零工作区”占位态。

**绝对不做：**
- 在业务 store 中另存“已打开 tab 清单”，或用互斥 flag 双向联动多个 store。
- 绕过 `workbench` 门面直接改写 Dockview 面板集合，或用 `display: none` 隐藏 Tier 1 工作区。
- 将含 Popout 窗口或活动 PTY 的工作区卸载至 Tier 2，或维护顶层活跃工作区镜像与扇出同步。

**靠什么：**
- 依据：[openPanel](web/src/dockview/workbench/commands.ts#openPanel)、[movePanelToMain](web/src/dockview/workbench/commands.ts#movePanelToMain)、[startWorkbench](web/src/dockview/workbench/lifecycle.ts#startWorkbench)、[dropRetiredPanels](web/src/dockview/config/layoutMigration.ts#dropRetiredPanels)、[ShellRail](web/src/dockview/shell/ShellRail.tsx#ShellRail)、[WorkspaceStage](web/src/dockview/shell/WorkspaceStage.tsx#WorkspaceStage)、[tierOf](web/src/stores/workbenchTierStore.ts#tierOf)、[placement.test.ts](web/src/dockview/workbench/placement.test.ts)、[guard.test.ts](web/src/dockview/workbench/guard.test.ts)、[architecture.test.ts](web/src/stores/architecture.test.ts)
- 上层：[client-ux](knowledge/domains/client-ux.md)、[model-config](knowledge/domains/model-config.md)
