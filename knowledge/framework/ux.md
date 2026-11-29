```node
node : ux
status : enabled
summary : ux：面板体系与交互面（编辑器 / Agent 面板 / 边栏 / 设置）。
domain : client-ux
x : 738
y : 360
w : 398
h : 391
```

- 中心＝当前工作区工作面（编辑器 + 每 session 独立 tab，单工作区聚合、不混排他区面板）；边缘＝导航：左侧固定不可拖动的 `Workspace List`（文件夹代表工作区，顶部添加工作区，文件夹上挂 New Session/Bot 与计费，样式与点击 icon 收起交互与现有 Edge 一致，行内投影后台 running/ask/unread），其余 sidetab（Explorer / Search / Git / Knowledge 等）统一放右侧，下＝Terminal（含 StatusBar：只投影 Daemon 整棵进程树的聚合内存 RSS，不提供服务器日志抽屉）。
- 启动即就绪：Daemon 常驻一个永久默认工作区（不可卸载、常驻列表首位），没有「零工作区」空态舞台，应用打开直接落到默认工作区可对话。
- 设置分两块浮层、不进任何 Dockview：Global 块管安装级定义（Providers / Models / Agents / Custom Tools / MCP / Engines / Advanced），Workspaces 块每个工作区一页（Engines 开关 + 索引进度 + LSP、Files / Excludes、MCP、Custom Tools），点冷工作区即挂载；页面与写域一一对应，不做同页双作用域切换。
- 一切皆投影：客户端不持第二真相——呈现从真源派生，编辑写回真源。
- 会话独立于 tab 与前后台工作区：Daemon 级多路复用单 WS 永不因切区重连；冷工作区历史会话经只读 `SessionDataReader` 启动即见、点击时按需挂载；切 tab、切工作区、关主窗缩入托盘均不打断活跃会话，跨工作区 Popout 子窗持续鲜活。
- 人类与 agent 共享基座，入口分立。
- 布局可停靠、可重组；面板可拖拽 / 弹出 / 最大化，布局自愈不丢面板；位置由人决定并可记忆。
- 终端与编辑器同级：底部终端同属基座。
- 视觉单一来源：主题由 token 承载，不散落硬编码。
- 知识一等公民：Knowledge 与 Explorer / Search / Git 并列。

契约展开：[client-projection](knowledge/contracts/client/client-projection.md)、[layout-ssot](knowledge/contracts/client/layout-ssot.md)、[knowledge-client-view](knowledge/contracts/client/knowledge-client-view.md)、[serve-bind-auth](knowledge/contracts/client/serve-bind-auth.md)。
框架展开：[theme-tokens](knowledge/contracts/client/theme-tokens.md)。
上层：[ux-design](knowledge/design/ux-design.md)。
