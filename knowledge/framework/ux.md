```node
node : ux
status : enabled
summary : 客户端是纯投影工作台：左侧独立 ShellRail 管多工作区，中间 Dockview 聚焦当前工作区，右侧边栏、底部终端与独立设置浮层各守边界。
domain : client-ux
x : 738
y : 360
w : 398
h : 391
```

**一句话**：前端一切皆投影、不持第二真相——左侧独立 `ShellRail` 管多工作区，中间 Dockview 聚焦当前工作区，底部终端与独立 `StatusBar`、右侧边栏与两块独立设置浮层各守边界。

**必须做到**：
- **工作台分区明确**：
  - **左侧 `ShellRail`（`WorkspaceList`）**：位于 Dockview 之外、固定不可拖动，顶层平铺各工作区（默认展开可折叠的未分组树，宽度与折叠态持久化在 `localStorage`）；顶部添加工作区，条目上挂 New Session / Bot 与计费，行内投影后台 `running` / `ask` / `unread` 状态。
  - **中心工作面**：当前工作区的编辑器 + 每会话独立 tab，单工作区聚合、不混排其他工作区面板；面板可停靠、拖拽、弹出（Popout）、最大化，布局自愈且记忆位置。
  - **右侧边栏**：统一收纳 `Explorer`、`Search`、`Source Control`、`Knowledge`（与文件/搜索/Git 同级的一等公民）以及按配置条件显示的 `Apps`。
  - **底部终端与 `StatusBar`**：终端与编辑器同级；`StatusBar` 位于 `Terminal` 之外，显示远程模式状态与 Daemon 整棵进程树的聚合内存 RSS，不提供服务器日志抽屉。
- **启动即就绪与会话保活**：Daemon 常驻一个不可卸载的默认工作区并排在首位，打开即可对话、没有“零工作区”空态；Daemon 级多路复用单 WS 切区不断连，冷工作区历史会话经只读 `SessionDataReader` 启动即见、点击按需挂载；切 tab、切工作区、缩入托盘都不打断活跃会话，跨工作区 Popout 子窗持续鲜活。
- **设置浮层与写域一一对应**：两块独立浮层都不进 Dockview——Global 管安装级定义（Providers / Models / Agents / Custom Tools / MCP / Global Engines 资产与总开关 / Advanced）；Workspaces 每工作区一页（Workspace Engines 开关与索引进度 + LSP / Files & Excludes / MCP / Custom Tools），点冷工作区即挂载。
- **视觉与基础控件单一来源**：主题由 token 统一承载、不散落硬编码；布尔开关统一使用 `Switch` 原语（`web/src/components/ui/Switch.tsx`）。

**绝对不允许**：
- 在客户端维护第二份真源状态，或把 Global 与 Workspace 设置混在同一个双作用域切换页里。
- 把 `ShellRail` 或设置浮层塞进 Dockview，或在工作区中心混排其他工作区的面板。

契约展开：[client-projection](knowledge/contracts/client/client-projection.md)、[layout-ssot](knowledge/contracts/client/layout-ssot.md)、[knowledge-client-view](knowledge/contracts/client/knowledge-client-view.md)、[serve-bind-auth](knowledge/contracts/client/serve-bind-auth.md)、[theme-tokens](knowledge/contracts/client/theme-tokens.md)。
上层：[ux-design](knowledge/design/ux-design.md)。
依据：[ShellRail.tsx](web/src/dockview/shell/ShellRail.tsx)、[WorkspaceList.tsx](web/src/components/WorkspaceList.tsx)、[StatusBar.tsx](web/src/components/StatusBar.tsx)、[Switch.tsx](web/src/components/ui/Switch.tsx)。
