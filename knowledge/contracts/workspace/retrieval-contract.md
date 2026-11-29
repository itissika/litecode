```node
node : retrieval-contract
status : enabled
domain : ide-substrate
summary : 检索以磁盘文件与会话日志为原文依据，索引命中后必须回读原文核对，剔除回声并按证据排序。
x : 1224
y : 700
w : 434
h : 378
```

**一句话：** 检索只是帮你找回已经发生过的证据——磁盘文件和会话日志才是原文，索引和向量随时可重建，命中后必须回读原文核对，绝不拿复制品当原件。

**必须做到：**

- 索引命中后必须回读原文核对：代码检索回读工作区磁盘文件，会话检索回读会话日志库，确认身份未删、内容一致后才作为有效证据返回。
- 硬排除活跃上下文与工具回声：agent 检索会排除当前活跃会话 Surface 里已经能直接看到的行（被压缩遮蔽的旧行仍可召回）；对之前检索工具吐出来的「回声」副本按调用关系结构化剔除，只保留原始调用意图。
- 排序先看证据再看偏好：先按匹配证据与消息角色排，再偏好调用者所在会话家族与较新的对话；界面展示分数不参与排序。
- 允许索引滞后，但绝不返回假证据：索引更新不阻塞查询，滞后最多导致少召回，已经删除或被剔除的行不能再作为有效证据出现。
- 输出严格受 token 预算约束，只提供预算内最相关的证据视图，不承诺穷尽全量历史。

**绝对不允许：**

- 跳过原文核对，直接把索引缓存里的过期片段当当前代码或会话事实返回。
- 把检索工具输出过的复制品再次召回当新证据（形成回声循环）。
- 用界面展示分数覆盖核心证据排序，或让索引构建阻塞实时查询。

上层：[featured-tools](knowledge/framework/featured-tools.md)、[engine-design](knowledge/design/engine-design.md)。
依据：[retrieve.rs](src/engines/code_search/retrieve.rs)、[code_search.rs](src/tools/code_search.rs)、[echo.rs](src/engines/session_search/echo.rs)、[ranking.rs](src/engines/session_search/ranking.rs)。
