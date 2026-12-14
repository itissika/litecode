```node
node : retrieval-contract
status : enabled
summary : 磁盘文件与会话日志是唯一原文依据，索引命中必须回读核对，剔除回声并按证据与预算返回。
domain : workspace
x : 1224
y : 700
w : 434
h : 378
```

**背景：** 向量与倒排索引天然可能滞后，且历史会话中包含检索工具此前吐出的结果副本；若不回读原文或不做回声剔除，检索会把过期片段或自我复制的噪音当成事实返回。

**目标一句话：** 磁盘文件与会话日志是唯一原文真源，所有检索命中必须回读原文核对身份与内容，剔除活跃重复与工具回声后按证据排序并在 token 预算内返回。

**必须做到：**
- **命中必回读原文**：代码检索命中后回读工作区磁盘文件，会话检索回读会话日志库，确认目标未删除且内容一致后才作为有效证据返回。
- **硬排除活跃上下文与回声**：Agent 会话检索排除当前活跃 Surface 已可见的行（被压缩遮蔽的历史行仍可召回），并按调用关系结构化剔除过往检索输出形成的回声副本。
- **证据优先排序**：先按匹配证据层级与内容角色排序，再偏好同会话家族与较新对话；界面展示分数不覆盖核心证据排序。
- **允许滞后、严守预算**：索引更新不阻塞实时查询，滞后只允许少召回而不允许返回假证据；输出严格受 token 预算约束，只交付预算内最相关证据。

**绝对不做：**
- 跳过原文核对，直接把索引缓存中的过期片段当成当前代码或会话事实返回。
- 把检索工具此前输出过的副本再次召回当作新证据形成回声循环。
- 用界面展示分覆盖证据排序，或让索引构建阻塞实时检索请求。

**靠什么：**
- 依据：[semantic_search](crates/litecode-retrieval/src/code_search/retrieve.rs#semantic_search)、[bm25_cc_search](crates/litecode-retrieval/src/code_search/retrieve.rs#bm25_cc_search)、[execute](crates/retrieval-mcp/src/tools/code_search.rs#execute)、[result_keys](crates/retrieval-mcp/src/session_search/mod.rs#SessionTableHit)、[cmp_rank](crates/retrieval-mcp/src/session_search/ranking.rs#cmp_rank)
- 上层：[workspace](knowledge/domains/workspace.md)、[tools](knowledge/domains/tools.md)
- 相关：[engine-lifecycle](knowledge/contracts/workspace/engine-lifecycle.md)
