```node
node : workspace-hosting
status : enabled
summary : 单 Daemon 托管多工作区，共享设施按工作区带键隔离，卸载按固定顺序彻底回收且不动磁盘，冷区只读不拿写锁。
x : 5094
y : 2500
domain : workspace
```

**背景：** 多个工作区同时挂在同一个 Daemon 里时，如果把写锁、终端、会话库或连接池放进全局共享槽位，或者卸载时只从内存表摘掉不收尾，很快就会出现跨区串台、子进程泄漏和重挂冲突。

**目标一句话：** Daemon 只持有跨区共享且按工作区隔离的公共设施，每个工作区独立持有自己的项目实例；卸载按固定顺序彻底回收资源且绝不碰磁盘文件。

**必须做到：**
- **共享与私有严格分界**：Daemon 只管全局公共设施（设置写门、按目录分格的轮次闸、工作区注册表、全区轻量名册、生命周期广播与进程树内存采样）；会话库、目录写锁、文件监听、终端、MCP 连接池必须每工作区一份独立实例；代码索引与 LSP 重引擎完全交由独立工具运行时托管。
- **全区名册统一推送、拒绝旁路重拉**：Daemon 维护全区轻量名册（工作区列表及每区会话元数据、文件夹、Bot 目录），客户端建连或真断线重连时整份推送，运行期变更实时广播；展开、折叠或切换工作区不重拉接口，也不唤醒无关的冷工作区。
- **挂载幂等、防锁冲突与默认区常驻**：按规范化路径与工作区 ID 幂等挂载，目录被其他进程占用时直接返回冲突错误，启动中途失败必须强制回滚卸载；默认工作区随 Daemon 启动常驻且排首位，常规路径不可卸载或移除。
- **卸载固定顺序彻底收口**：存在进行中对话时普通卸载直接拒绝（强制卸载仅用于关停或回滚）；卸载按顺序摘除实例、中止后台任务、关闭工作区全部资源（文件监听、终端、后台作业、知识库索引、MCP 连接池与目录写锁）、更新名册为冷态或已删并释放轮次闸，全程不动磁盘目录。
- **冷区只读免锁**：查看未挂载工作区的历史会话、文件夹或 Bot 名册时直接走只读通道，不拿目录写锁，也不拉起完整工作区实例。

**绝对不做：**
- 把会话库、目录写锁、终端、MCP 连接池或任何绑定单个工作区路径的对象提到 Daemon 共用。
- 卸载时只从内存表摘除而不回收任务、子进程、监听或目录写锁。
- 在冷读路径获取写锁、拉起挂载实例，或让前台请求靠隐式回退去猜目标工作区。
- 重新引入分叉的会话/Bot 列表拉取旁路，或在侧边栏展开、切区时唤醒无关工作区。

**靠什么：**
- 依据：[DaemonState](src/serve/daemon.rs#DaemonState)、[DaemonRoster](src/serve/roster.rs#DaemonRoster)、[DaemonState.mount_workspace](src/serve/daemon.rs#DaemonState.mount_workspace)、[DaemonState.unmount_workspace_inner](src/serve/daemon.rs#DaemonState.unmount_workspace_inner)、[DaemonState.list_workspaces](src/serve/daemon.rs#DaemonState.list_workspaces)、[DaemonState.subscribe_workspace_events](src/serve/daemon.rs#DaemonState.subscribe_workspace_events)、[DaemonState.memory_sample](src/serve/daemon.rs#DaemonState.memory_sample)、[ServeState.shutdown](src/serve/state.rs#ServeState.shutdown)、[TerminalHub.shutdown_all](src/terminal/mod.rs#TerminalHub.shutdown_all)、[JobRegistry.kill_all](crates/litecode-tools/src/jobs.rs#JobRegistry.kill_all)、[TurnGuardRegistry](src/config/turn_guard.rs#TurnGuardRegistry)、[SettingsWriter](src/config/settings_writer.rs#SettingsWriter)、[SessionDataReader](src/session/data/mod.rs#SessionDataReader)、[mount_workspace](src/serve/workspaces_api.rs#mount_workspace)、[unmount_workspace](src/serve/workspaces_api.rs#unmount_workspace)、[two_workspaces_stay_isolated_and_unmount_is_per_workspace](src/serve/daemon.rs#two_workspaces_stay_isolated_and_unmount_is_per_workspace)
- 上层：[workspace](knowledge/domains/workspace.md)
- 相关：[layout-ssot](knowledge/contracts/client-ux/layout-ssot.md)、[config-commit](knowledge/contracts/config/config-commit.md)、[workspace-sandbox](knowledge/contracts/workspace/workspace-sandbox.md)、[workspace-watcher](knowledge/contracts/workspace/workspace-watcher.md)、[terminal-pty](knowledge/contracts/workspace/terminal-pty.md)、[session-service](knowledge/contracts/session-context/session-service.md)

**其他补充：** 远程 SSH 工作区由远端独立服务承载，不进入本地 Daemon 实例表；桌面端为远程工作区开启独立窗口，布局与状态按远端主机隔离。
