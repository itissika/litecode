```node
node : client-ux
status : enabled
summary : 前端是安静克制的纯投影工作台：ShellRail 管多区、中心单区 Dockview 不混排、三层交互清晰、视觉由 tokens.css 单源派生。
domain : client-ux
x : 486
y : 188
w : 440
h : 480
```

**背景：** 客户端如果私自维护第二套状态、把多工作区面板混排，或让每个组件各自发明颜色与交互卡，工作台会迅速碎裂且失去可控感。

**目标一句话：** 前端一切皆投影、不持第二真相——安静克制的视觉一套语言，把 Agent 工作过程摊开在阳光下，并让人类始终握有控制权。

**必须做到：**
- **空间分区各守边界**：左侧独立 `ShellRail`（`WorkspaceList`）位于 Dockview 外管多工作区与后台 `running/ask/unread` 投影；中心 Dockview 聚焦当前单工作区（编辑器 + 每会话独立 tab，支持 Popout 跨区保活）；右侧边栏收纳 `Explorer` / `Search` / `Source Control` / `Knowledge` / 按需 `Apps`；底部为终端与独立 `StatusBar`（显示远程状态与 Daemon 进程树 RSS）；Global 与 Workspace 两块设置浮层独立于 Dockview，与后端写域一一对应。
- **启动即就绪、切区不断流**：Daemon 常驻默认工作区排首位，无“零工作区”空态；多路复用单 WS 切区不断连，冷工作区历史只读可见、点击按需挂载；切 tab / 切区 / 缩入托盘不打断活跃会话。
- **三层交互清晰、人类随时控场**：纯人类操作（文件/搜索/Git/会话/设置/知识库）、人机协作（授权与 `ask_user` 统一经 `PermissionModal` 面板内浮层阻塞回执，不塞进消息流）、Agent 透明可观测（流式与工具行可点开细看，`SessionStatusLine` 常驻状态胶囊，子代理独立投影不混入主会话）；随时可打断、回退、授权。
- **一套视觉语言**：灰阶打底、靠明暗留白与层级表达主次，局部用色服务状态与强调；颜色/字号/间距/圆角/阴影统一从 `tokens.css` 派生，布尔开关统一使用 `Switch` 原语。

**绝对不做：**
- 在客户端维护第二份真源状态，或另造旧对话方言（由死亡清单测试封禁）。
- 把 `ShellRail` 或设置浮层塞进 Dockview，把 Global 与 Workspace 设置混在一页，或在工作区中心混排其他工作区面板。
- 把权限卡 / `ask_user` 混写成普通消息气泡，或把子代理事件揉进主会话流。
- 在单个组件里硬编码颜色/阴影/层级绕开 `tokens.css`，或造第二套同类控件形态。

**靠什么：**
- 依据：[ShellRail.tsx](web/src/dockview/shell/ShellRail.tsx)、[WorkspaceList.tsx](web/src/components/WorkspaceList.tsx)、[StatusBar.tsx](web/src/components/StatusBar.tsx)、[PermissionModal.tsx](web/src/components/PermissionModal.tsx)、[AskUserCard.tsx](web/src/components/AskUserCard.tsx)、[SessionStatusLine.tsx](web/src/components/SessionStatusLine.tsx)、[tokens.css](web/src/theme/tokens.css)、[Switch.tsx](web/src/components/ui/Switch.tsx)
- 上层：[product-brief](knowledge/product-brief.md)
- 下层：[client-projection](knowledge/contracts/client-ux/client-projection.md)、[layout-ssot](knowledge/contracts/client-ux/layout-ssot.md)、[ask-surface](knowledge/contracts/client-ux/ask-surface.md)、[connection-ask-registry](knowledge/contracts/client-ux/connection-ask-registry.md)、[knowledge-client-view](knowledge/contracts/client-ux/knowledge-client-view.md)、[serve-bind-auth](knowledge/contracts/client-ux/serve-bind-auth.md)、[theme-tokens](knowledge/contracts/client-ux/theme-tokens.md)
- 相关：[workspace](knowledge/domains/workspace.md)
