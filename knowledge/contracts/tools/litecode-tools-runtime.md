```node
node : litecode-tools-runtime
status : enabled
summary : 独立二进制 litecode-tools 双模式服务跨宿主客户端，三态分离并由单源 tools.json 驱动机器级单例 engine-daemon，严守模型门禁与安全根边界。
domain : tools
```

**背景：** 代码读写、搜索、Shell、LSP、向量检索与知识库属于通用工程能力；如果把重引擎绑死在 LiteCode 主进程，或把启用意图、运行态与索引就绪混成单一开关，既无法跨宿主复用，也会引发重复推理进程与误杀他区服务。

**目标一句话：** `litecode-tools` 作为独立可执行底座以双模式（`run-code` / `direct`）服务任意宿主；启用意图、运行态与索引态严格解耦，重引擎（共享 `EmbedBroker`、`CodeSearchEngine`、`LspHub`）完整归属机器级单例 `engine-daemon`。

**必须做到：**
- **双模式同核交付**：同一二进制支持 `--mode run-code`（面向外部独立 MCP 宿主，内置 `litecode-codemode` 沙箱）与 `--mode direct`（供 LiteCode 连接池挂载），两套入口共享同一套工具实现与 schema 契约。
- **三态分离、单源配置**：全局 `~/.litecode/tools.json` + 工作区稀疏补丁 `<ws>/.litecode/tools.json` 是唯一配置真源（不再维护双写镜像）。检索走**全局总闸（AND）** `global.retrieval && (ws.retrieval ?? true)`，全局关闭立即停全区检索并终止推理 worker；LSP 走**工作区覆盖（Override）** `ws.lsp ?? global.lsp`；`lsp.auto_install` 在独立 MCP 默认关闭、由 LiteCode 宿主按连接显式开启。
- **跨宿主机器级单例共享**：所有连接的 `litecode-tools` 前端（LiteCode 或外部宿主）经 `~/.litecode/tools-engine.json` + 文件锁发现并复用同一个 `engine-daemon`（共享 1 个 High/Low 双车道 `EmbedBroker`，按工作区槽位隔离索引与 `LspHub`），空闲达 TTL 后自动退出释放内存。
- **模型严格门禁与无绕道投影**：`code_search` 在 Embedding 模型未就绪（可通过 `litecode-tools setup-model` 显式下载）或检索禁用时严格从工具面删除，不做词法降级冒充；LiteCode 进程内 `session_search` 复用同一个共享 `EmbedBroker`；LiteCode 后端直连 `engine-daemon` 投影状态与触发 `reconcile`，不绕道工作区 MCP 连接池，也不反向持有推理进程。
- **安全根与无状态多工作区隔离**：拒绝在文件系统根目录或用户主目录（`/`、`$HOME`）启动语义索引；传 `--workspace` 时固定单工作区并拒绝越权覆盖，未传 `--workspace` 时按次通过无状态 `workspace` 参数（兼容 `roots/list` 回落）与 `EnginePool` 多槽位连接并发隔离多个工作区，不维护进程级可变工作区状态。

**绝对不做：**
- 将重型引擎运行时（`ort` / `tantivy` / `usearch` / `LspHub`）回塞进 LiteCode 主进程。
- 让每个 MCP 前端各自拉起独立向量推理进程，或在模型缺失时返回陈旧/降级结果冒充语义检索。
- 在 `/` 或 `$HOME` 触发全盘语义索引。

**靠什么：**
- 依据：[CliMode](crates/litecode-tools/src/main.rs#CliMode)、[resolve_tools_config](crates/litecode-retrieval/src/tools_config.rs#resolve_tools_config)、[is_unsafe_index_root](crates/litecode-retrieval/src/tools_config.rs#is_unsafe_index_root)、[run_engine_daemon](crates/litecode-tools/src/daemon/server.rs#run_engine_daemon)、[daemon/client.rs](crates/litecode-tools/src/daemon/client.rs)、[config.rs](crates/litecode-tools/src/config.rs)、[setup_model.rs](crates/litecode-tools/src/setup_model.rs)、[mcp/server.rs](crates/litecode-tools/src/mcp/server.rs)、[get_engines](src/serve/engines_api.rs#get_engines)、[put_global_retrieval](src/serve/engines_api.rs#put_global_retrieval)
- 上层：[tools](knowledge/domains/tools.md)
- 相关：[engine-process-lifetime](knowledge/contracts/tools/engine-process-lifetime.md)、[retrieval-contract](knowledge/contracts/tools/retrieval-contract.md)、[tool-call-contract](knowledge/contracts/tools/tool-call-contract.md)、[workspace-hosting](knowledge/contracts/workspace/workspace-hosting.md)、[config](knowledge/domains/config.md)
