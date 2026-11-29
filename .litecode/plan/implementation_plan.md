# LiteCode 多工作区整包架构重构实施计划

## Goal Description

在前置第 1 步已修复冷区 `pendingOpens` 自清与 `host.ts` 隐式槽位劫持（`dev_win` 实机已恢复面板弹出）的基础上，本计划对前后端实施**整包终局架构收口**，一次性消除所有新旧架构混跑与心智污染：

1. **钉死唯一、无歧义的三层父子嵌套架构**：**全局（Daemon / Shell） → 工作区（`workspaceId`） → 工作区各模块（独立 Dockview + 独立 WS Lane + 严格按 `workspaceId` 分桶的 Store）**。彻底消灭 6 个核心 Store 的“顶层活跃工作区镜像”、`syncActiveWorkspaceStores` 动态 `import()` 扇出、`attachSiblingStores` 无类型注册表与 `workspaceBadges` 重复 session 列表；将 4 个未分桶工作区 Store（`editorStore`、`explorerStore`、`appsStore`、`workspaceChangeStore`）全量按 `workspaceId` 分桶。
2. **WebSocket 升级为 Daemon 级多路复用单连接**：移除 `?workspace_id=` 生命周期绑定与前端 `reconnectForWorkspace()`；切换工作区**永不断连重连**，彻底消除切区闪烁、保活 `AgentPanel` 误杀自关及 `botStore` 跨区 RPC 污染。
3. **冷工作区 Session 只读可见**：复用现有只读 `SessionDataReader` 读取冷区 `<root>/.litecode/sessions.db`（不挂载、不抢 `WorkspaceWriteLease`、不启 LSP/Watcher/PTY），侧栏启动即可见全部冷/热工作区历史会话；仅在点击进入冷区会话时按需热挂载。
4. **Dockview 布局健壮性、幽灵面板清零、老单工作区噪音全量清除与静态守卫锁死**：修 `isUsableCenter` / `edges.ts` / Tier-1 切回 `api.layout()` / `lifecycle.ts` 退出前 flush 保存；彻底删除 Dockview `sessions` 残留；全库清零老单工作区注释与兼容分支；落地不可绕过的静态架构守卫单测并同步 `knowledge/` 契约。

### 目标架构拓扑

```mermaid
flowchart TD
    subgraph Global["Layer 1: 全局层 (Daemon / App Shell)"]
        D["DaemonState (Rust): Registry + GlobalSettings + Shared Engines + Stats"]
        WS_CONN["Daemon 多路复用单 WS (永不因切区重连)"]
        G_STORES["全局 Store: workspaceStore / connectionStore / settingsStore.global / workbenchTierStore / telemetryStore / toastStore"]
        RAIL["ShellRail (非 Dockview 持久外壳: WorkspaceList + 遍历各区 SessionList)"]
    end

    subgraph W1["Layer 2: 工作区 A (workspaceId = wsA)"]
        L1["Backend: WorkspaceLane(wsA) + ServeState(wsA)"]
        DV1["Frontend: Dockview(wsA) + DockWorkspaceIdContext(wsA)"]
        B1["Layer 3: 工作区模块桶 byWorkspace[wsA] (session / editor / tree / git / engine / bot / knowledge / explorer / apps / change / terminal / wsSettings)"]
    end

    subgraph W2["Layer 2: 工作区 B (workspaceId = wsB, 热保活或冷只读)"]
        L2["Backend: WorkspaceLane(wsB) 或 冷只读 SessionDataReader"]
        DV2["Frontend: Dockview(wsB) Tier-1 保活 或 Tier-2 卸载"]
        B2["Layer 3: 工作区模块桶 byWorkspace[wsB] (完全隔离, 零顶层镜像)"]
    end

    D --> WS_CONN
    WS_CONN -->|"按 envelope.workspace_id 路由"| L1
    WS_CONN -->|"按 envelope.workspace_id 路由"| L2
    G_STORES --> RAIL
    RAIL -->|"按 wsId 直读桶"| B1
    RAIL -->|"按 wsId 直读桶"| B2
    DV1 -->|"useDockWorkspaceId()"| B1
    DV2 -->|"useDockWorkspaceId()"| B2
```

---

## User Review Required

> [!IMPORTANT]
> **破坏性协议与契约变更（需确认后开工）**：
> 1. **WS 协议升级**：`/ws` 升级为 Daemon 级多路复用单连接，所有工作区级入站 RPC 均携带 `workspace_id`（服务端保持 `?workspace_id=` 仅作为可选初始路由以兼容 CLI/旧测试脚本，但**卸载任何工作区不再断开 WS**）。相关集成测试（[multi_workspace_daemon.rs](file:///e:/个人项目/litecode/tests/multi_workspace_daemon.rs)）将同步翻转断言。
> 2. **前端 Store 彻底去镜像（无兼容层）**：按你的硬要求，本计划**不保留任何过渡期顶层活跃镜像**（`sessionStore.sessions`、`treeStore.children`、`gitStore.status`、`engineStore.lspServers`、`botStore.bots`、`knowledgeStore` 单槽等全部删除），所有组件强制通过 `useDockWorkspaceId()` 或显式 `workspaceId` 读桶。
> 3. **布局版本号升级**：删除 Dockview 内幽灵 `sessions` 面板注册并增加布局迁移消毒器 `dropRetiredPanels`，将 `LAYOUT_SCHEMA_VERSION` 从 `4` 升至 `5`，防止旧快照 `fromJSON` 崩溃。
> 4. **契约文档变更（遵守 `AGENTS.md`）**：Wave 5 将同步更新 [layout-ssot.md](file:///e:/个人项目/litecode/knowledge/contracts/client/layout-ssot.md) 与 [ux.md](file:///e:/个人项目/litecode/knowledge/framework/ux.md)，把多路复用 WS、严格三层分桶、Session List 永久外置及静态守卫规则写死进契约。

> [!TIP]
> **冷工作区只读 Session 细节**：冷工作区读 `<root>/.litecode/sessions.db` 时不会触发 `WorkspaceWriteLease` 写锁也不会构建 `ResolvedConfig`；Bot 标识芯片通过只读 `<root>/.litecode/bots.json` 补齐（文件不存在则 `bot: null`），并同时提供批量接口 `GET /api/workspaces/sessions` 避免启动时 N 次并发建连。

---

## Handover Audit & Adjustments (Cloud_Gemini)

接手审阅结论与微调（基于 `0eac447f` 合并后实测）：
- **Wave 1（后端）已验证通过**：`cargo check` 0 报错；`g3_auth`（5/5）、`multi_workspace_daemon`（10/10）、`session_new_first_snapshot`（4/4）、`terminal_ws_isolation`（3/3）全部通过。
- **Wave 2–3（前端传输层与 4 个平铺 Store）已落地**：`editorStore`、`explorerStore`、`appsStore`、`workspaceChangeStore` 已全量按 `byWorkspace` 分桶，`workspaceBadges` 已去除重复 session 列表。**微调**：`api/auth.ts` 保留由 `workspaceStore` 单向推送的 `setActiveWorkspaceId`（显式 `opts.workspaceId` 优先），避免 `api/auth.ts` 反向导入 `stores/workspaceStore.ts` 引入循环依赖。
- **Wave 4（去顶层镜像）生产代码已完成**：`web/ npx tsc -b` 生产源码 0 报错，`disposeWorkspaceState` 已落地；剩余缺口为 **23 个 `*.test.ts(x)` 单测文件** 仍使用旧顶层镜像字段，需迁移至 `byWorkspace` 桶接口后完成 Wave 4 收口。
- **Wave 5（未开始）全量推进**：按原计划依次落地 Dockview 健壮性（`model.ts`/`placement.ts`/`edges.ts`/`WorkspaceStage.tsx`/`lifecycle.ts`/`useDockviewConfig.ts`/`host.ts`）、删除幽灵 `sessions` 面板与 `layoutMigration.ts`（schema v5）、`guard.test.ts` + `architecture.test.ts` 静态守卫、单工作区噪音清零及 `knowledge/` 契约同步。

---

## Proposed Changes

整体按 **5 个独立可验证波次（Wave 1 → Wave 5）** 推进：每波次结束都必须通过对应端编译 + 单测门禁，再进入下一波；从 Wave 2 起每波次均可直接在 `dev_win` 热更新体验。

### Wave 1：后端基础层 —— 冷工作区只读 Session + Daemon 级多路复用 WS

先打通后端协议基座，保证单连接支持跨工作区并发 RPC 与事件流，且冷工作区无需挂载即可返回真实会话列表。

#### [MODIFY] [mod.rs](file:///e:/个人项目/litecode/src/session/data/mod.rs)
- 为 `SessionDataReader` 补齐只读封装方法：`latest_turn_end(session_id)`（复用 `SessionRead::LatestTurnEnd`）与 `has_conversation_rows(session_id)`（复用 `SessionRead::HasConversationRows`），供冷区只读查询直接调用，不触碰写锁或 `SessionService`。

#### [MODIFY] [session_lifecycle.rs](file:///e:/个人项目/litecode/src/client_protocol/controller/session_lifecycle.rs)
- 在 `build_session_list` 旁新增 `build_session_list_cold(root: &Path, catalog: &ProviderCatalog, default_agent: &str)`：
  - 通过 `SessionDataReader::open(root/.litecode/sessions.db)` 只读拉取 `ListSessions`、`ListFolders`、`LatestTurnEnd`、`HasConversationRows`；
  - 用共享 `ProviderCatalog` 解析模型展示标签（**禁止**在冷区调用 `ResolvedConfig` 触发写库/迁移）；
  - 只读解析 `<root>/.litecode/bots.json` 填充 `bot` 字段（不存在则 `None`）；固定 `running = false`, `status = "idle"`, `turn = None`。

#### [MODIFY] [workspaces_api.rs](file:///e:/个人项目/litecode/src/serve/workspaces_api.rs)
- 改造 `GET /api/workspaces/{id}/sessions`：保留未注册返回 `404`、已挂载走现有热路径；对**已注册但未挂载（冷区）**不再返回空数组 `[]`，改为调用 `build_session_list_cold` 返回 `{ mounted: false, sessions, folders }`。
- 新增批量接口 `GET /api/workspaces/sessions`（仿照现有 `workspace_usage_all` 扇出结构）：一次返回 `{ ok, per_workspace: [{ workspace_id, mounted, sessions, folders }], errors }`，支撑前端冷+热工作区一次性 hydration。

#### [MODIFY] [protocol.rs](file:///e:/个人项目/litecode/src/client_protocol/protocol.rs) & [project.rs](file:///e:/个人项目/litecode/src/client_protocol/project.rs)
- 在 `JsonRpcRequestEnvelope` 增加顶层可选字段 `#[serde(default)] pub workspace_id: Option<String>`（同时兼容 `params.workspace_id`）。
- 抽出 `daemon_hello(&DaemonState, initial_workspace_id)`：由 `DaemonState` 直接构建初始 `server/hello`（携带全量 `workspaces` 名录、全局 `models`/`primary_agents`/`settings_revision` 与初始 `workspace_id`），解耦对单个 `SessionController` 的依赖。
- 清理 `project.rs` 中老单工作区兼容字段注释。

#### [MODIFY] [ws.rs](file:///e:/个人项目/litecode/src/client_protocol/ws.rs) & [daemon.rs](file:///e:/个人项目/litecode/src/serve/daemon.rs) & [router.rs](file:///e:/个人项目/litecode/src/serve/router.rs)
- **核心改造（多路复用 `WorkspaceLane`）**：
  - `ws_handler` 升级为连接 `DaemonState`，`?workspace_id=` 仅作初始路由提示（不传则用永久默认工作区），不再把整条连接绑死在单个 `ServeState` 上。
  - 在 `handle_socket` 内建立 `lanes: HashMap<String, WorkspaceLane>`（每个 Lane 持有对应工作区的 `ServeState`、`SessionController`、`request_tx`、`terminal_cmd_tx` 与专属转发任务，按需在首个入站 RPC/订阅到达时懒创建）。
  - 入站分发：Daemon 全局方法（`server/ping` 等）直走全局通道；所有工作区级方法（`agent/*`、`session/*`、`bot/*`、`buffer/*`、`terminal/*`、`lsp/*`、`bash/*`、`workspace/usage`）按 `envelope.workspace_id`（缺省回落初始路由）定位或懒建对应 `WorkspaceLane`；目标未挂载时返回带请求 `workspace_id` 标记的 `-32000 { code: "workspace_not_mounted", workspace_id }`。
  - 出站统一写通道改为 `(Option<String>, Value)` 元组：Lane 产出的所有帧（含 `terminal/*` 数据帧）统一按所属 `lane_ws_id` 打上顶层 `workspace_id`；Daemon 级事件（`server/stats`、`workspace/mounted|unmounted`、全局 `settings/changed`）由单份全局转发任务发出。
  - 收到 `DaemonWorkspaceEvent::Unmounted(ws_id)` 时：**仅销毁对应 `WorkspaceLane`（abort 任务 + drop `SessionController`），绝不断开 WebSocket**。
  - `session/list` 支持按 `params.workspace_id` 同时服务热区（`lane.service`）与冷区（`build_session_list_cold`）。
- 清除 `ws.rs`、`daemon.rs`、`router.rs` 中所有老单工作区注释与死兼容分支。

#### [MODIFY] [multi_workspace_daemon.rs](file:///e:/个人项目/litecode/tests/multi_workspace_daemon.rs) & [ws_wp166_tests.rs](file:///e:/个人项目/litecode/src/client_protocol/ws_wp166_tests.rs)
- 更新并新增集成测试：验证单条 WS 同时向 2 个挂载工作区收发 RPC/Terminal/Session 帧且互不串台；验证卸载工作区后 WS 保持存活；验证冷工作区 `GET /api/workspaces/{id}/sessions` 与 `GET /api/workspaces/sessions` 返回真实历史会话且不触发挂载/不占写锁。

---

### Wave 2：前端传输层无缝化 —— 单连接零重连 + 全区冷热加载 + 面板作用域补齐

彻底消灭切工作区断连闪烁、后台 Agent 面板误杀自关、跨区 Bot 污染与通知/搜索串台。

#### [MODIFY] [agentWs.ts](file:///e:/个人项目/litecode/web/src/api/agentWs.ts)
- 删除 `workspaceId` 字段、`setWorkspaceId()`、`reconnectForWorkspace()` 及 `buildConnectUrl()` 中 `?workspace_id=` 拼接逻辑；WS 连接 URL 只保留鉴权 token，仅在真实传输断开时自动重连。

#### [MODIFY] [connectionStore.ts](file:///e:/个人项目/litecode/web/src/stores/connectionStore.ts)
- 废除 `switchWorkspace()` 中的重连与 `pendingSubscriptions.clear()`；WS 在应用启动时即可直接建立，不再阻塞等待工作区列表。
- `sendRpc(method, params, workspaceId?)` 在入站信封顶层注入 `workspace_id`。
- `subscribedSessions` 升级为复合键 `${workspaceId}:${sessionId}`，`ensureSubscribe(sessionId, workspaceId)` / `unsubscribeSession(sessionId, workspaceId)` 强制携带 `workspaceId`，切工作区时保留全部保活工作区的订阅不丢失。
- `dispatchEnvelope` 强制按 `envelopeWorkspaceId(env)` 将**所有**工作区级下行消息（含 `session/snapshot`、`buffer/*`、`agent/*`、`bash/jobs`、`bot/changed`、`workspace/changed`、`terminal/*`）路由到对应工作区桶。
- 删除无类型的 `StoreLike` / `siblingStores` / `attachSiblingStores` 动态注册机制，改为直接强类型导入目标 Store，并清理所有老单工作区注释。

#### [MODIFY] [litecodeTerminal.ts](file:///e:/个人项目/litecode/web/src/lib/litecodeTerminal.ts) & [botStore.ts](file:///e:/个人项目/litecode/web/src/stores/botStore.ts) & [workspaces.ts](file:///e:/个人项目/litecode/web/src/api/workspaces.ts)
- `litecodeTerminal.ts` 按 `${workspaceId}::${id}` 路由终端输出/退出帧，避免多工作区复用单 Socket 时 PTY ID 冲突。
- `botStore.listBots(wsId)` 调用 `sendRpc("bot/list", {}, wsId)` 携带目标 `wsId`，根治展开侧栏时的跨区 Bot 污染。
- `api/workspaces.ts` 接入 `GET /api/workspaces/sessions` 批量拉取函数。

#### [MODIFY] [workspaceStore.ts](file:///e:/个人项目/litecode/web/src/stores/workspaceStore.ts) & [WorkspaceList.tsx](file:///e:/个人项目/litecode/web/src/components/WorkspaceList.tsx)
- `hydrateBackgroundSessions()` 取消 `entry.mounted` 过滤（直接通过批量接口一次灌入全部冷+热工作区的 `sessionStore.byWorkspace[wsId]`），冷区行立即可见全部历史会话。
- 删除 `WorkspaceList.tsx` 中 `waitForSocket()` 2.5s 超时伪装成功的 hack；`routeToWorkspace(wsId)` 改为返回明确 `Promise<boolean>`（冷区先 `mountWorkspace`，成功后更新 `workspaceStore.switchTo`，无需等待 WS 重连）。

#### [MODIFY] [useSessionPanelBootstrap.ts](file:///e:/个人项目/litecode/web/src/dockview/panels/useSessionPanelBootstrap.ts) & [SubagentReadOnlyPanel.tsx](file:///e:/个人项目/litecode/web/src/dockview/panels/SubagentReadOnlyPanel.tsx) & [SubagentRosterPanel.tsx](file:///e:/个人项目/litecode/web/src/components/SubagentRosterPanel.tsx) & [SearchPanel.tsx](file:///e:/个人项目/litecode/web/src/dockview/panels/SearchPanel.tsx) & [transcriptMarks.tsx](file:///e:/个人项目/litecode/web/src/components/transcriptMarks.tsx) & [browserPanel.ts](file:///e:/个人项目/litecode/web/src/lib/browserPanel.ts) & [App.tsx](file:///e:/个人项目/litecode/web/src/App.tsx) & [queries.ts](file:///e:/个人项目/litecode/web/src/dockview/workbench/queries.ts)
- `useSessionPanelBootstrap` 使用 `useDockWorkspaceId()` 显式调用 `ensureSubscribe(sessionId, panelWsId)`，仅在目标工作区已挂载且 `connState === "connected"` 时订阅，不再因切区误触发 `api.close()`。
- 全部子 Agent / 搜索 / 浏览器 / 通知跳转入口补齐显式 `workspaceId`（通知点击通过跨 `sessionStore.byWorkspace` 反查归属 `workspaceId` 并先切区再打开）。
- `queries.ts` 的 `watchActiveCenterSessionIds(workspaceId)` 支持按工作区监听各自 Dockview 实例，不再全员监听全局活跃 Dock。

---

### Wave 3：前端 Store 严格分桶（上）—— 4 个未分桶 Store 改造 + 消除 `workspaceBadges` 重复真源

把目前完全扁平的 4 个工作区 Store 升级为严格 `byWorkspace[wsId]` 嵌套结构，并消除 `workspaceBadges` 的重复 session 副本与 `api/auth.ts` 隐式全局漂移。

#### [NEW] [workspaceScope.ts](file:///e:/个人项目/litecode/web/src/stores/workspaceScope.ts)
- 提供极简纯函数辅助（如 `getWorkspaceBucket<T>(byWorkspace, wsId, factory)` 与 `updateWorkspaceBucket`），统一所有工作区模块 Store 的分桶存取规范与类型契约，**严禁**任何顶层镜像字段。

#### [MODIFY] [editorStore.ts](file:///e:/个人项目/litecode/web/src/stores/editorStore.ts) & Monaco 消费者
- 将 `tabs`、`conflicts`、`activePath`、`saving`、`pendingReveal`、`mdViewByPath`、`jumpBack`、`jumpForward` 全部收进 `byWorkspace: Record<string, EditorWorkspaceBucket>`；`readableInflight` 键改为 `${wsId}::${path}`。
- 所有 Action（`openFile`、`openFileAt`、`closeTab`、`setActive`、`setContent`、`save`、`reloadFromDisk`、`handleWorkspaceChange`、`remapTabs`、`closeDeleted`、`setMdView`、`openExternalPreview`）强制接收显式 `workspaceId: string`；`onPanelRemoved` 严格按 `event.workspaceId` 仅清理对应工作区桶。
- 更新全部消费方（`EditorPane.tsx`、`EditorTab.tsx`、`FileTree.tsx`、`FileTreeGlob.tsx`、`GitPanel.tsx`、`CitationChip.tsx`、`NodeView.tsx`、`SearchPanel.tsx`、`fileTreeOps.ts`、`litecodeLsp.ts`、`knowledge/panel.ts`、`externalDrop.ts`、`workbench/keys.ts`、`GalleryPanel.tsx`）通过 `useDockWorkspaceId()` 或显式 `wsId` 访问。

#### [MODIFY] [explorerStore.ts](file:///e:/个人项目/litecode/web/src/stores/explorerStore.ts) & [appsStore.ts](file:///e:/个人项目/litecode/web/src/stores/appsStore.ts) & [workspaceChangeStore.ts](file:///e:/个人项目/litecode/web/src/stores/workspaceChangeStore.ts)
- 三者全量改造为 `byWorkspace: Record<string, Bucket>` 结构，所有读写方法强制带 `workspaceId`。
- `api/apps.ts`、`api/workspace.ts`、`api/knowledge.ts`、`api/media.ts` 透传显式 `workspaceId`，移除 `api/auth.ts` 中模块级可变 `activeWorkspaceId` 与单工作区回退注释（若需要默认路由，仅实时读取 `workspaceStore` 单一真源，绝不存第二份副本）。
- 更新 `FileTree.tsx`、`fileTreeOps.ts`、`AppsPanel.tsx`、`AppDetail.tsx`、`AppTab.tsx`、`AppViewPanel.tsx`、`PlanPanel` / `SessionStatusLine.tsx`、`GalleryPanel.tsx`。

#### [MODIFY] [workspaceBadges.ts](file:///e:/个人项目/litecode/web/src/stores/workspaceBadges.ts)
- 删除 `WorkspaceBadge.sessions` 重复列表及 `applySessionList` / `applyLifecycle` 中的重复维护逻辑；`ShellRail` / `WorkspaceList` 直接从 `sessionStore.byWorkspace[wsId].sessions` 派生 `running` / `asking` 计数（若 `workspaceBadges` 失去独立职责则整文件删除，彻底消除双真源）。

---

### Wave 4：前端 Store 严格分桶（下）—— 彻底拔除 6 个核心 Store 顶层镜像与扇出循环

完成最终的 **全局 → 工作区 → 工作区各模块** 纯净树状架构，彻底清除所有双写与动态 `import()` 循环。

#### [MODIFY] [sessionStore.ts](file:///e:/个人项目/litecode/web/src/stores/sessionStore.ts)
- **彻底删除**顶层镜像字段（`sessions`、`folders`、`sessionsLoading`、`sessionListError`）、`activeWorkspaceId` 模块变量、`readScope(null)` / `writeScope(null)`、`syncActiveWorkspace`、`onSessionList` 旧入口，以及 `:1289-1327` 的事后对账订阅器 `useSessionStore.subscribe`。
- 提供干净的只读选择器/Hook：`useWorkspaceSessions(wsId)`、`getWorkspaceSessions(wsId)`；所有读写 Action 显式要求 `workspaceId`。
- 迁移全部 10 个顶层消费者（`SessionList.tsx`、`SessionStatusLine.tsx`、`SubagentRosterPanel.tsx`、`AgentTab.tsx`、`useSessionPanelBootstrap.ts`、`AgentChatInput.tsx`、`botIdentity.ts`、`BotDialog.tsx`、`App.tsx`、`SearchPanel.tsx`）。

#### [MODIFY] [treeStore.ts](file:///e:/个人项目/litecode/web/src/stores/treeStore.ts) & [gitStore.ts](file:///e:/个人项目/litecode/web/src/stores/gitStore.ts) & [engineStore.ts](file:///e:/个人项目/litecode/web/src/stores/engineStore.ts) & [botStore.ts](file:///e:/个人项目/litecode/web/src/stores/botStore.ts)
- 全部删除顶层镜像字段、模块级 `activeWorkspaceId`、`readScope(null)` / `writeScope(null)`、`syncActiveWorkspace` 及 `attachSiblingStores` 调用。
- 迁移全部剩余顶层消费者：
  - `treeStore`：`fileTreeOps.ts`、`FileTreeGlob.tsx`、`FilesSection.tsx`、`knowledgeStore.ts`；
  - `gitStore`：`gitQuickDiffController.ts`、`FileTreeGlob.tsx`、`GitPanel.tsx`（删 `pickTop` 回退）、`FileTree.tsx`；
  - `engineStore`：`litecodeLsp.ts`、`EditorPane.tsx`；
  - `botStore`：`botIdentity.ts`、`AgentChatInput.tsx`、`connectionStore.ts`、`SessionList.tsx`。

#### [MODIFY] [knowledgeStore.ts](file:///e:/个人项目/litecode/web/src/stores/knowledgeStore.ts)
- 从“单槽切换清零重载（`syncActiveWorkspace`）”升级为真正的 `byWorkspace: Record<string, KnowledgeWorkspaceBucket>`，删除模块级 `activeWorkspaceId` 与 `uiByWorkspace` 临时补丁；迁移 `KnowledgePanel`、`KnowledgeGraphPanel`、`KnowledgeBrowser`、`KnowledgeDocument`、`KnowledgeFlowCard`、`KnowledgeGraph`、`EdgeTab`、`CitationChip`、`AgentChatInput`、`MiniChatInput`、`lib/knowledge/panel.ts` 全部通过 `useDockWorkspaceId()` / 显式 `wsId` 读取。

#### [MODIFY] [workspaceStore.ts](file:///e:/个人项目/litecode/web/src/stores/workspaceStore.ts)
- **彻底删除** `ScopedStores`、`scopedStores`、`loadScopedStores()`（6 个动态 `import()`）、`syncActiveWorkspaceStores()`、`applyActiveWorkspace()` 与 `setActiveWorkspaceId()` 扇出。
- `workspaceStore` 回归纯全局职责：只维护 `workspaces` 名录、`activeWorkspaceId`、`booted` 与工作区挂载/卸载/排序操作；切换工作区时仅更新 `activeWorkspaceId` + `workbenchTierStore.touch(id)` + `setActiveDockviewWorkspace(id)`，**零同步拷贝、零动态导入、零循环依赖**。
- 当工作区被彻底移除（`remove`）或 Tier-2 清理需要释放内存时，提供统一的 `disposeWorkspaceState(wsId)` 清理该工作区在各模块中的桶。

---

### Wave 5：Dockview 布局健壮性、幽灵 `sessions` 清零、噪音扫荡、静态守卫与契约锁死

收口所有布局边界缺陷、清除历史噪音，并用自动化静态守卫永久防止架构回退。

#### [MODIFY] [model.ts](file:///e:/个人项目/litecode/web/src/dockview/workbench/model.ts) & [placement.ts](file:///e:/个人项目/litecode/web/src/dockview/workbench/placement.ts) & [edges.ts](file:///e:/个人项目/litecode/web/src/dockview/workbench/edges.ts) & [WorkspaceStage.tsx](file:///e:/个人项目/litecode/web/src/dockview/shell/WorkspaceStage.tsx) & [lifecycle.ts](file:///e:/个人项目/litecode/web/src/dockview/workbench/lifecycle.ts) & [useDockviewConfig.ts](file:///e:/个人项目/litecode/web/src/dockview/hooks/useDockviewConfig.ts)
- `model.ts`：`isUsableCenter` 改为角色感知——`popout-center` 恒可用，`main-center` 严格要求 `(w == null || w > 0) && (h == null || h > 0)`（杜绝 `0×800` 折叠列被当作有效宿主）。
- `placement.ts`：`ensureMainCenterGroup` 透传 `workspaceId`，杜绝 `""` 共享桶污染。
- `edges.ts`：`mayClear` 删除 `dockview() === api` 全局指针比对，改为基于实例归属 `workspaceIdOfApi(api)` 判断；新增 `edges.test.ts`。
- `WorkspaceStage.tsx`：Tier-1 → Tier-0 切回可见时，在 `rAF` 中读取容器真实 `clientWidth`/`clientHeight` 调用 `apiRef.current?.layout(w, h)` 并触发 `recoverDefaultLayout(dockviewOf(workspaceId))`。
- `lifecycle.ts`：新增 `flushSave()` 并在 `teardownController` 停监听前刷盘，不再丢失 500ms 防抖窗口内的布局修改。
- `useDockviewConfig.ts`：删除死代码 `onDispose`。
- `host.ts`：将测试专用的 `unscopedApi` 收敛为显式测试辅助函数，生产路径禁止无 `workspaceId` 回落。

#### [DELETE] 幽灵 `sessions` Dockview 面板全套残留 + [NEW] [layoutMigration.ts](file:///e:/个人项目/litecode/web/src/dockview/config/layoutMigration.ts)
- **删除文件**：[SessionListPanel.tsx](file:///e:/个人项目/litecode/web/src/dockview/panels/SessionListPanel.tsx)、[sessionsPanelVisibility.ts](file:///e:/个人项目/litecode/web/src/stores/sessionsPanelVisibility.ts)。
- **删除引用**：`config/registry.ts` 中的 `sessions` 注册、`sessionStore.ts` 中无读者的 `showSessionList`/`setShowSessionList`、`SessionList.tsx` 中 `legacy*` 无工作区回退分支、`tabs/icons.tsx` 中 `sessions` 面板图标（改为 `ShellRail` 局部常量）；更新 `LivePreview.tsx` 空闲表情门控改读 `ShellRail` 展开态或 `useWorkspaceVisible()`。
- **新增迁移**：`layoutMigration.ts` 实现 `dropRetiredPanels(layout)` 在 `fromJSON` 前剔除旧布局中残留的 `component: "sessions"` 节点，并将 `LAYOUT_SCHEMA_VERSION` 升至 `5`。

#### [MODIFY] [guard.test.ts](file:///e:/个人项目/litecode/web/src/dockview/workbench/guard.test.ts) & [NEW] [architecture.test.ts](file:///e:/个人项目/litecode/web/src/stores/architecture.test.ts)
- **保留原有 `guard.test.ts` 的 4 条 Dockview 变更禁令不动**，扩展静态架构守卫规则，永久钉死架构边界：
  1. 禁止在 Dockview 中出现 `component: "sessions"`，且 `Object.keys(panelComponents)` 必须与 `PANEL_KINDS` 双向严格闭环；
  2. 禁止在任何模块 Store 中出现 `syncActiveWorkspace`、`attachSiblingStores` 或老顶层镜像选择器（如 `useSessionStore((s) => s.sessions`）；
  3. 禁止在 `workbench/` 之外直接读取 `dockview()`、`activeDockviewWorkspace()`、`activePanelComponent()`/`activePanelId()`；禁止 `workbench/` 内部出现 `dockview() ===`；
  4. 禁止代码库中再出现 `reconnectForWorkspace` 或 WS URL 拼接 `?workspace_id=` 切区重连；
  5. 禁止生产源码注释中残留老单工作区噪音词（如 `single-workspace`、`单工作区`、`legacy single`）；
  6. 要求 `lifecycle.ts` 的 `teardownController` 包含 `flushSave`。

#### [MODIFY] 噪音全量清除 + 契约同步
- 扫荡 `src/` 与 `web/src/` 全仓生产代码，清除所有残留的老单工作区注释与兼容分支（同步精简超长注释以符合 `AGENTS.md` 规范）。
- 更新 [layout-ssot.md](file:///e:/个人项目/litecode/knowledge/contracts/client/layout-ssot.md) 与 [ux.md](file:///e:/个人项目/litecode/knowledge/framework/ux.md)，明确写死：三层父子嵌套 Store 架构、Daemon 级多路复用单 WS、冷区只读 Session 可见、Session List 永久归属 `ShellRail`、Tier-1→Tier-0 重排与静态守卫索引。

---

## Verification Plan

### Automated Tests（每波次门禁 + 终局三端总门禁）

1. **Wave 1（Rust 后端）**：
   - `cargo check`
   - `cargo test --lib`
   - `cargo test --test multi_workspace_daemon --test terminal_ws_isolation --test session_new_first_snapshot --test g3_auth`
2. **Wave 2–5（Web 前端）**：
   - `cd web && npx tsc -b`
   - `cd web && npm run build`
   - `cd web && npx vitest run`（覆盖全部现有单测 + 新增多路复用 WS、冷区 hydration、分桶 Store、Dockview 0 宽/重排、`edges.test.ts` 与 `architecture.test.ts` 静态守卫测试）
3. **Desktop 侧车（验证无契约破坏）**：
   - `cd desktop && npm run build`
   - `cd desktop && npx vitest run`（如有测试变更一并全绿）
4. **收口复查**：
   - `git status` 检查无 `.tmp/`、日志或调试残留；
   - 核验 `architecture_layers` 相关测试通过。

### Manual Verification（你可在 `dev_win` 逐波实机验收）

1. **Wave 1 + Wave 2 完成后**：
   - 打开 4 个以上工作区（含冷工作区）：不点击挂载冷区，侧栏直接展开即可看到冷区完整历史 Session 列表；
   - 在多个已挂载工作区之间快速反复切换：观察网络面板 **WebSocket 连接不断开、无重连握手**，界面切换无缝无闪烁；
   - 后台工作区正在运行 Agent 或已打开多个 Agent Tab，切走再切回，Agent 面板**不闪退、不弹 `"This session no longer exists"`**；展开多区侧栏 Bot 列表互不串台。
2. **Wave 3 + Wave 4 完成后**：
   - 在两个不同工作区打开同名文件（如各自根目录的 `README.md` / `package.json`），分别修改保存、切区来回查看：Monaco 内容、脏标记、Git 快捷 diff、LSP 状态与文件树选中态**完全独立，零串台**；
   - 切换工作区时 Knowledge / Apps / Terminal 状态各自保留，互不影响。
3. **Wave 5 完成后**：
   - 拖动缩窄窗口或把中间面板拉窄再恢复、从第 4 个工作区切回被隐藏的 Tier-1 工作区，点击任意 Session / 文件：面板立即在可见中心组弹出，不落入 0 宽折叠区；
   - 刷新页面，旧布局快照（即便历史曾含 `sessions` 面板）可平滑迁移打开不报错。
