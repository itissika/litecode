```node
node : knowledge-index
status : enabled
summary : 常驻索引按工作区单实例运行，提供可订阅快照，所有读入口共享同一 Content。
domain : knowledge
x : 5364
y : 1170
```

**背景：** 如果 HTTP API、Turn 提醒、`knowledge` 工具与符号查询各自扫描磁盘并独立计算结果，不仅重复消耗 I/O，还会因时序差和口径漂移让同一工作区出现互相打架的结论。

**目标一句话：** 每个工作区最多注册一份常驻 `KnowledgeIndex`，所有读入口统一消费同一份解析与校验产物 `Content`，索引本身始终是可重建派生物。

**必须做到：**
- **每工作区单常驻实例**：经 `start` 按规范化工作区路径幂等注册并启动后台 worker，卸载时经 `unregister` 停止并清理，不泄露孤儿线程。
- **多入口共享同一 `Content`**：`KnowledgeIndex.snapshot` 提供非阻塞最新快照与变更订阅，`fresh_content` 为写后即读场景同步刷新，`turn_note` 在有界等待后读取快照，`Engine.query_symbols` 复用同一引擎结果。
- **增量通知且随时可全量重建**：通过 `notify_paths` 仅对命中知识根或被引用路径的变更入队重算，事件滞后时退化为全量刷新；无常驻索引的 CLI/测试场景经 `compute_once` 走完全同一套计算管线。

**绝对不做：**
- 在 API、Turn 提醒或工具层各自拼装第二套索引或缓存计算逻辑。
- 把内存索引当作真源持久化，忽略磁盘上的 `knowledge/` 与被引用源码文件。

**靠什么：**
- 依据：[start](crates/litecode-knowledge/src/index.rs#start)、[KnowledgeIndex.snapshot](crates/litecode-knowledge/src/index.rs#KnowledgeIndex.snapshot)、[fresh_content](crates/litecode-knowledge/src/index.rs#fresh_content)、[turn_note](crates/litecode-knowledge/src/index.rs#turn_note)、[Engine.query_symbols](crates/litecode-knowledge/src/index.rs#Engine.query_symbols)
- 上层：[knowledge](knowledge/domains/knowledge.md)
- 相关：[knowledge-ref-authority](knowledge/contracts/knowledge/knowledge-ref-authority.md)、[knowledge-tool](knowledge/contracts/knowledge/knowledge-tool.md)
