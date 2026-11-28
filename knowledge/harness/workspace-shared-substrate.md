```node
node : workspace-shared-substrate
status : enabled
domain : ide-substrate
summary : 工作区基座：公共基座与工作区实例分界清晰；项目级文件/终端/搜索/Git 按工作区隔离，人类与 agent 入口分立、实例共享。
x : 252
y : 890
w : 398
h : 408
```

**主张：** 公共基座归进程，项目级基础设施归工作区实例（不归任何工具所有）；同一工作区内人类与 agent 入口分立、实例共享，跨工作区严格隔离。

- 公共基座（Daemon 唯一）：全局设置与凭据库（`global_db`）、Provider 目录、共享 Embedding 推理服务、统一鉴权与路由。
- 工作区实例（按 `WorkspaceId` 隔离）：文件（唯一安全边界与唯一 watcher、工作区级 `excludes`）、终端（每工作区独立 PTY Hub）、搜索（工作区索引视图）、LSP Hub、Git、`.litecode/sessions.db` 与工作区级跨进程独占写锁 `WorkspaceWriteLease`。
- 严禁跨区隐式全局态：授权缓存（`always` grant）、MCP 子进程池、运行路径上下文、TerminalHub、TurnGuard 与 Cancel/Quit 均不得跨工作区串台，严禁 `cwd` / `thread_local` 隐式回落。
- 入口分立、实例共享：同一工作区能力为人类与 agent 各自塑形入口，底层同一实例；卸载/关闭工作区必须执行逐工作区子进程收口。
- 进程与位置：本地采用单 Daemon 托管多工作区实例（单管多），远程 SSH 保持每工作区独立进程；工作区级跨进程独占锁简单直接保证同一目录唯一写者。

向下展开：[workspace-sandbox](knowledge/contracts/workspace/workspace-sandbox.md)、[workspace-watcher](knowledge/contracts/workspace/workspace-watcher.md)、[terminal-pty](knowledge/contracts/workspace/terminal-pty.md)。
上层：[product-brief](knowledge/product-brief.md)、[ux-design](knowledge/design/ux-design.md)。
依据：[sandbox.rs](src/workspace/sandbox.rs)、[watcher.rs](src/workspace/watcher.rs)、[workspace_lock.rs](src/session/workspace_lock.rs)、[Sandbox.resolve](src/workspace/sandbox.rs#Sandbox.resolve)、[WorkspaceWatcher.start](src/workspace/watcher.rs#WorkspaceWatcher.start)、[WorkspaceLock.acquire](src/session/workspace_lock.rs#WorkspaceLock.acquire)。
