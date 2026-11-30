```node
node : workspace-shared-substrate
status : enabled
domain : ide-substrate
summary : 工作区基座原则：公共能力归 Daemon，项目基础设施按工作区严格隔离，人类与 agent 入口分立、底层共享。
x : 252
y : 890
w : 398
h : 408
```

**一句话：** 公共能力归 Daemon 进程，项目级基础设施归工作区实例；同一工作区内人类与 agent 入口分立、实例共享，跨工作区严格隔离。

**必须做到：**

- **进程级公共能力集中托管**：全局配置与凭据、Provider 目录、共享 Embedding 推理服务、统一鉴权与路由，以及聚合自身与全部工作区子进程的内存遥测，都由 Daemon 单点持有。
- **开箱即有永久默认工作区**：Daemon 启动时即挂载默认工作区且不可卸载（仅整体关停时释放），应用打开直接可用，不出现空态舞台。
- **项目设施按工作区实例隔离**：文件沙箱与唯一监听、终端会话、代码索引视图、LSP、Git、会话库及目录独占写锁都归各自工作区管理，不归任何工具私有。
- **入口分立、实例共享、退出收口**：同一工作区为人类 UI 和 agent Tool 提供各自适配的入口，但底层共享同一实例；卸载或关闭工作区时必须彻底回收其子进程。
- **本地单管多、远程独立接**：本地由单 Daemon 托管多工作区，远程 SSH 保持每工作区独立进程，靠目录独占写锁保证同一目录只有一个写者。

**绝对不允许：**

- 跨工作区串台任何状态：授权缓存、MCP 子进程池、终端、运行态守卫与取消信号都禁止做成隐式全局态，严禁回落到进程当前目录或线程局部状态。
- 让单个工具独占文件、终端、检索或 LSP 等工作区基础设施。
- 在单个工作区内私自采样或推送进程级内存统计。

向下展开：[workspace-sandbox](knowledge/contracts/workspace/workspace-sandbox.md)、[workspace-watcher](knowledge/contracts/workspace/workspace-watcher.md)、[terminal-pty](knowledge/contracts/workspace/terminal-pty.md)。
上层：[product-brief](knowledge/product-brief.md)、[ux-design](knowledge/design/ux-design.md)。
依据：[Sandbox.resolve](src/workspace/sandbox.rs#resolve)、[WorkspaceWatcher.start](src/workspace/watcher.rs#start)、[WorkspaceLock.acquire](src/session/workspace_lock.rs#WorkspaceLock.acquire)、[default_workspace_dir_for](src/config/global_db/mod.rs#default_workspace_dir_for)、[DaemonState.unmount_workspace](src/serve/daemon.rs#unmount_workspace)。
