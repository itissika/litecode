```node
node : knowledge-parse
status : enabled
summary : 节点解析由 node 声明块定键与 status，文件名主干必须等于键，正文引用统一为标准 Markdown 链接。
domain : knowledge
x : 4500
y : 558
```

**背景：** 知识图谱的身份、去重与边关系全部建立在节点解析结果之上；一旦允许非法键名、非法 `status` 或文件名与声明键错位混入索引，下游引用解析与提醒都会建立在错误身份上。

**目标一句话：** 节点身份由顶部 `node` 声明块与文件名主干严格对齐确定，正文引用一律按标准 Markdown 链接提取，坏节点必须报 Error 且禁止被引用。

**必须做到：**
- **声明块定身份与元数据**：`parse_knowledge_markdown` 从文件顶部 `node` 围栏块解析键、`status`（仅 `enabled` / `disabled` / `pending`）、`summary` 与画布坐标字段，并保留未知扩展行。
- **文件名主干严格等于键**：`nodes_from_parsed` 校验键合法性与文件名主干一致性；键非法、重复、`status` 非法或文件名主干不等于键（`filename_mismatch`）一律标为 Error，坏节点不得作为合法被引用目标。
- **标准链接提取引用**：正文引用统一走标准 Markdown 链接（文件路径、`#L12-L30` 行范围、`#Store.save` 点分符号锚点），由 `extract_cites` 单一入口提取。

**绝对不做：**
- 容忍文件名主干与 `node` 键不一致的节点进入合法引用表，或静默回退非法 `status` 不报错。
- 在标准 Markdown 链接之外引入私有的自定义引用语法或第二套正文提取器。

**靠什么：**
- 依据：[parse_knowledge_markdown](crates/litecode-knowledge/src/document.rs#parse_knowledge_markdown)、[Status](crates/litecode-knowledge/src/document.rs#Status)、[nodes_from_parsed](crates/litecode-knowledge/src/corpus.rs#nodes_from_parsed)、[extract_cites](crates/litecode-knowledge/src/mentions.rs#extract_cites)、[spec_tests.rs](crates/litecode-knowledge/src/spec_tests.rs)
- 上层：[knowledge](knowledge/domains/knowledge.md)
- 相关：[knowledge-ref-authority](knowledge/contracts/knowledge/knowledge-ref-authority.md)、[knowledge-ref-resolve](knowledge/contracts/knowledge/knowledge-ref-resolve.md)
