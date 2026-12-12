```node
node : knowledge-ref-resolve
status : enabled
summary : 引用解析按固定顺序判定：节点折叠→路径→可读→符号或行范围→越界，一引用一状态且错误码锁定。
domain : knowledge
x : 4500
y : 450
```

**背景：** 一条引用可能同时触发多种错误（例如路径越界且符号缺失）；如果解析顺序或错误码发生漂移，前端徽标、Turn 提醒与 `knowledge.check` 输出就会彼此对不齐。

**目标一句话：** 每条引用严格按固定阶段顺序校验并只取首个失败状态，节点折叠规则与状态码表由规范测试锁定。

**必须做到：**
- **知识根裸路径先做节点折叠**：对知识根下的裸路径 `.md`，命中合法节点折为 `node` 关系，命中坏节点或缺失目标报 `dangling_relation`，无 `node` 声明块的普通文档回落为普通文件引用。
- **按固定顺序短路裁决**：通过 `lookup` 与 `read_text` 依次检查路径与符号链接越界、文件可读性、点分符号锚点或带 `L` 行范围、行号越界，命中首个失败条件即返回固定错误码。
- **同 `ref_key` 按严重度归并**：`resolve` 与 `validate_with` 对单节点内重复出现的相同 `ref_key` 按严重度（Error > Warning > OK）保留最高级结果，保证一引用一状态。
- **测试锁定状态码表**：完整解析顺序与错误码矩阵由 `resolution_follows_the_spec` 对照 `cases.json` 持续守门。

**绝对不做：**
- 随意调整路径、可读性、符号/行范围与越界的校验优先级，或新增未纳入规范测试的临时错误码。
- 为同一条引用同时吐出多条相互矛盾的状态结论。

**靠什么：**
- 依据：[resolve](crates/litecode-knowledge/src/validate.rs#resolve)、[validate_with](crates/litecode-knowledge/src/validate.rs#validate_with)、[lookup](crates/litecode-knowledge/src/fsref.rs#lookup)、[read_text](crates/litecode-knowledge/src/fsref.rs#read_text)、[resolution_follows_the_spec](crates/litecode-knowledge/src/spec_tests.rs#resolution_follows_the_spec)
- 上层：[knowledge](knowledge/domains/knowledge.md)
- 相关：[knowledge-ref-authority](knowledge/contracts/knowledge/knowledge-ref-authority.md)、[knowledge-parse](knowledge/contracts/knowledge/knowledge-parse.md)
