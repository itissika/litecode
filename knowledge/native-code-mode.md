```node
node : native-code-mode
status : enabled
summary : code 模式是唯一原生接口：模型只通过 run_code 调工具，优化只靠 tracing 和可控评测验证。
x : 18
y : 410
w : 272
h : 300
domain : harness-core
```

**一句话：** 模型只写代码，工具就是代码里的函数。没有工具卡，没有第二套调用形态。

**核心原则：**

- **单一原生工具面**：默认面只暴露一个 `run_code`；用户自造的 custom tool 不进默认面 [featured-tools](knowledge/framework/featured-tools.md)。
- **Turn 内锁死、Turn 间自由切**：单个 Turn 内锁定 provider、密钥与模型，压缩原样复用同一绑定 [turn-llm-binding](knowledge/contracts/agent/turn-llm-binding.md)；Turn 结束后，任意 provider 和 model 都可以在对话中随时切换，不受会话锁死。
- **旋钮归产品自身**：对话里按需调节思考强度与上下文模式，各供应商的参数写法只在模型目录中统一映射 [platform-knobs](knowledge/contracts/config/platform-knobs.md)、[provider-catalog](knowledge/framework/provider-catalog.md)；上下文 80% 准备、100% 硬线不动 [context-budget](knowledge/contracts/context/context-budget.md)。

**评测与横评规则：**

- **横评批次冻结变量**：只有在评测横评批次中，才冻结四样变量——同一个 `run_code` 面、同一个模型、同一套题、同一个思考档位（推荐档与最大档）。档位未对齐的批次只看趋势，不作结论。
- **供应商按统一价目表折算**：横评允许按账单灵活切换供应商，但成本按同一张价目表和 token 重算；非官方渠道的缓存命中不可信，按全未缓存计，宁可低估自己。
- **控制变量跟自己比**：日常优化以 LiteCode 自己跟自己比为主——每次只动一个旋钮（工具面、提示词、思考强度或压缩策略），验证哪一项真正带来提升。
- **目标与判定**：决定性标准只有一句——更低成本，更高成功率。成功率看 pass@1 多数且绝不低于对手（通过率掉一题，省多少 token 都不算赢）；主效率指标为逐题总 token 中位数（目标比对手低 40%），成本、步数与耗时作参考。

**靠 tracing 驱动优化：**

- 每次改动后跑评测并挖 tracing（同时对照冻结的对手 tracing），确认模型的摩擦与困惑确实减少，再钉死新基线。
- 挖自己只盯两处：**tool**（接口是否干净、参数有无冗余、报错与信号是否清晰）与 **ctx**（系统提示词与 reminder 的触发时机和措辞）。
- **提交追溯**：凡修改 tool 或 ctx 的提交，必须在提交信息中附带 `Eval:` 证据指针，由提交钩子统一拦截校验。

**依据：**

- 唯一 `run_code` 装配点：[assemble_projected_tools](src/tool/registry.rs#assemble_projected_tools)。
- 思考档位唯一枚举：[ThinkingTier](src/platform_knobs.rs#ThinkingTier)。
- 压缩预算统一常量：[compaction_budget](src/session/estimate.rs#compaction_budget)。
- Turn 级模型绑定：[TurnLlmBinding](src/runtime/llm_resolve.rs#TurnLlmBinding)。
- 评测配置与提交门禁：[profile.toml](eval/profile.toml)、[commit-msg](.githooks/commit-msg)。

父节点：[product-brief](knowledge/product-brief.md)。
相关：[agent-design](knowledge/design/agent-design.md)、[engine-design](knowledge/design/engine-design.md)、[featured-tools](knowledge/framework/featured-tools.md)。