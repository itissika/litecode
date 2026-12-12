```node
node : engine-lifecycle
status : enabled
summary : 引擎严格分离启用意图、运行态与索引态，全局共享 embed-worker 与单工作区引擎分层管理互不越权。
domain : workspace
x : 756
y : 710
w : 416
h : 414
```

**背景：** 如果把“配置想不想开”“进程跑没跑起来”“索引好没好”混成一个布尔值，或让单个工作区直接启停全局共享的推理进程，会导致状态误判、旧索引冒充成功或误杀他区服务。

**目标一句话：** 引擎的启用意图、运行态与索引就绪三态解耦，全局共享 `embed-worker` 归 Daemon 统筹，单工作区只管理自身代码检索与 LSP 生命周期。

**必须做到：**
- **三态分离、单一真源**：配置只表达启用意图，owner 持有运行态（`Idle` / `Warming` / `Warm` / `Failed` / `Stopped`），索引就绪度由索引自身派生；显式刷新只触发启动或维护，不反向改写配置。
- **工具可见性与执行门解耦**：工具可见性由目录与 Agent 绑定决定，执行门按运行态与索引态决定等待或报错；code 检索要求引擎运行且索引可用，session 语义检索只要求共享 `embed-worker` 处于 `Warm`。
- **全局与工作区双层分面**：全局层经 Daemon 接口控制全局检索总开关与唯一共享 `embed-worker`（关闭全局开关时同步清理各挂载区 embed endpoint）；工作区层由 `.litecode/engines.json` 控制本区意图，独立管理 code-search 索引进度、LSP、LRU 休眠与卸载收口。
- **人机共享与只读投影**：同一工作区的人类界面与 Agent 消费同一份引擎状态与数据，界面只做只读投影，不反向伪造生命周期。

**绝对不做：**
- 把启用意图、运行态与索引可用压成单个布尔值，或在索引不可用时返回陈旧结果假装检索成功。
- 让单个工作区关闭、休眠或卸载时停掉全局共享 `embed-worker`，或按工作区数量线性复制推理进程。

**靠什么：**
- 依据：[EngineState](src/engines/mod.rs#EngineStatus)、[WorkspaceEngines](src/engines/mod.rs#WorkspaceEngines)、[WorkspaceEngines.clear_embed_endpoint](src/engines/mod.rs#WorkspaceEngines.clear_embed_endpoint)、[WorkspaceEngines.shutdown_workspace_at](src/engines/mod.rs#WorkspaceEngines.shutdown_workspace_at)、[CodeSearchEngine.clear_embed_endpoint](crates/litecode-retrieval/src/code_search_engine.rs#CodeSearchEngine.clear_embed_endpoint)、[WorkspaceEngines.engines_detail_view](src/engines/status_view.rs#WorkspaceEngines.engines_detail_view)、[get_engines](src/serve/engines_api.rs#get_engines)、[put_global_retrieval](src/serve/engines_api.rs#put_global_retrieval)
- 上层：[workspace](knowledge/domains/workspace.md)、[model-config](knowledge/domains/model-config.md)
- 下层：[lsp-hub-lifecycle](knowledge/contracts/workspace/lsp-hub-lifecycle.md)、[process-lifetime](knowledge/contracts/workspace/process-lifetime.md)
- 相关：[workspace-hosting](knowledge/contracts/workspace/workspace-hosting.md)、[retrieval-contract](knowledge/contracts/workspace/retrieval-contract.md)
