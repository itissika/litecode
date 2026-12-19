```node
node : workspace
status : enabled
summary : 工作区域设计要求：进程级公共宿主与项目级隔离设施界限分明，区内人机共享实例、跨区严禁串台，卸载彻底回收且不静默漂移。
x : 250
y : 188
w : 440
h : 460
domain : workspace
```

**背景：** 多工作区并发场景下，如果把文件边界、终端、版本控制、会话或运行态做成进程级隐式全局状态，轻则跨区串台，重则卸载后泄漏子进程与内存。

**目标一句话：** 进程级公共宿主能力与项目级设施严格分层，工作区内人机分入口共享同一实例，跨区绝对隔离，卸载时彻底回收且不静默漂移。

**必须做到：**
- **宿主与工作区职责清晰**：进程级公共能力（工作区名册、进程级资源遥测、永久默认工作区托管）归主宿主持有，启动即存在默认工作区且不可卸载；具体项目资源按工作区独立实例隔离。
- **区内共享、跨区零串台**：文件边界、文件监听、终端、版本控制、会话库与外部连接池均归各自工作区独占；同一工作区内人类操作与 Agent 工具分入口共享实例，同一项目目录同时只允许一个写者。
- **重型引擎外包消费**：检索、语言服务与共享推理等重型运行时归独立工具运行时托管，工作区只作为标准消费者接入，不在自身生命周期内私有化或破坏全局共享引擎。
- **卸载彻底回收、禁止静默漂移**：工作区卸载必须无残留地同步回收所有子进程、监听、索引与连接通道；针对已卸载或无效工作区的请求必须明确失败，绝不静默落回默认工作区。

**绝对不做：**
- 在多个工作区之间串台任何运行态、授权、终端、连接池或取消信号，或依赖隐式进程工作目录。
- 让单个工具独占本应由工作区统一托管的文件、终端或项目基础设施。
- 在单工作区内部私自采样进程级全局指标，或允许单工作区销毁全局共享引擎。

**靠什么：**
- 依据：[Sandbox.resolve](src/workspace/sandbox.rs#resolve)、[WorkspaceWatcher.start](src/workspace/watcher.rs#start)、[WorkspaceLock.acquire](src/session/workspace_lock.rs#WorkspaceLock.acquire)、[default_workspace_dir_for](src/config/global_db/mod.rs#default_workspace_dir_for)、[DaemonState.unmount_workspace](src/serve/daemon.rs#unmount_workspace)、[TerminalHub.shutdown_all](src/terminal/mod.rs#TerminalHub.shutdown_all)
- 上层：[product-brief](knowledge/product-brief.md)
- 下层：[workspace-hosting](knowledge/contracts/workspace/workspace-hosting.md)、[workspace-sandbox](knowledge/contracts/workspace/workspace-sandbox.md)、[workspace-watcher](knowledge/contracts/workspace/workspace-watcher.md)、[terminal-pty](knowledge/contracts/workspace/terminal-pty.md)
- 相关：[litecode-tools-runtime](knowledge/contracts/tools/litecode-tools-runtime.md)、[config](knowledge/domains/config.md)
