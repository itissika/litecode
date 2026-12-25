```node
node : agent
status : enabled
summary : Agent 域设计要求：极薄固定主循环、唯一代码执行工具面、能力由 Context 与 Tool 双支柱注入，派生执行边界清晰。
x : 34
y : 188
w : 440
h : 460
domain : agent
```

**背景：** 如果把业务逻辑直接写死在 Agent 主循环里，系统很快会僵化失控；如果原生工具调用形态分散膨胀，模型会被冗长声明拖垮上下文与 token 效率。

**目标一句话：** 主循环极薄且结构固定，模型只通过唯一的代码执行界面调用工具，所有能力由上下文与工具双支柱注入。

**必须做到：**
- **唯一代码执行工具面**：模型只写代码，工具表现为代码中的可调用能力；默认只暴露这一套原生交互形态，绝不并行维护第二套原生工具协议。
- **主循环极薄固定、双支柱注入**：主循环只负责核心回合编排与清晰的终止控制，所有业务能力一律通过“模型看到什么（上下文）”与“模型能做什么（工具）”注入，不侵入循环本身。
- **回合内稳定、回合间自由切换**：单个回合执行期内保持模型与依赖绑定稳定；回合边界外允许自由切换任意供应商与模型，不破坏会话连续性。
- **派生执行边界清晰**：子代理作为独立完整会话运行且不嵌套；后台异步推进复用同一会话与工具底座，不另起炉灶。

**绝对不做：**
- 为了承载具体业务功能去改动主循环控制流，或新开第二套原生工具调用形态。
- 绕过上下文与工具管线做隐形提示词注入或旁路调用。

**靠什么：**
- 依据：[core.rs](src/agent/core.rs)、[deps.rs](src/agent/deps.rs)、[assemble_projected_tools](src/tool/registry.rs#assemble_projected_tools)、[TurnLlmBinding](src/runtime/llm_resolve.rs#TurnLlmBinding)、[ThinkingTier](src/platform_knobs.rs#ThinkingTier)
- 上层：[product-brief](knowledge/product-brief.md)
- 下层：[turn-lifecycle](knowledge/contracts/agent/turn-lifecycle.md)、[turn-llm-binding](knowledge/contracts/agent/turn-llm-binding.md)、[subagent-lifecycle](knowledge/contracts/agent/subagent-lifecycle.md)、[bot](knowledge/contracts/agent/bot.md)、[acp-backends](knowledge/contracts/agent/acp-backends.md)
- 相关：[session-context](knowledge/domains/session-context.md)、[tools](knowledge/domains/tools.md)、[llm](knowledge/domains/llm.md)、[config](knowledge/domains/config.md)
