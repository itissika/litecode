```node
node : platform-knobs
status : enabled
summary : 产品只暴露思考强度与上下文模式两个意图，厂商参数留在模型目录，压缩复用同一前缀保缓存命中。
domain : model-config
x : 5094
y : 1728
```

**背景：** 各家模型厂商的思考参数与上下文窗口配置五花八门，若直接暴露到产品层或在压缩时另起一套参数与前缀，既会污染业务代码，又会打断主对话前缀缓存导致费用翻倍。

**目标一句话：** 产品层只暴露思考强度与上下文模式两个意图，厂商参数映射留在模型目录，压缩请求原样复用主对话前缀与思考强度。

**必须做到：**
- **双旋钮意图抽象**：产品层只暴露思考强度（`ThinkingSpec`）与上下文模式（`ContextMode`），厂商原生参数仅在模型目录内映射，不泄漏进业务路径。
- **压缩复用前缀保缓存**：压缩请求通过 `CompactionRequestContext` 原样沿用主对话的供应商、模型、系统指令、工具定义与思考强度，确保前缀一致、缓存命中。
- **上下文模式单入口**：会话面板与 headless 均只写 `sessions.context_mode`，计费与窗口计算只读该字段；headless 经 `litecode --context-mode <standard|max>` 指定，默认 `standard`。

**绝对不做：**
- 在业务路径里硬编码厂商原生参数字符串，绕过模型目录与 `death_list_gate` 门禁。
- 为压缩请求单独切换思考强度或系统前缀，打断主对话前缀缓存。
- 为 headless 或评测另开第二套上下文模式开关。

**靠什么：**
- 依据：[ThinkingSpec](src/platform_knobs.rs#ThinkingSpec)、[ContextMode](src/platform_knobs.rs#ContextMode)、[effective_context_window](src/platform_knobs.rs#effective_context_window)、[CompactionRequestContext](src/llm/request.rs#CompactionRequestContext)、[TurnLlmBinding.compaction_context](src/runtime/llm_resolve.rs#TurnLlmBinding.compaction_context)、[death_list_gate.rs](src/types/death_list_gate.rs)
- 上层：[model-config](knowledge/domains/model-config.md)
- 相关：[agent](knowledge/domains/agent.md)、[turn-llm-binding](knowledge/contracts/agent/turn-llm-binding.md)
