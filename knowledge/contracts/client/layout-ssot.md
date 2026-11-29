```node
node : layout-ssot
status : enabled
summary : 每工作区面板在不在、在哪，只由该工作区 Dockview 实例说了算；多工作区经 workbench 门面按可见性分级保活，业务 store 只管内容。
x : 5094
y : 1386
domain : client-ux
```

**目标：** 任意工作区内一个面板开没开、停在哪，只有一个地方能回答——该工作区的 Dockview 实例，且全应用只能通过按 `workspaceId` 作用域化的 `workbench` 门面访问。

**必须做到：**

- 布局只有一份真相：每工作区独立的 Dockview 实例，经 `workbench` 门面暴露打开、移动、弹出与跨工作区窗口注册。[openPanel](web/src/dockview/workbench/commands.ts#openPanel)、[movePanelToMain](web/src/dockview/workbench/commands.ts#movePanelToMain)、[startWorkbench](web/src/dockview/workbench/lifecycle.ts#startWorkbench)
- 跨工作区共享外壳不污染单区布局：左侧固定不可拖动的 `ShellRail`（`Workspace List` + 展开后的全区冷/热 `SessionList`）永久位于多 Dockview 舞台之外，不进入任意工作区的 `toJSON` 快照；Dockview 内禁止再注册 `sessions` 面板，持久化布局经 [dropRetiredPanels](web/src/dockview/config/layoutMigration.ts#dropRetiredPanels) 消毒。
- 基于可见性的分级保活（Tier 0/1/2）：前台工作区全活（Tier 0）；切走后的活跃工作区隐藏 DOM 保活——用 `visibility: hidden` + `pointer-events: none` + `inert`，**绝不用 `display: none`**，切回 Tier 0 时在 rAF 中按容器真实尺寸重排 `api.layout(w, h)` 并自愈边缘栏；原生视图按 `useWorkspaceVisible()` 收起（Tier 1）；超配额冷工作区卸载前必须 `flushSave()` 刷盘（Tier 2），但**凡含打开 Popout 窗口的工作区永禁进入 Tier 2 卸载**，确保跨区 Popout 永不强制关闭。
- 跨区状态一律按 `workspaceId` 分桶：恢复门 `restoreGate`、最近分组 `placement`、冷区待开面板 `pendingOpens` 都是 `Map<workspaceId, …>`，不存在单个全局布尔或全局队列。
- 永久默认工作区是舞台下限：Daemon 总有至少一个可渲染工作区，前端不再有「零工作区」幽灵舞台或 `"default"` 占位 id。
- 设置是工作区无关的浮层：挂在所有 Dockview 舞台之外，不进入任何工作区 `toJSON` 或 Tier 簿记；工作区页可以挂载冷区，但不得改 Dockview 层级、不得把未挂载的行设成 active。
- 严格三层父子嵌套 Store 与多路复用单 WS：全局（Daemon / Shell）→ 工作区（`workspaceId`）→ 工作区模块桶（`byWorkspace[wsId]`），禁止任何顶层活跃镜像或 `syncActiveWorkspace` 扇出；`/ws` 为 Daemon 级多路复用单连接，切工作区永不断连重连。
- 面板的增删移动都走同一个门面，不直接改 Dockview 实例，后台恢复绝不得回落操作前台实例。

**绝对不允许：**

- 再维护一份「哪些 tab 开着」的清单——两份清单必然不同步。
- 用互斥 flag 双向联动两个 store，互相开关。
- 绕过门面直接操作 Dockview 的 panel 集合，或在切工作区时强制销毁 Popout 窗口。

坏了的样子是一串小毛病：幽灵 tab、丢订阅、popout 回主窗看不见。守卫在 [placement.test.ts](web/src/dockview/workbench/placement.test.ts)、[guard.test.ts](web/src/dockview/workbench/guard.test.ts) 与 [architecture.test.ts](web/src/stores/architecture.test.ts)。

上层：[ux](knowledge/framework/ux.md)、[config](knowledge/framework/config.md)。
