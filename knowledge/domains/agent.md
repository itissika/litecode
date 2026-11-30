```node
node : agent
status : enabled
summary : Agent 域架构总览：固定极薄主循环 + 唯一 run_code 原生工具面 + Turn 内锁死/Turn 间自由切 + Eval 驱动 tool/ctx 持续进化。
domain : agent
x : 34
y : 188
w : 440
h : 460
```

**背景：** 业务逻辑如果直接写死在 Agent 主循环里，系统很快会僵化失控；工具调用形态如果不收敛，模型会被冗长 schema 拖垮 token 效率。

**目标一句话：** 主循环极薄固定，模型只经唯一原生 `run_code` 调工具，能力由 Context 与 Tool 双支柱注入并持续基于 Eval 进化。

**必须做到：**
- **唯一 `run_code` 原生工具面**：模型只写代码，工具就是代码里的函数；默认面只暴露 `run_code`，绝不开第二套原生工具调用形态。
- **主循环固定、双支柱注入**：循环只编排「检查取消与步数 → 组装视图 → 调用模型 → 执行工具或结束」（终止优先级：取消 > 步数 > 模型停止）；能力全经 Context（模型看到什么）与 Tool（模型能做什么）注入。
- **Turn 内锁死、Turn 间自由切**：单个 Turn 内锁定 provider、密钥与模型（压缩复用同一绑定）；Turn 结束后可随时切换任意供应商与模型，思考档位与上下文模式归产品统一旋钮。
- **Eval 驱动持续进化**：`tool` 与 `ctx` 必须持续基于 eval 与 tracing 迭代——token 效率与成功率打不赢，就丢掉了使用 LiteCode 的基本面。
- **运行边界清晰**：子 agent 是独立完整会话且不嵌套；异步 Bot 复用意图定调后的后台推进能力，走同一会话与工具底座。

**绝对不做：**
- 为业务功能去改动主循环控制流，或开第二套原生工具调用接口。
- 绕过 Context 或 Tool 管线做隐形提示词注入或旁路调用。
- 凭直觉堆砌工具或盲改 prompt/tool 而不做 eval 效率验证。

**靠什么：**
- 依据：[core.rs](src/agent/core.rs)、[deps.rs](src/agent/deps.rs)、[assemble_projected_tools](src/tool/registry.rs#assemble_projected_tools)、[TurnLlmBinding](src/runtime/llm_resolve.rs#TurnLlmBinding)、[ThinkingTier](src/platform_knobs.rs#ThinkingTier)
- 上层：[product-brief](knowledge/product-brief.md)
- 下层：[agent-loop](knowledge/contracts/agent/agent-loop.md)、[turn-lifecycle](knowledge/contracts/agent/turn-lifecycle.md)、[turn-llm-binding](knowledge/contracts/agent/turn-llm-binding.md)、[subagent-lifecycle](knowledge/contracts/agent/subagent-lifecycle.md)、[bot](knowledge/contracts/agent/bot.md)
- 相关：[session-context](knowledge/domains/session-context.md)、[tools](knowledge/domains/tools.md)、[model-config](knowledge/domains/model-config.md)

**其他补充：** 评测与 tracing 驱动优化是 tool/ctx 演进的常规纪律，具体配置见 [profile.toml](eval/profile.toml)。
