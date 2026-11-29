```node
node : platform-knobs
status : enabled
summary : 产品只暴露思考强度与上下文模式两个意图，厂商参数留在模型目录里，压缩复用同一前缀保缓存命中。
x : 5094
y : 1728
domain : harness-core
```

**一句话：** 用户选的是「想多久、上下文多大」，不是各家厂商的底层参数；压缩请求必须复用主对话的供应商和前缀，把缓存命中率保住。

**必须做到：**

- 产品层只暴露思考强度和上下文模式两个意图，厂商原生参数只在模型目录里做映射，不泄漏进业务路径。
- 压缩请求沿用主对话的供应商、模型、指令、工具定义与思考强度，确保前缀完全一致、缓存全命中，不为摘要再付一遍 cache miss。
- 上下文模式入口唯一：会话面板和 headless 都只写 `sessions.context_mode`，meter 只读这一行；headless 通过 `litecode --context-mode <standard|max>` 指定，默认 `standard`。

**绝对不允许：**

- 在产品路径里硬写第二套厂商参数字符串，绕过模型目录契约。
- 为压缩请求单独换一套思考强度或系统前缀，把主对话缓存打断。
- 为 headless 或评测另开第二套上下文模式开关。

依据：[ThinkingSpec](src/platform_knobs.rs#ThinkingSpec)、[ContextMode](src/platform_knobs.rs#ContextMode)、[effective_context_window](src/platform_knobs.rs#effective_context_window)、[CompactionRequestContext](src/llm/request.rs#CompactionRequestContext)、[TurnLlmBinding.compaction_context](src/runtime/llm_resolve.rs#TurnLlmBinding.compaction_context)、[death_list_gate.rs](src/types/death_list_gate.rs)。
上层：[agent-harness-philosophy](knowledge/harness/agent-harness-philosophy.md)。相关：[provider-catalog](knowledge/framework/provider-catalog.md)。
