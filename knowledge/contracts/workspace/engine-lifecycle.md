```node
node : engine-lifecycle
status : enabled
summary : 引擎严格分离启用意图、运行态与索引态，由独立 `litecode-tools engine-daemon` 单例统筹跨宿主共享 `EmbedBroker` 与单工作区检索/LSP。
domain : workspace
x : 756
y : 710
w : 416
h : 414
```

**背景：** 如果把“配置想不想开”“进程跑没跑起来”“索引好没好”混成一个布尔值，或让单个工作区直接启停全局共享的推理进程，会导致状态误判、旧索引冒充成功或误杀他区服务。

**目标一句话：** 引擎的启用意图、运行态与索引就绪三态解耦，重引擎（共享 `EmbedBroker`、`CodeSearchEngine`、`LspHub`）完整归属独立 `litecode-tools engine-daemon` 机器级单例，LiteCode 内核仅作为标准 MCP 消费者与配置写端。

**必须做到：**
- **三态分离、单一真源**：配置真源为全局 `~/.litecode/tools.json` + 工作区稀疏补丁 `<ws>/.litecode/tools.json`（由 `litecode-retrieval::tools_config` 统一求值，不再维护 `.litecode/engines.json` 等双写镜像）。检索引擎走**全局总闸（AND）** `global.retrieval && (ws.retrieval ?? true)`，全局关闭立即停全区检索并终止 `embed-worker`；LSP 走**工作区稀疏覆盖（Override）** `ws.lsp ?? global.lsp`，单开关按文件懒启动；`lsp.auto_install` 独立 MCP 默认关闭、LiteCode 宿主通过连接能力声明默认开启。
- **跨宿主单实例共享**：无论同时连接多少 `litecode-tools` MCP 前端（来自 LiteCode 或外部 Claude Code / Codex / Cursor），全机通过 `~/.litecode/tools-engine.json` + 文件锁发现并复用同一个 `litecode-tools engine-daemon`（含 1 个共享 High/Low 双车道 `EmbedBroker` 与按工作区隔离的 `CodeSearchEngine`/`LspHub`），空闲达 TTL 后自动退出释放内存。
- **模型严格门禁与无降级**：`code_search` 在 Embedding 模型未就绪（`~/.litecode/models/` 缺失且可通过 `litecode-tools setup-model` 显式下载）或检索禁用时，严格从 `tools/list` 与 `run_code` SDK 中删除，不维护词法降级分支；LiteCode 进程内 `session_search` 读取 `~/.litecode/tools-engine.json` 复用同一个共享 `EmbedBroker`。
- **人机共享与无绕道投影**：同一工作区的人类界面与 Agent 消费同一份引擎状态与数据；LiteCode 后端直接读取 `tools.json`、本地探针 `probe_embedding_model()`，并通过轻量只读客户端直连已运行的 `engine-daemon`（`daemon/status` / `engine/status` / `reconcile`），绝不绕道某个工作区的 MCP 连接池，也不反向持有推理进程。

**绝对不做：**
- 在 LiteCode 主进程中重新塞入 `ort` / `tantivy` / `usearch` / `EngineManager` / `WorkspaceEngines` 等重引擎运行时。
- 让每个 MCP 前端各自拉起一份独立向量推理进程，或在模型缺失时返回陈旧/降级结果冒充语义检索。

**靠什么：**
- 依据：[daemon/server.rs](crates/litecode-tools/src/daemon/server.rs)、[daemon/client.rs](crates/litecode-tools/src/daemon/client.rs)、[config.rs](crates/litecode-tools/src/config.rs)、[setup_model.rs](crates/litecode-tools/src/setup_model.rs)、[mcp/server.rs](crates/litecode-tools/src/mcp/server.rs)、[get_engines](src/serve/engines_api.rs#get_engines)、[put_global_retrieval](src/serve/engines_api.rs#put_global_retrieval)
- 上层：[workspace](knowledge/domains/workspace.md)、[model-config](knowledge/domains/model-config.md)
- 下层：[lsp-hub-lifecycle](knowledge/contracts/workspace/lsp-hub-lifecycle.md)、[process-lifetime](knowledge/contracts/workspace/process-lifetime.md)
- 相关：[workspace-hosting](knowledge/contracts/workspace/workspace-hosting.md)、[retrieval-contract](knowledge/contracts/workspace/retrieval-contract.md)
