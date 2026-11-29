```node
node : engine-design
status : enabled
domain : ide-substrate
summary : 引擎设计理念：只托管向量检索与 LSP 等重型基础设施，全局与工作区两层解耦、人类与 agent 共用。
x : 250
y : 188
w : 344
h : 321
```

**一句话：** Engine 是独立于工具的长生命周期重型基础设施，由配置驱动，人类与 agent 共用同一实例。

**两层解耦：**

- **Global Engines（安装级）**：负责 Embedding 模型资产、共享的 `embed-worker` 推理进程，以及全局语义检索总开关（存放在 `global_db` 的 `retrieval.enabled`）。
- **Workspace Engines（工作区级）**：负责单个工作区的启用意愿（`.litecode/engines.json`）、本地索引进度与 LSP 生命周期。工作区只管理自身状态，绝不能关停或销毁全局引擎。

**边界与演进：**

- **只收重型基础设施**：需要常驻进程、索引构建或语言分析的能力才归属 Engine——当前即向量检索（稀疏词法 + 稠密语义两腿，code 与 session 两套语料各自融合、参数不互借）与 LSP。
- **轻量工具不进引擎**：`webfetch`、`websearch` 这类无状态能力只是普通工具，不属于 Engine。
- **配置与就绪分离**：配置已开启不等于引擎已就绪（configured ≠ Warm），状态以真实运行情况为准；未来新增引擎沿用同一模型。

框架展开：[config](knowledge/framework/config.md)。
契约展开：[engine-lifecycle](knowledge/contracts/workspace/engine-lifecycle.md)、[retrieval-contract](knowledge/contracts/workspace/retrieval-contract.md)。
上层：[product-brief](knowledge/product-brief.md)。
