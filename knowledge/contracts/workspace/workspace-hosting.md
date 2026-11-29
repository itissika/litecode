```node
node : workspace-hosting
status : pending
summary : 一个 Daemon 承载多个工作区：共享的只有那几项，工作区私有实例随卸载销毁；默认工作区不可卸载，卸载只销毁实例、不动磁盘。
x : 5094
y : 2500
domain : ide-substrate
```

**一句话：** Daemon 只放跨工作区共享的东西，每个工作区有自己的实例，卸载时随实例一起销毁。

**必须做到：**

- Daemon 只放共享的：设置写门、引擎管理器、轮次闸、注册表、事件总线、内存采样。
- 共享不等于错：全局配置、轮次闸本来就该各区共用。
- 错的是共享对象里存着「我是哪个工作区」这种不分区槽位。
- 共享的表必须带键：轮次闸按目录分格，设置按全局 + 目录双游标。
- 卸载要销毁的写锁、终端、索引、LSP 必须每区一份，不放进共享容器。
- 同一文件夹挂两次拿回同一实例：先按规范化路径匹配，再按 workspace_id。
- 挂载要开库、拿跨进程写锁，是阻塞操作，只能在阻塞线程执行。
- 目录已被其他进程占用就返回 409，不覆盖：一个目录只允许一个写者。
- 默认工作区不能省：启动时创建、列表永远第一、永不卸载。
- 卸载顺序固定：摘实例、中止挂载期任务、shutdown、释放轮次闸、清热度。
- 有进行中的轮次拒绝卸载并回 409；强制卸载只用于关停。
- 挂载成功但维护任务启动失败，必须整体回滚，不留半可用状态。
- 未挂载工作区只读：直接用 SessionDataReader 读库，不拿写锁、不建实例。
- 常驻索引最多保留两个热工作区，超出的停 worker，不删磁盘索引。
- 会话生命周期统一转到 Daemon 总线并带 workspace_id；内存只由一个采样器统计。

**绝对不允许：**

- 把会话库、写锁、终端、LSP、索引放进 Daemon 或做成单例。
- 把内部存着 workspace_root 槽位的引擎提到 Daemon 共用。
- 卸载只摘表不 shutdown：会漏任务、漏锁，再挂同目录会撞锁。
- 冷读路径拿写锁或创建实例。
- 默认工作区允许卸载或从注册表删除。
- 前台请求靠 resolve_instance 的回退推断工作区。

**最容易混：** 远程工作区不属于同一个 Daemon：客户端整窗切到另一个 serve，两者不同时在实例表里。

**未决：** workspace_id 只在单个 Daemon 内唯一；跨主机撞不撞、切 host 后前端桶怎么放，还没契约。

**对照（每条落在哪，那段代码在干什么）：**

- 分界：[DaemonState](src/serve/daemon.rs#DaemonState) 建一次；[ServeState](src/serve/state.rs#ServeState) 每挂一个工作区新造一个。
- 共享带键：[TurnGuardRegistry](src/config/turn_guard.rs#TurnGuardRegistry) 按目录分格；[SettingsWriter](src/config/settings_writer.rs#SettingsWriter) 全局一个游标、每区一个。
- 不分区槽位：[LspEngine](src/engines/lsp_engine.rs#LspEngine)、[CodeSearchEngine](src/engines/code_search_engine.rs#CodeSearchEngine) 各存一个 workspace_root，靠每区一份实例才安全。
- 挂载去重：[DaemonState.mount_workspace](src/serve/daemon.rs#DaemonState.mount_workspace) 先按规范化路径找已挂的，再按 id 找。
- 写锁冲突：[mount_workspace](src/serve/workspaces_api.rs#mount_workspace) 认出 `cannot lock workspace`，回 409。
- 默认工作区：[run.rs](src/serve/run.rs#L212-L245) 启动先建；[DaemonState.list_workspaces](src/serve/daemon.rs#DaemonState.list_workspaces) 排序让默认永远第一。
- 卸载顺序：[DaemonState.unmount_workspace_inner](src/serve/daemon.rs#DaemonState.unmount_workspace_inner) 摘表 → abort 任务 → shutdown → 还闸 → 清热度。
- 卸载拒绝：[unmount_workspace](src/serve/workspaces_api.rs#unmount_workspace) 把 `turn_in_progress` 和默认工作区都翻成 4xx。
- 回滚：[mount_workspace](src/serve/workspaces_api.rs#mount_workspace) 维护任务起不来就 force 卸掉自己。
- 冷读：[workspace_sessions](src/serve/workspaces_api.rs#workspace_sessions) 走 [SessionDataReader](src/session/data/mod.rs#SessionData.open)，不带写锁。
- 索引降温：[DaemonState.touch_workspace_index](src/serve/daemon.rs#DaemonState.touch_workspace_index) 超上限把最久没动的降到 L2。
- 总线与采样：[DaemonState.subscribe_workspace_events](src/serve/daemon.rs#DaemonState.subscribe_workspace_events)、[sample_daemon_memory](src/serve/daemon.rs#sample_daemon_memory) 一次进程表快照，pid 去重。

**守它的测试：** [two_workspaces_stay_isolated_and_unmount_is_per_workspace](src/serve/daemon.rs#two_workspaces_stay_isolated_and_unmount_is_per_workspace)。

上层：[workspace-shared-substrate](knowledge/harness/workspace-shared-substrate.md)、[product-brief](knowledge/product-brief.md)。
相关：[layout-ssot](knowledge/contracts/client/layout-ssot.md)、[config-commit](knowledge/contracts/config/config-commit.md)、[workspace-sandbox](knowledge/contracts/workspace/workspace-sandbox.md)、[workspace-watcher](knowledge/contracts/workspace/workspace-watcher.md)、[terminal-pty](knowledge/contracts/workspace/terminal-pty.md)、[session-service](knowledge/contracts/session/session-service.md)。
