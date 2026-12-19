```node
node : terminal-pty
status : enabled
summary : 全仓唯一 PTY 基座收口在后端 terminal 模块，按工作区隔离管理交互终端，关闭与卸载时连同后台命令进程树彻底回收。
x : 5094
y : 2070
domain : workspace
```

**背景：** 如果桌面端、前端和后端各自引入 PTY 库，或者在终端关闭、工作区卸载时不回收进程树，很快就会出现两套终端语义、句柄挂死和孤儿进程泄漏。

**目标一句话：** 全仓只允许后端保留唯一一套 PTY 基座，按工作区隔离托管交互终端，关闭终端与卸载工作区时必须彻底回收全部子进程与后台命令进程树。

**必须做到：**
- **全仓唯一 PTY 实现**：所有交互式终端能力统一收口在后端 `src/terminal`，通过门禁测试锁死桌面端、前端与其余后端模块绝不引入第二套 PTY 实现。
- **按工作区隔离托管**：每个工作区独立持有自己的交互终端管理实例，Agent 的后台命令作业由该工作区挂载的独立工具运行时托管，跨工作区严格隔离、互不干扰。
- **关闭与卸载彻底回收**：单个终端销毁或主动终止时必须结束整个进程组并回收读取线程；工作区卸载时同步关闭该区全部交互终端，并随工具运行时停止一并清理后台命令进程树。

**绝对不做：**
- 在桌面端或前端引入 `node-pty`，或在 `src/terminal` 之外直接调用底层 PTY 接口。
- 在终端关闭、连接断开或工作区卸载后留下存活子进程、读取线程或未清理的后台作业。

**靠什么：**
- 依据：[TerminalHub](src/terminal/mod.rs#TerminalHub)、[TerminalHub.shutdown_all](src/terminal/mod.rs#TerminalHub.shutdown_all)、[JobRegistry.kill_all](crates/litecode-tools/src/jobs.rs#JobRegistry.kill_all)、[PtySession.spawn_interactive](src/terminal/pty.rs#PtySession.spawn_interactive)、[PtySession.Drop](src/terminal/pty.rs#PtySession.Drop)、[death_list_src_pty_symbols_only_in_terminal_module](tests/terminal_bypass_death_list.rs#death_list_src_pty_symbols_only_in_terminal_module)、[death_list_no_node_pty_in_desktop_or_web_package_json](tests/terminal_bypass_death_list.rs#death_list_no_node_pty_in_desktop_or_web_package_json)
- 上层：[workspace](knowledge/domains/workspace.md)
- 相关：[workspace-hosting](knowledge/contracts/workspace/workspace-hosting.md)、[engine-process-lifetime](knowledge/contracts/tools/engine-process-lifetime.md)
