```node
node : knowledge-client-view
status : enabled
summary : 知识库真相在磁盘并经后端索引裁决，前端只做展示与即时预览，不自行判断引用对错。
domain : client-ux
x : 5832
y : 414
```

**背景：** 如果前端在打开知识面板时自行扫描文件树或符号接口去判定引用真假，不仅会拖垮打开时延，还会与后端索引产生两套互相冲突的裁决结果。

**目标一句话：** 知识节点是否存在、引用是否有效一律以后端索引快照为唯一裁决，前端只负责只读渲染与编辑期即时预览。

**必须做到：**
- **按后端快照驱动状态**：通过 `GET /api/workspace/knowledge` 拉取完整快照，监听 `knowledge/changed` 接收版本更新，版本不连续时整份重拉替换。
- **编辑写入走标准链接**：`@` 补全只提供文件、目录与合法节点，`#` 补全只提供符号定位，落盘内容统一为标准 Markdown 链接。
- **本地解析严守边界**：前端本地解析仅用于打字期即时预览（≤16ms）与语法级 `ref_key` 对齐，不替代后端状态裁决。

**绝对不做：**
- 在前端自行调用 `/tree`、`/file`、`/symbol-refs` 拼凑引用真假，制造第二真相或拖慢面板打开。
- 在只读打开或浏览知识面板时触发任何写盘操作。
- 绕过后端快照自判磁盘物理状态。

**靠什么：**
- 依据：[fetchKnowledgeSnapshot](web/src/api/knowledge.ts#fetchKnowledgeSnapshot)、[acceptsKnowledgeVersion](web/src/lib/knowledge/snapshot.ts#acceptsKnowledgeVersion)、[pullSnapshot](web/src/stores/knowledgeStore.ts#pullSnapshot)
- 上层：[client-ux](knowledge/domains/client-ux.md)
- 相关：[client-projection](knowledge/contracts/client-ux/client-projection.md)、[knowledge-ref-authority](knowledge/contracts/knowledge/knowledge-ref-authority.md)
