```node
node : knowledge
status : enabled
summary : 知识库的价值在可机械验证的稳定关系：引用是否成立只看磁盘物理状态，最终结论只认后端索引，前端只消费只读快照。
domain : knowledge
x : 1460
y : 188
w : 440
h : 420
```

**背景：** 纯散文文档会随代码演进迅速腐烂、失信；只有把知识节点与磁盘文件、代码符号建立可机械验证的关系，知识库才能成为长期可信的工程真源。

**目标一句话：** 引用有效性只看磁盘物理状态，裁决结论只认后端唯一索引，前端与工具只消费只读快照。

**必须做到：**
- **磁盘是引用权威**：节点互引、文件路径与代码符号锚点一律对照磁盘真实内容校验，不靠缓存猜测或人工口头约定。
- **后端索引是唯一真相**：Turn 提醒、`knowledge` 工具与 HTTP/WS API 全部读同一份后端索引，确保同一仓库在同一时刻只有一种答案。
- **前端只读投影**：知识图谱与浏览面板只消费后端推送的只读快照，编辑落盘后再由后端重新索引。

**绝对不做：**
- 在前端、工具层或提醒层各自另写一套解析或引用校验逻辑，制造互相打架的结论。
- 跳过磁盘核验，把已经漂移或失效的路径与符号当成有效引用保留。

**靠什么：**
- 依据：[mod.rs](crates/litecode-knowledge/src/lib.rs)、[spec_tests.rs](crates/litecode-knowledge/src/spec_tests.rs)、[cases.json](tests/fixtures/knowledge_refs/cases.json)
- 上层：[product-brief](knowledge/product-brief.md)
- 下层：[knowledge-ref-authority](knowledge/contracts/knowledge/knowledge-ref-authority.md)、[knowledge-parse](knowledge/contracts/knowledge/knowledge-parse.md)、[knowledge-index](knowledge/contracts/knowledge/knowledge-index.md)、[knowledge-ref-resolve](knowledge/contracts/knowledge/knowledge-ref-resolve.md)、[knowledge-tool](knowledge/contracts/knowledge/knowledge-tool.md)
- 相关：[knowledge-client-view](knowledge/contracts/client-ux/knowledge-client-view.md)、[tools](knowledge/domains/tools.md)

**其他补充：** 节点分层与六段书写纪律见 `knowledge/README.md`，内容本身靠人定期审阅防漂移，不做重型文本硬校验。
