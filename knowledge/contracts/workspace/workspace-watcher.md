```node
node : workspace-watcher
status : enabled
summary : 每工作区唯一 notify 监听所有者，排除规则在源端硬切，排除重载不等同于根热切换。
domain : workspace
x : 5094
y : 2286
```

**背景：** 如果 UI、代码索引与知识库各自创建操作系统文件监听，不仅浪费句柄，还会导致各消费方对变更事件、去抖与排除规则的理解各不相同。

**目标一句话：** 每个工作区有且仅有一个 `WorkspaceWatcher` 持有底层 `notify` 监听，源端统一去抖并硬切排除路径，消费方只做二次过滤。

**必须做到：**
- **单工作区唯一监听所有者**：由 `WorkspaceWatcher` 独占工作区的操作系统文件监听，统一合并去抖后广播给 UI、代码检索与知识库等下游消费方。
- **源端硬切排除规则**：被忽略或排除的路径在监听源端直接裁切，避免无效事件淹没下游；UI 等消费方再按自身需要做轻量二次过滤。
- **溢出与重载语义清晰**：底层事件溢出时显式触发全量重扫信号；排除清单变更触发监听重启仅刷新过滤规则，不等同于工作区根热切换。
- **随工作区卸载回收**：卸载工作区时同步丢弃 `WorkspaceWatcher` 实例，释放底层监听句柄与后台任务。

**绝对不做：**
- 在引擎、UI 路由或工具模块中私自新建第二套 `notify` 监听器。
- 把排除清单重载误实现成工作区根切换，或让消费方绕过源端排除直接订阅原始文件事件。

**靠什么：**
- 依据：[WorkspaceWatcher.start](src/workspace/watcher.rs#WorkspaceWatcher.start)、[spawn_watcher](src/workspace/watcher.rs#spawn_watcher)、[restart_watcher](src/workspace/watcher.rs#restart_watcher)、[filter_change_for_ui](src/workspace/watcher.rs#filter_change_for_ui)、[rescan_flag_and_overflow_request_full_rescan](src/workspace/watcher.rs#rescan_flag_and_overflow_request_full_rescan)
- 上层：[workspace](knowledge/domains/workspace.md)
- 相关：[workspace-hosting](knowledge/contracts/workspace/workspace-hosting.md)
