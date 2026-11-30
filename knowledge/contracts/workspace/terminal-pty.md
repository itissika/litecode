```node
node : terminal-pty
status : enabled
summary : 全仓唯一 PTY 基座归 src/terminal，TerminalHub 按工作区聚合会话，关闭与卸载彻底回收进程树。
domain : workspace
x : 5094
y : 2070
```

**背景：** 若桌面端、前端与后端各自引入 PTY 库，或终端与后台命令在会话断开、工作区卸载时不回收进程树，会出现两套终端语义、句柄挂死与孤儿进程泄漏。

**目标一句话：** 全仓只允许 `src/terminal` 存在唯一一套 PTY 基座，每个工作区由独立的 `TerminalHub` 聚合人机共享会话，销毁与卸载必须彻底回收子进程与后台作业。

**必须做到：**
- **唯一 PTY 实现基座**：所有交互式 PTY 能力收口于 `src/terminal` 下的 `PtySession` 与 `TerminalHub`，由死亡清单测试锁定全仓与前后端依赖不出现第二套 PTY 实现。
- **人机分入口、同区共享实例**：同一工作区的人类终端 UI 与 Agent 命令/后台作业复用该工作区实例的 `TerminalHub` 与 `AgentJobRegistry`，跨工作区严格隔离。
- **会话与卸载彻底回收**：`PtySession` 销毁或主动 `kill` 必须终止进程组并回收 reader 线程；工作区卸载调用 `TerminalHub.shutdown_all` 同步关闭所有终端会话并联动 `AgentJobRegistry.shutdown_all` 清理后台作业进程树。

**绝对不做：**
- 在 `desktop/`、`web/` 引入 `node-pty`，或在 `src/terminal` 之外调用 `portable_pty`、ConPTY 或 winpty 符号。
- 在终端关闭、连接断开或工作区卸载时遗留存活子进程、reader 线程或未清理的后台作业。

**靠什么：**
- 依据：[TerminalHub](src/terminal/mod.rs#TerminalHub)、[TerminalHub.shutdown_all](src/terminal/mod.rs#TerminalHub.shutdown_all)、[AgentJobRegistry.shutdown_all](src/terminal/agent_jobs.rs#AgentJobRegistry.shutdown_all)、[PtySession.spawn_interactive](src/terminal/pty.rs#PtySession.spawn_interactive)、[PtySession.Drop](src/terminal/pty.rs#PtySession.Drop)、[death_list_src_pty_symbols_only_in_terminal_module](tests/terminal_bypass_death_list.rs#death_list_src_pty_symbols_only_in_terminal_module)、[death_list_no_node_pty_in_desktop_or_web_package_json](tests/terminal_bypass_death_list.rs#death_list_no_node_pty_in_desktop_or_web_package_json)
- 上层：[workspace](knowledge/domains/workspace.md)
- 相关：[workspace-hosting](knowledge/contracts/workspace/workspace-hosting.md)、[process-lifetime](knowledge/contracts/workspace/process-lifetime.md)
