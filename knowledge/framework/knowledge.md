```node
node : knowledge
status : enabled
summary : 知识库的价值在可机械验证的稳定关系：引用是否成立只看磁盘物理状态，最终结论只认后端索引，前端只消费只读快照。
x : 1728
y : 504
w : 480
h : 398
domain : knowledge
```

**一句话**：知识库不是散文合集，核心价值在于可机械验证的稳定关系（节点↔节点、正文↔文件/符号）——引用有没有失效只看磁盘物理状态，裁决结论只认后端索引，前端只消费快照。

**必须做到**：
- **磁盘是引用权威**：文件路径、符号锚点与节点互引是否有效，一律对照磁盘真实内容校验，不靠缓存猜测或人工口头约定。
- **后端索引是唯一真相**：Turn 提醒、`knowledge` 工具与 HTTP/WS API 全部读同一份后端索引，保证同一仓库在同一时刻只有一种答案。
- **前端只读投影**：知识图谱与浏览面板只消费后端推送的只读快照，编辑落盘后再由后端重新索引。

**绝对不允许**：
- 在前端、工具层或提醒层各自另写一套解析或引用校验逻辑，导致同一仓库出现互相打架的结论。
- 跳过磁盘核验，把已经漂移或失效的路径/符号当成有效引用保留。

依据：契约测试 [spec_tests.rs](src/knowledge/spec_tests.rs)、用例表 [cases.json](tests/fixtures/knowledge_refs/cases.json)；实现根 [mod.rs](src/knowledge/mod.rs)、[knowledge-client-view](knowledge/contracts/client/knowledge-client-view.md)。
上层：[product-brief](knowledge/product-brief.md)。
相关：[featured-tools](knowledge/framework/featured-tools.md)。
契约展开：[knowledge-ref-authority](knowledge/contracts/knowledge/knowledge-ref-authority.md)、[knowledge-parse](knowledge/contracts/knowledge/knowledge-parse.md)、[knowledge-index](knowledge/contracts/knowledge/knowledge-index.md)、[knowledge-ref-resolve](knowledge/contracts/knowledge/knowledge-ref-resolve.md)、[knowledge-tool](knowledge/contracts/knowledge/knowledge-tool.md)。
