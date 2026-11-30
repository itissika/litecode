```node
node : workspace
status : enabled
summary : 公共能力归 Daemon，项目设施与重型引擎按工作区严格隔离，人类与 Agent 共享实例，卸载零 Arc 环彻底回收。
domain : workspace
x : 250
y : 188
w : 440
h : 460
```

**背景：** 多工作区并发下，如果把文件沙箱、终端、检索、LSP 或运行态守卫做成进程级隐式全局态，轻则跨区串台，重则卸载泄漏子进程与内存。

**目标一句话：** 进程级公共能力归 Daemon，项目基础设施与重型引擎按工作区严格隔离；同一工作区内人机分入口共享实例，卸载时零泄漏彻底回收。

**必须做到：**
- **Daemon 单点托管公共能力**：全局配置与凭据、Provider 目录、共享 `embed-worker` 推理进程、全局检索总开关（`global_db` `retrieval.enabled`）、统一鉴权路由与整棵进程树内存遥测归 Daemon 持有；启动即挂载永久默认工作区且不可卸载。
- **项目设施按工作区实例隔离**：文件沙箱、唯一文件监听、终端 PTY、代码索引视图、LSP、Git、会话库及目录独占写锁均归各自工作区持有；同一工作区人类 UI 与 Agent Tool 分入口共享实例。
- **重型引擎两层解耦**：只有需要常驻进程或索引构建的能力（向量检索与 LSP）归属 Engine，无状态轻量工具不进 Engine；工作区只管自身 `.litecode/engines.json` 意图与本地索引，绝不关停全局引擎；配置开启不等于运行态 Warm。
- **卸载彻底回收、零隐式漂移**：卸载工作区必须零 `Arc` 强引用环，同步回收终端 PTY、后台作业、LSP、文件监听、知识库索引、排除项与 WS 通道，且绝不把请求静默漂移回默认工作区。
- **本地单管多、远程独立接**：本地由单 Daemon 托管多工作区，远程 SSH 保持每工作区独立进程，靠目录独占写锁保证同一目录只有一个写者。

**绝对不做：**
- 跨工作区串台任何状态（授权缓存、MCP 连接池、终端、运行态守卫、取消信号），或回落到进程 `cwd` / 线程局部状态。
- 让单个工具独占文件、终端、检索或 LSP 等工作区基础设施，或把无状态网络工具塞进 Engine。
- 在单个工作区内私自采样进程级内存，或允许工作区销毁全局 Embedding 服务。

**靠什么：**
- 依据：[Sandbox.resolve](src/workspace/sandbox.rs#resolve)、[WorkspaceWatcher.start](src/workspace/watcher.rs#start)、[WorkspaceLock.acquire](src/session/workspace_lock.rs#WorkspaceLock.acquire)、[default_workspace_dir_for](src/config/global_db/mod.rs#default_workspace_dir_for)、[DaemonState.unmount_workspace](src/serve/daemon.rs#unmount_workspace)、[TerminalHub.shutdown_all](src/terminal/mod.rs#TerminalHub.shutdown_all)
- 上层：[product-brief](knowledge/product-brief.md)
- 下层：[workspace-hosting](knowledge/contracts/workspace/workspace-hosting.md)、[workspace-sandbox](knowledge/contracts/workspace/workspace-sandbox.md)、[workspace-watcher](knowledge/contracts/workspace/workspace-watcher.md)、[terminal-pty](knowledge/contracts/workspace/terminal-pty.md)、[engine-lifecycle](knowledge/contracts/workspace/engine-lifecycle.md)、[retrieval-contract](knowledge/contracts/workspace/retrieval-contract.md)、[lsp-hub-lifecycle](knowledge/contracts/workspace/lsp-hub-lifecycle.md)、[process-lifetime](knowledge/contracts/workspace/process-lifetime.md)
- 相关：[model-config](knowledge/domains/model-config.md)
