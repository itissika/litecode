```node
node : lsp-hub-lifecycle
status : enabled
summary : LspHub 激活仅登记可运行命令、按路径懒启动语言服务，stop 清空并逐个关闭全部实例。
domain : workspace
x : 5094
y : 1620
```

**背景：** 若激活 LSP 时就批量拉起所有语言服务，或人机编辑与 Agent 工具各自持有独立 LSP 实例，不仅内存暴涨，还会导致文档状态双写与关闭后残留幽灵语言服务。

**目标一句话：** `LspHub` 激活阶段只登记可运行命令而不启动子进程，语言服务按文件请求懒启动，停止时置失活并排空关闭全部实例。

**必须做到：**
- **激活与启动分离**：`LspHub.activate` 只完成命令探测与元数据登记，不提前拉起语言服务进程；具体语言服务在首次按路径请求时懒启动。
- **与引擎状态机协同但不等价**：`LspEngine` 将 `LspHub` 生命周期映射到引擎运行态，配置存在不等于运行态已 `Warm`。
- **同区人机共享单实例**：同一工作区的人类编辑器与 Agent LSP 工具共用同一个 `LspHub` 实例，保证文档打开/同步视图一致。
- **停止彻底排空**：`LspHub.stop` 与 `LspEngine.stop` 置失活、停止空闲回收器并排空所有活跃 server，逐个执行优雅关闭。

**绝对不做：**
- 在 `activate` 阶段预启动所有已配置语言服务，或把已配置状态直接当成 `Warm`。
- 在同一工作区内为人类界面与 Agent 工具分别创建独立的 `LspHub`，导致文档双写或幽灵进程。

**靠什么：**
- 依据：[LspHub.activate](crates/litecode-lsp/src/hub.rs#LspHub.activate)、[LspHub.stop](crates/litecode-lsp/src/hub.rs#LspHub.stop)、[LspHub.shutdown_reaper](crates/litecode-lsp/src/hub.rs#LspHub.shutdown_reaper)、[LspEngine.warmup](src/engines/lsp_engine.rs#LspEngine.warmup)、[LspEngine.stop](src/engines/lsp_engine.rs#LspEngine.stop)
- 上层：[engine-lifecycle](knowledge/contracts/workspace/engine-lifecycle.md)
- 相关：[process-lifetime](knowledge/contracts/workspace/process-lifetime.md)
