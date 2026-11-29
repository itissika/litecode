```node
node : ux-interaction
status : enabled
summary : 同一内核按三层交互呈现：纯人类操作、靠卡片阻塞等待的人机协作，以及默认透明可观测的 Agent 执行过程。
domain : client-ux
x : 520
y : 890
w : 416
h : 449
```

**一句话**：人类用工作区基座、Agent 调 Tool，底层共享同一内核；面向人类分成三层交互——纯人类操作、人机协作、纯 Agent 可观测，人类始终握有控制权。

**必须做到**：
- **三层分工清楚**：纯人类操作覆盖文件树、搜索、Git、会话、设置与知识库浏览；人机协作覆盖对话输入与需要拍板的交互卡；纯 Agent 可观测覆盖流式输出、工具行状态与会话状态胶囊。
- **交互卡阻塞收口**：需要人类授权（单次 / 始终 / 拒绝）或回答 `ask_user` 时，统一经 `PermissionModal.tsx`（内含 `PermissionCard` 与 `AskUserCard`）作为面板内浮层弹出，循环阻塞等待人类回执，既不塞进消息流也不抢占全屏模态。
- **执行过程默认透明**：流式输出与工具行状态直接作为渲染依据；`SessionStatusLine` 常驻 5 类任务胶囊（`terminal` | `subagent` | `plan` | `todo` | `memory`）；子代理按各自会话独立投影，绝不混进主会话流。
- **人类始终能控场**：任何时候都可打断、可回退、可授权，交互不是只能旁观。

**绝对不允许**：
- 在客户端另造第二套对话语义（由死亡清单测试封禁旧方言）；流式平滑只是显示缓冲，不能改变事实状态。
- 把权限卡或 `ask_user` 混写成普通消息气泡，或把子代理事件直接揉进主会话流。

契约展开：[ask-surface](knowledge/contracts/agent/ask-surface.md)。
上层：[ux-design](knowledge/design/ux-design.md)。
相关：[ux](knowledge/framework/ux.md)、[client-projection](knowledge/contracts/client/client-projection.md)、[tool-pipeline](knowledge/contracts/tools/tool-pipeline.md)。
依据：[PermissionModal.tsx](web/src/components/PermissionModal.tsx)、[AskUserCard.tsx](web/src/components/AskUserCard.tsx)、[SessionStatusLine.tsx](web/src/components/SessionStatusLine.tsx)、[connectionStore.ts](web/src/stores/connectionStore.ts)。
