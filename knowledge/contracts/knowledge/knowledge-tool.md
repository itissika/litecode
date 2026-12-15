```node
node : knowledge-tool
status : enabled
summary : knowledge 工具家族读走统一索引、写落盘后触发刷新，路径口径与工作区工具保持一致。
x : 5094
y : 1170
domain : knowledge
```

**背景：** Agent 在原生代码模式下经扁平挂载的 `tools.knowledge_*`（`knowledge_list` / `knowledge_check` / `knowledge_refs` / `knowledge_create`）检索、校验与创建知识节点；若工具层另写一套引用判定或使用不同的路径口径，就会与后端索引和其余工作区工具脱节。

**目标一句话：** `knowledge` 工具家族一律复用统一索引与状态码，写操作经工作区服务落盘并触发索引刷新，输出路径统一为相对工作区根路径。

**必须做到：**
- **读操作复用同一索引与状态码**：`knowledge_list`、`knowledge_check` 与 `knowledge_refs` 的问题列表统一经 `fresh_content` 读取，与常驻索引保持同一错误码与裁决结论。
- **统一过滤与扁平表格输出**：`knowledge_list` 与 `knowledge_check` 支持全量、单/多 `folders` 与单/多 `nodes` 并集过滤，输出扁平标量行以直接适配结构化表格渲染；过滤目标部分缺失时经 `missing_folders`/`missing_nodes` 软返回不炸批；`knowledge_refs` 节点不存在时以 `found: false` 软返回；`knowledge_check` 可通过 `include_graph_audit` 附加引用关系审计（`label_symbol_mismatch`、`orphan_node`），且规则下沉共享库。
- **路径口径对齐工作区工具**：返回的所有 `path` 与 `folder` 均经 `root::join` 规范为相对工作区根路径；入参 `folder` / `folders` 同时兼容工作区相对路径与知识根子目录名。
- **写操作落盘并驱动刷新**：`knowledge_create` 持知识根写锁，经工作区服务写入初始 `pending` 节点并由变更总线经 `KnowledgeIndex.notify_paths` 刷新索引。

**绝对不做：**
- 在工具实现内部另写一套引用有效性判定或独立状态码表。
- 绕过工作区写服务直接裸写磁盘，或直接创建绕过审校流程的 `enabled` 节点。

**靠什么：**
- 依据：[run_list](crates/litecode-tools/src/tools/knowledge.rs#run_list)、[run_check](crates/litecode-tools/src/tools/knowledge.rs#run_check)、[run_refs](crates/litecode-tools/src/tools/knowledge.rs#run_refs)、[run_create](crates/litecode-tools/src/tools/knowledge.rs#run_create)、[audit_references](crates/litecode-knowledge/src/ref_audit.rs#audit_references)、[KnowledgeIndex.notify_paths](crates/litecode-knowledge/src/index.rs#KnowledgeIndex.notify_paths)
- 上层：[knowledge](knowledge/domains/knowledge.md)
- 相关：[tools](knowledge/domains/tools.md)、[knowledge-index](knowledge/contracts/knowledge/knowledge-index.md)
