```node
node : engine-process-lifetime
status : enabled
summary : LspHub 激活仅登记命令、按路径懒启动并同区共享单实例；全部引擎子进程绑定宿主寿命，停机或异常退出零残留。
domain : tools
```

**背景：** 若激活 LSP 时就批量拉起所有语言服务、为人机编辑与 Agent 各自建实例，或引擎子进程未绑定宿主寿命与优雅收口，不仅会内存暴涨和文档双写，还会在停机或宿主崩溃后残留长期占内存的僵尸进程。

**目标一句话：** `LspHub` 激活只登记命令、按路径懒启动并同区共享单实例；所有引擎子进程启动即绑定宿主寿命，正常停止与宿主异常退出后都不得残留任何 worker 或语言服务。

**必须做到：**
- **LSP 激活与启动分离**：`LspHub.activate` 只完成命令探测与元数据登记，不提前拉起语言服务进程；具体语言服务在首次按路径请求时懒启动，配置开启不等于运行态已有活跃进程。
- **同区人机与跨宿主共享单实例**：`engine-daemon` 为每个工作区槽位托管唯一 `LspHub`，同一工作区的人类编辑器、LiteCode 内置 Agent 与外部独立 MCP 前端共享同一实例，保证文档视图一致。
- **子进程启动即绑定宿主寿命**：code-search worker 与语言服务在 spawn 前后经 `configure_parent_death` 与 `bind_child_to_parent` 绑定宿主（Windows 靠 kill-on-close Job，Unix 靠父死信号与 stdin EOF）。
- **优雅停止彻底排空与崩溃兜底**：关闭工作区 LSP、引擎 `stop` / `stop_all` 或 `engine-daemon` 停机时，经 `LspHub.stop` 与 `CodeSearchEngine.stop` 置失活、停回收器、排空并等待所有子进程退出（预热中途取消亦不得留僵尸）；宿主重启时通过 `sweep_orphan_lsp_processes` 清扫异常退出遗留的孤儿语言服务。

**绝对不做：**
- 在 `activate` 阶段预启动所有已配置语言服务，或把已配置状态直接当成运行就绪。
- 在同一工作区内为人类界面与 Agent 工具分别创建独立 `LspHub`。
- 启动引擎子进程却不绑定宿主寿命，或在标记为 `Stopped` 后仍残留存活的 worker 或语言服务。

**靠什么：**
- 依据：[LspHub.activate](crates/litecode-lsp/src/hub.rs#LspHub.activate)、[LspHub.stop](crates/litecode-lsp/src/hub.rs#LspHub.stop)、[LspHub.shutdown_reaper](crates/litecode-lsp/src/hub.rs#LspHub.shutdown_reaper)、[configure_parent_death](src/proc_lifetime.rs#configure_parent_death)、[bind_child_to_parent](src/proc_lifetime.rs#bind_child_to_parent)、[sweep_orphan_lsp_processes](src/proc_lifetime.rs#sweep_orphan_lsp_processes)、[daemon/server.rs](crates/litecode-tools/src/daemon/server.rs)、[CodeSearchEngine.stop](crates/litecode-retrieval/src/code_search_engine.rs#CodeSearchEngine.stop)
- 上层：[tools](knowledge/domains/tools.md)
- 相关：[litecode-tools-runtime](knowledge/contracts/tools/litecode-tools-runtime.md)、[terminal-pty](knowledge/contracts/workspace/terminal-pty.md)
