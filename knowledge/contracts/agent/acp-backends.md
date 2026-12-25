```node
node : acp-backends
status : enabled
summary : 外部官方 ACP CLI 后端契约：零依赖 ACP v1 接入四家官方协议、反向注入 litecode-tools、支持同 CLI 切模型与跨引擎懒交接。
domain : agent
```

**背景：** 大厂订阅制 CLI 提供极具性价比的算力与模型配额，但彼此割裂、缺乏统一的本地多工作区工作台、活知识库与 Code-Mode 省额工具底座。

**目标一句话：** LiteCode 以零新增依赖的标准 ACP v1 客户端收编 AGY / Claude Code / Codex / Grok 四家官方通道，反向注入 `litecode-tools`，并通过懒交接实现单会话内跨引擎自由切换。

**必须做到：**
- **仅走官方协议通道与官方发行包**：仅内置四家官方 ACP Registry 通道（`agy acp`、`grok agent stdio`、`@agentclientprotocol/codex-acp`、`@agentclientprotocol/claude-agent-acp`），诚实上报 `clientInfo: "litecode"`，绝不伪装客户端、绝不读取或代理任何 OAuth 令牌。
- **仅限真人交互式回合**：外部 ACP CLI 严格禁止由自动唤醒（`TurnInput::Wake`）、Bot 或子代理会话自动触发，防止触发大厂针对无人值守自动化循环的封号红线；Claude Code 额外提供官方 `--hide-claude-auth`（仅 Console API / Enterprise 计费）开关供严格零风险场景选用。
- **反向注入 `litecode-tools`**：默认在 ACP `session/new` / `session/resume` / `session/load` 中以绝对路径注入 `litecode-tools --mode run-code --workspace <cwd>`，可在设置页「CLI」独立总开关控制。
- **零侵入原生循环与零 Key 可运行**：原生循环 [core.rs](src/agent/core.rs) 保持不动；会话无 Native API Key 时，ACP 会话仍可直接启动回合。
- **双层切换与兜底交接**：同 CLI 内通过 ACP `session/set_config_option` 热切模型/思考档位/模式，严格按 `sessionId` 路由通知防跨会话串流；跨引擎切换仅更新目标预设，在发下一条消息时触发懒交接（仅复用内存中存活的旧会话请求总结，否则直接降级为本地 SQLite 机械摘要），落盘可见 `acp_handoff` 事件行并附本地 transcript 路径供反查。
- **前端投影一致**：Settings 全局独立「CLI」页管理探测与配置；工作区 `+` 号直接点击新建原生会话、hover 展开可用外部 CLI；ACP 会话列表项标题右侧显示官方品牌 SVG 小图标。

**绝对不做：**
- 在 `src/session/` 中引入工具层依赖，或靠提升 `USER_VERSION` 破坏既有 `.litecode/sessions.db`。
- 在 ACP 客户端中伪造 `clientInfo`/HTTP 头、抓取/中转 OAuth token、自动触发无人值守循环，或引入非官方认证桥。

**靠什么：**
- 依据：[AcpPresetId](src/acp/presets.rs#AcpPresetId)、[AcpStdioClient](src/acp/client.rs#AcpStdioClient)、[AcpProcessPool](src/acp/pool.rs#AcpProcessPool)、[build_fallback_summary](src/acp/handoff.rs#build_fallback_summary)、[acp_api](src/serve/acp_api.rs)、[CliSection](web/src/dockview/panels/settings/CliSection.tsx#CliSection)、[AcpCliLogo](web/src/components/AcpCliLogos.tsx#AcpCliLogo)、[acp_stdio_client_end_to_end_with_mcp_injection_options_and_permissions](tests/acp_integration.rs#acp_stdio_client_end_to_end_with_mcp_injection_options_and_permissions)
- 上层：[agent](knowledge/domains/agent.md)
- 相关：[client-ux](knowledge/domains/client-ux.md)、[litecode-tools-runtime](knowledge/contracts/tools/litecode-tools-runtime.md)
