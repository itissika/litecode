```node
node : client-ux
status : enabled
summary : Web 工作台 UX 体验守则：前端一切皆投影不持第二真源，空间分区不混排、切区不断流、三层交互让人类始终控场，视觉语言安静克制统一。
x : 486
y : 188
w : 440
h : 480
domain : client-ux
```

**背景：** 如果客户端私自维护第二套状态、把多工作区界面混排在一起，或让不同页面各自发明视觉与交互模式，工作台会迅速碎裂，人类也会失去对 Agent 的掌控感。

**目标一句话：** 前端一切皆服务端投影、不持第二真源；用安静克制的统一视觉语言和清晰空间秩序，把 Agent 工作过程摊开在阳光下，并让人类始终握有控制权。

**必须做到：**
- **空间分区各守边界、绝不混排**：多工作区切换与后台状态提示、当前单工作区核心工作台、辅助能力侧栏、全局与工作区设置浮层各守边界、一一对应；插件管理收口在统一入口，不把跨工作区内容混排进当前工作区中心。
- **启动即就绪、切区不断流**：打开工作台即进入可用工作区，不存在无意义的空壳冷态；切换页签、切换工作区、跨区弹出或最小化隐藏均不打断活跃会话，冷工作区历史只读可见、按需激活。
- **三层交互清晰、人类随时控场**：纯人类操作、需要人类阻塞确认的人机协作（授权与提问）、透明可观测的 Agent 执行过程三层界限分明；审批与提问不混入普通消息气泡，子代理独立展示不污染主对话流，人类随时可打断、回退与接管。
- **安静克制的统一视觉语言**：以低干扰灰阶建立层级主次，局部色彩只服务状态与关键强调；所有颜色、排版、间距、圆角与基础交互原语统一来自同一套设计变量与基础控件，保持全界面一致。

**绝对不做：**
- 在客户端维护第二份事实真源，或为界面方便另造一套私有对话协议。
- 把全局设置与工作区设置混在一页，或在当前工作区核心区域混排其他工作区面板。
- 把阻塞式权限确认或提问混写成普通消息气泡，或把子代理过程揉进主会话流。
- 在局部页面硬编码样式绕开统一设计变量，或重复造第二套同类基础控件。

**靠什么：**
- 依据：[ShellRail.tsx](web/src/dockview/shell/ShellRail.tsx)、[WorkspaceList.tsx](web/src/components/WorkspaceList.tsx)、[StatusBar.tsx](web/src/components/StatusBar.tsx)、[PermissionModal.tsx](web/src/components/PermissionModal.tsx)、[AskUserCard.tsx](web/src/components/AskUserCard.tsx)、[SessionStatusLine.tsx](web/src/components/SessionStatusLine.tsx)、[tokens.css](web/src/theme/tokens.css)、[Switch.tsx](web/src/components/ui/Switch.tsx)
- 上层：[product-brief](knowledge/product-brief.md)
- 下层：[layout-ssot](knowledge/contracts/client-ux/layout-ssot.md)、[ask-surface](knowledge/contracts/client-ux/ask-surface.md)、[knowledge-client-view](knowledge/contracts/client-ux/knowledge-client-view.md)、[theme-tokens](knowledge/contracts/client-ux/theme-tokens.md)
- 相关：[serve](knowledge/domains/serve.md)、[workspace](knowledge/domains/workspace.md)
