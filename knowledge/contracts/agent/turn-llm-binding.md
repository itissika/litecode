```node
node : turn-llm-binding
status : enabled
summary : 创建会话时自动选定首个可用模型，回合内锁定一套供应商与模型且压缩直接复用，回合间可自由切换。
x : 5598
y : 1566
domain : harness-core
```

**一句话：** 会话创建时自动落到库里第一个可用模型，回合跑起来后整轮锁死这一套 provider + 密钥 + 模型（压缩也原样复用），回合之间可以自由切换。

**必须做到：**

- 自动兜底发生在会话创建时：通过 [seed_model_ref](src/runtime/llm_resolve.rs#seed_model_ref) 选出第一个可用模型并写入会话，让用户不必先研究配置就能直接发话。
- 运行时解析显式报错：如果会话没有绑定模型，[resolve_session_llm](src/runtime/llm_resolve.rs#resolve_session_llm) 直接失败，不在运行时偷偷猜测或兜底。
- Turn 内锁定、Turn 间自由切换：单轮对话内固定同一套 provider + 密钥 + 模型，不中途漂移；下一轮开始前允许切换任意可用 provider 或模型。
- 压缩原样复用本轮绑定：摘要请求沿用同一套供应商、密钥与模型，避免换模型导致前缀缓存失效、费用翻倍或口吻跳变。
- 模态能力按入口区分处理：用户直接发送模型不支持的输入模态时作为硬错误拒发，不做静默降级；模型自己读文件遇到不支持的媒体时，只从请求副本剥离媒体让模型自行收敛或换方式，绝不回写会话日志。

**绝对不允许：**

- 在运行时 `resolve_session_llm` 发现会话缺模型时静默回退到其他模型。
- 在同一轮对话或本轮压缩里切换 provider 或模型。
- 把模态裁剪后的请求副本写回持久化会话日志。

依据：[seed_model_ref](src/runtime/llm_resolve.rs#seed_model_ref)、[TurnLlmBinding](src/runtime/llm_resolve.rs#TurnLlmBinding)、[resolve_session_llm](src/runtime/llm_resolve.rs#resolve_session_llm)、[validate_llm_input_capabilities](src/runtime/llm_resolve.rs#validate_llm_input_capabilities)、[TurnLlmBinding.compaction_context](src/runtime/llm_resolve.rs#TurnLlmBinding.compaction_context)、[AgentRuntime.AgentDeps.call_model](src/runtime/exec.rs#AgentRuntime.AgentDeps.call_model)。
上层：[turn-lifecycle](knowledge/contracts/agent/turn-lifecycle.md)。相关：[provider-catalog](knowledge/framework/provider-catalog.md)、[config-commit](knowledge/contracts/config/config-commit.md)。
