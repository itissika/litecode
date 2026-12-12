```node
node : workspace-hosting
status : enabled
summary : 单 Daemon 托管多工作区，共享设施必须按工作区带键隔离，卸载固定收口并彻底回收且不动磁盘。
domain : workspace
x : 5094
y : 2500
```

**背景：** 多工作区并发挂载在同一个 Daemon 内时，如果把写锁、终端、索引或 LSP 放进进程级全局槽位，或卸载时只摘表不收口，会导致跨区串台、子进程与锁泄漏以及重挂冲突。

**目标一句话：** Daemon 只持有跨区共享且带键隔离的公共设施，每个工作区独立持有自身实例，卸载时按固定顺序彻底回收实例且不碰磁盘文件。

**必须做到：**
- **共享与私有严格分界**：Daemon 仅持有设置写门、引擎管理器、轮次闸、工作区注册表、全区轻量名册读模型（`DaemonRoster`：工作区列表及每区会话元数据、文件夹、Bot 目录）、生命周期事件总线与唯一进程树内存采样器；共享结构必须按工作区带键隔离（轮次闸按目录分格，设置按全局与目录双游标，名册按 `workspace_id` 分桶）。会话库、写锁、对话正文与 `Projection`、文件监听、终端、后台作业、索引与 LSP 必须每工作区一份独立实例并按需加载。
- **全局轻量名册统一推送、拒绝旁路重拉**：Daemon 维护内存名册读模型并在 WS 建连/真断线重连时整份推送 `daemon/roster`，运行期通过 `daemon/workspaces`、`daemon/workspace_roster`、`session/lifecycle` 与 `bot/changed` 实时广播至全部连接；展开、折叠或切换工作区不得重拉接口，也不得唤醒无关工作区的 `WorkspaceLane`。
- **挂载幂等、防并发锁冲突与失败回滚**：挂载先按规范化路径再按 `workspace_id` 去重返回已有实例；打开会话库与获取跨进程目录写锁在阻塞线程执行，目录被他进程占用时返回 409；维护任务启动失败必须强制卸载回滚。
- **默认工作区常驻置顶**：Daemon 启动即挂载默认工作区，列表永远排第一，常规路径不可卸载或从注册表移除。
- **卸载固定顺序彻底收口**：有进行中轮次时普通卸载拒绝并返回 409（强制卸载仅用于关停或回滚）；卸载严格执行摘实例、清索引热度、中止挂载期任务、关闭工作区实例（同步回收监听、终端 PTY、后台作业、知识库索引、MCP、引擎活动钩子与实例、写锁租约）、更新名册冷/删状态并释放轮次闸，全程不删磁盘目录。
- **冷读免锁与热索引限额**：未挂载工作区的历史会话、文件夹与 Bot 名册直连只读文件/库，不拿写锁、不建工作区实例；常驻代码索引按 LRU 限制热区数量，超限只停 worker 不删磁盘索引。

**绝对不做：**
- 把会话库、目录写锁、终端、LSP 或内部持有 `workspace_root` 槽位的引擎提到 Daemon 共用或做成单例。
- 卸载时只从内存表摘除而不执行实例关闭与钩子/租约清理，导致任务、子进程或写锁残留。
- 在冷读路径获取写锁、创建挂载实例，或让前台请求依赖隐式回退推断目标工作区。
- 复活分叉的会话/Bot 拉取旁路（如 `/api/workspaces/*/sessions`、`session/list`、`bot/list`），或在侧边栏展开/切区时唤醒重型 `WorkspaceLane`。

**靠什么：**
- 依据：[DaemonState](src/serve/daemon.rs#DaemonState)、[DaemonRoster](src/serve/roster.rs#DaemonRoster)、[DaemonState.mount_workspace](src/serve/daemon.rs#DaemonState.mount_workspace)、[DaemonState.unmount_workspace_inner](src/serve/daemon.rs#DaemonState.unmount_workspace_inner)、[DaemonState.list_workspaces](src/serve/daemon.rs#DaemonState.list_workspaces)、[DaemonState.touch_workspace_index](src/serve/daemon.rs#DaemonState.touch_workspace_index)、[DaemonState.subscribe_workspace_events](src/serve/daemon.rs#DaemonState.subscribe_workspace_events)、[DaemonState.memory_sample](src/serve/daemon.rs#DaemonState.memory_sample)、[ServeState.shutdown](src/serve/state.rs#ServeState.shutdown)、[TerminalHub.shutdown_all](src/terminal/mod.rs#TerminalHub.shutdown_all)、[AgentJobRegistry.shutdown_all](crates/coding-mcp/src/jobs.rs#JobRegistry.kill_all)、[WorkspaceEngines.shutdown_workspace_at](src/engines/mod.rs#WorkspaceEngines.shutdown_workspace_at)、[CodeSearchEngine.clear_activity_hook](crates/litecode-retrieval/src/code_search_engine.rs#CodeSearchEngine.clear_activity_hook)、[TurnGuardRegistry](src/config/turn_guard.rs#TurnGuardRegistry)、[SettingsWriter](src/config/settings_writer.rs#SettingsWriter)、[SessionDataReader](src/session/data/mod.rs#SessionDataReader)、[mount_workspace](src/serve/workspaces_api.rs#mount_workspace)、[unmount_workspace](src/serve/workspaces_api.rs#unmount_workspace)、[two_workspaces_stay_isolated_and_unmount_is_per_workspace](src/serve/daemon.rs#two_workspaces_stay_isolated_and_unmount_is_per_workspace)
- 上层：[workspace](knowledge/domains/workspace.md)、[product-brief](knowledge/product-brief.md)
- 相关：[layout-ssot](knowledge/contracts/client-ux/layout-ssot.md)、[config-commit](knowledge/contracts/model-config/config-commit.md)、[workspace-sandbox](knowledge/contracts/workspace/workspace-sandbox.md)、[workspace-watcher](knowledge/contracts/workspace/workspace-watcher.md)、[terminal-pty](knowledge/contracts/workspace/terminal-pty.md)、[session-service](knowledge/contracts/session-context/session-service.md)

**其他补充：** 远程 SSH 工作区由远端独立 serve 承载，不进入本地 Daemon 实例表。现状收口为单主窗同一时刻只连单个 host，`workspace_id` 在单 Daemon 内唯一，切 host 时前端内存状态桶清桶重置、持久化布局按 host 隔离；长期目标为多 host 无感切换与同时保活，届时演进为多连接与 `(host, workspace_id)` 复合键分桶。
