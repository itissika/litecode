```node
node : knowledge-ref-resolve
status : enabled
summary : 节点由顶部声明块与文件名严格对齐定身份，正文引用统一走标准 Markdown 链接，按固定短路顺序对照磁盘校验并由规范夹具锁定错误码。
x : 4500
y : 450
domain : knowledge
```

**背景：** 知识图谱的身份、引用关系和校验结论都依赖同一套解析与裁决规则；如果允许坏节点混入、私造引用语法或校验优先级漂移，前端徽标、Agent 提醒和检查工具就会彼此打架。

**目标一句话：** 节点身份由声明块与文件名严格对齐确定，正文引用统一用标准 Markdown 链接，对照磁盘按固定阶段顺序短路裁决，一引用只出一个状态且由规范测试锁定。

**必须做到：**
- **声明块与文件名严格对齐**：顶部 `node` 声明块决定节点键、状态（仅允许 `enabled` / `disabled` / `pending`）、摘要与画布元数据，且文件名主干必须等于节点键；键非法、重复、状态非法或文件名不匹配一律报 Error，坏节点禁止被引用。
- **标准链接提取与节点折叠**：正文引用统一走标准 Markdown 链接（文件路径、行范围与点分符号锚点），不造私有语法；指向知识根下的裸路径 `.md` 时，命中合法节点折为节点关系，命中坏节点或缺失目标报悬空关系，无声明块的普通文档回落为普通文件引用。
- **按固定顺序短路裁决与归并**：对照磁盘真实内容依次检查路径与符号链接越界、文件可读性、符号或行范围以及行号越界，命中首个失败即停并返回固定错误码；同一节点内重复引用按严重度（Error > Warning > OK）归并为唯一结论。
- **规范夹具锁定全入口一致**：完整解析顺序、错误码矩阵与全入口一致结论由规范夹具和测试持续守门，任何改动不得破坏既有契约用例。

**绝对不做：**
- 容忍文件名与声明键不一致或非法状态的坏节点进入合法引用表，或在标准 Markdown 链接之外引入第二套引用语法。
- 随意调整路径、可读性、符号与越界的校验优先级，或为同一条引用吐出相互矛盾的状态结论。

**靠什么：**
- 依据：[parse_knowledge_markdown](crates/litecode-knowledge/src/document.rs#parse_knowledge_markdown)、[Status](crates/litecode-knowledge/src/document.rs#Status)、[nodes_from_parsed](crates/litecode-knowledge/src/corpus.rs#nodes_from_parsed)、[extract_cites](crates/litecode-knowledge/src/mentions.rs#extract_cites)、[resolve](crates/litecode-knowledge/src/validate.rs#resolve)、[validate_with](crates/litecode-knowledge/src/validate.rs#validate_with)、[lookup](crates/litecode-knowledge/src/fsref.rs#lookup)、[read_text](crates/litecode-knowledge/src/fsref.rs#read_text)、[compute_once](crates/litecode-knowledge/src/index.rs#compute_once)、[resolution_follows_the_spec](crates/litecode-knowledge/src/spec_tests.rs#resolution_follows_the_spec)、[cases.json](tests/fixtures/knowledge_refs/cases.json)
- 上层：[knowledge](knowledge/domains/knowledge.md)
- 相关：[knowledge-index](knowledge/contracts/knowledge/knowledge-index.md)、[knowledge-tool](knowledge/contracts/knowledge/knowledge-tool.md)
