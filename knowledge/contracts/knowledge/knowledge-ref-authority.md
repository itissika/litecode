```node
node : knowledge-ref-authority
status : enabled
summary : 引用权威总不变量：磁盘物理状态为唯一依据，后端索引为唯一真相，前端只消费只读快照。
domain : knowledge
x : 5598
y : 414
```

**背景：** 知识库同时服务于后端校验、Turn 提醒、`knowledge` 工具与前端图谱面板；如果没有统一的权威边界，各端很容易对同一条引用给出相互矛盾的有效性判断。

**目标一句话：** 一条引用是否成立只看工作区磁盘物理状态，同一份磁盘状态在所有后端入口必须给出完全一致的结论，前端绝不自判。

**必须做到：**
- **磁盘物理状态唯一作数**：节点存在性、文件可读性、符号锚点与行范围一律以工作区磁盘上的真实文件为准，不依赖缓存猜测或历史记录。
- **全入口同结论**：在同一份磁盘状态下，常驻索引、一次性计算 `compute_once`、Turn 提醒、`knowledge` 工具与 HTTP/WS API 必须产出完全一致的状态与错误码。
- **前端纯消费只读快照**：前端仅渲染后端下发的索引快照与状态徽标，落盘修改后由后端重新索引并回推结果。
- **规范夹具锁定契约**：引用权威与状态码矩阵由 `cases.json` 与 `spec_tests.rs` 共同锁定，任何解析或索引改动不得破坏既有契约用例。

**绝对不做：**
- 在前端、工具层或提醒层另写一套独立的磁盘扫描或引用真假判断逻辑。
- 跳过磁盘核验，把已失效或漂移的路径与符号继续当作有效引用放行。

**靠什么：**
- 依据：[compute_once](crates/litecode-knowledge/src/index.rs#compute_once)、[spec_tests.rs](crates/litecode-knowledge/src/spec_tests.rs)、[cases.json](tests/fixtures/knowledge_refs/cases.json)
- 上层：[knowledge](knowledge/domains/knowledge.md)
- 相关：[knowledge-client-view](knowledge/contracts/client-ux/knowledge-client-view.md)、[knowledge-index](knowledge/contracts/knowledge/knowledge-index.md)、[knowledge-ref-resolve](knowledge/contracts/knowledge/knowledge-ref-resolve.md)
