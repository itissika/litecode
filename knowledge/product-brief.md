```node
node : product-brief
status : enabled
summary : 面向个人全能创作者的本地优先、Agent 原生重型工作台：Coding+Agent 基座拉满，用 Agent 代劳构建个人 Plugin，拒绝生活助手与一锅炖。
domain : root
x : 18
y : 36
w : 272
h : 352
```

**背景：** 个人全能创作者需要一个既能亲自下场做关键工作、又能让 Agent 全力协作的统一空间。轻量对话壳撑不起重度创造，而封闭 IDE 又容不下跨领域工具与自由模型组合。

**目标一句话：** 打造本地优先的 Agent 原生个人创造工作台——把 Coding + Agent 基座做到极致，由 Agent 按需构建个人 `Plugin` 承接垂直工作流。

**必须做到：**
- **基座硬、Agent 优先**：凡属 `Coding + Agent` 域的能力（代码理解、检索、LSP、终端、工具面、上下文、会话）不遗余力做重做强；主人公首先是 Agent 能爽用，人类顺便上车；tool 与 ctx 必须持续基于 eval 进化，以 token 效率与成功率为硬标尺。
- **Agent 代劳构建个人 Plugin**：创作者不必手写配置或四处淘工具，一句话即可让 Agent 现场组装并跑通专属 `Plugin`（按需组合工具、应用、规则与技能），即建即用、资产归己。
- **本地优先与资产主权**：无云端绑架、无账号体系，数据、密钥、session、个人 `Plugin` 与各家模型订阅全部留在本地；一个工作台统一承接多个本地项目，并支持远程工作区接入。
- **前台共创 + 后台推进**：支持人在桌面端高密度掌控与动手，也支持把已定调的任务交给异步 Bot 推进落实（乃至移动端远程跟进）。
- **警惕黑盒而不教条**：允许把机械过程折叠提效，但保持警惕不交出关键控制权；随模型安全能力提升，不为形式化的安全边界束手束脚。

**绝对不做：**
- 绝不做生活个人助手（日程、杂务、泛聊天伴侣），只服务于**创造**。
- 绝不把具体垂直业务需求塞进内核做成一锅炖；垂直能力保持绝对审慎与抗拒，只通过开放的本地 `Plugin` 承接。
- 绝不做多用户协作平台、云端 SaaS 或封闭应用商店；不做跨工作区混排面板。

**靠什么：**
- 上层：[why](knowledge/why.md)
- 下层：[agent](knowledge/domains/agent.md)、[session-context](knowledge/domains/session-context.md)、[tools](knowledge/domains/tools.md)、[workspace](knowledge/domains/workspace.md)、[serve](knowledge/domains/serve.md)、[client-ux](knowledge/domains/client-ux.md)、[config](knowledge/domains/config.md)、[llm](knowledge/domains/llm.md)、[knowledge](knowledge/domains/knowledge.md)、[release](knowledge/domains/release.md)
