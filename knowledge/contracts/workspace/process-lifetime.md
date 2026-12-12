```node
node : process-lifetime
status : enabled
summary : 引擎子进程寿命严格绑定宿主，Stopped 或宿主异常退出后不得残留 worker 或语言服务。
domain : workspace
x : 5094
y : 1836
```

**背景：** 代码检索 worker 与语言服务都是独立子进程；如果未绑定宿主寿命或优雅停止遗漏收口，在工作区卸载、引擎停机或宿主崩溃后会留下长期占内存的僵尸进程。

**目标一句话：** 所有引擎子进程启动时必须绑定宿主寿命，正常停止与宿主异常退出后都不得残留任何 worker 或语言服务进程。

**必须做到：**
- **启动即绑定宿主寿命**：code-search worker 与语言服务在 spawn 前后经 `configure_parent_death` 与 `bind_child_to_parent` 绑定宿主（Windows 靠 kill-on-close Job，Unix 靠父死信号与 stdin EOF）。
- **优雅停止彻底归零**：调用引擎 `stop` 或 `stop_all` 进入 `Stopped` 状态时必须终止并等待对应子进程退出，且在预热中途取消也不得留下僵尸 worker。
- **异常崩溃兜底清扫**：宿主重启时通过 `sweep_orphan_lsp_processes` 清扫异常退出遗留的孤儿语言服务进程。

**绝对不做：**
- 启动引擎子进程却不绑定宿主寿命，放任其在宿主退出后继续后台存活。
- 将引擎标记为 `Stopped` 时仍留有存活的 worker 或语言服务实体。

**靠什么：**
- 依据：[configure_parent_death](src/proc_lifetime.rs#configure_parent_death)、[bind_child_to_parent](src/proc_lifetime.rs#bind_child_to_parent)、[sweep_orphan_lsp_processes](src/proc_lifetime.rs#sweep_orphan_lsp_processes)、[WorkspaceEngines.stop_all](src/engines/mod.rs#WorkspaceEngines.stop_all)、[CodeSearchEngine.stop](crates/litecode-retrieval/src/code_search_engine.rs#CodeSearchEngine.stop)、[stop_during_warmup_leaves_no_zombie_worker](tests/optional_code_search.rs#stop_during_warmup_leaves_no_zombie_worker)
- 上层：[engine-lifecycle](knowledge/contracts/workspace/engine-lifecycle.md)
- 相关：[lsp-hub-lifecycle](knowledge/contracts/workspace/lsp-hub-lifecycle.md)、[terminal-pty](knowledge/contracts/workspace/terminal-pty.md)
