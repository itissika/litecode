```node
node : turn-llm-binding
status : enabled
summary : 创建会话时自动选定首个可用模型，回合内锁定供应商与模型且压缩原样复用，回合间可自由切换。
domain : agent
x : 5598
y : 1566
```

**背景：** 如果运行时临时猜模型、在单轮对话或压缩中途换供应商，不仅会导致前缀缓存失效与口吻跳变，还会让错误难以定位；跨模态输入若不做入口区分，也会污染会话真源。

**目标一句话：** 会话创建时自动落定首个可用模型，单轮回合及本轮压缩锁死同一套 provider + 密钥 + 模型，回合之间自由切换。

**必须做到：**
- **创建时兜底选型**：会话创建阶段通过 `seed_model_ref` 选出首个可用模型写入会话，让用户无需先配模型即可直接对话。
- **运行时显式报错**：回合解析阶段若会话未绑定模型，`resolve_session_llm` 必须直接报错，不做隐式兜底或猜测。
- **回合内锁死、回合间切换**：单轮对话内固定同一套 `TurnLlmBinding`（provider + 密钥 + 模型）不中途漂移，下一轮开始前允许切换任意可用模型。
- **压缩原样复用绑定**：本轮摘要压缩通过 `TurnLlmBinding::compaction_context` 沿用同一供应商、密钥与模型，保住前缀缓存与输出一致性。
- **模态能力按入口区分**：用户直接发送模型不支持的输入模态时作为硬错误拒发；模型读文件遇到不支持媒体时，仅从请求副本剥离媒体，绝不回写会话日志。

**绝对不做：**
- 在 `resolve_session_llm` 发现会话缺模型时静默回退到其他模型。
- 在同一轮对话或本轮压缩里切换 provider、密钥或模型。
- 把模态裁剪后的请求副本写回持久化会话日志。

**靠什么：**
- 依据：[seed_model_ref](src/runtime/llm_resolve.rs#seed_model_ref)、[TurnLlmBinding](src/runtime/llm_resolve.rs#TurnLlmBinding)、[resolve_session_llm](src/runtime/llm_resolve.rs#resolve_session_llm)、[validate_llm_input_capabilities](src/runtime/llm_resolve.rs#validate_llm_input_capabilities)、[TurnLlmBinding.compaction_context](src/runtime/llm_resolve.rs#TurnLlmBinding.compaction_context)、[AgentRuntime.AgentDeps.call_model](src/runtime/exec.rs#AgentRuntime.AgentDeps.call_model)
- 上层：[agent](knowledge/domains/agent.md)、[turn-lifecycle](knowledge/contracts/agent/turn-lifecycle.md)
- 相关：[model-config](knowledge/domains/model-config.md)、[config-commit](knowledge/contracts/model-config/config-commit.md)、[llm-provider-surface](knowledge/contracts/model-config/llm-provider-surface.md)
