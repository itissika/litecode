```node
node : llm
status : enabled
summary : 模型域设计要求：任意 Provider 与 Model 随时无缝切换且体验丝滑、能力无损，协议差异收口适配层、产品面只暴露极简统一意图。
domain : llm
```

**背景：** 不同模型厂商的协议方言、思考参数、流式事件与工具调用形态差异极大；如果在业务层按供应商写特判，会话中途切模型就会掉能力、断流或丢失上下文连贯性。

**目标一句话：** 任意 Provider 与 Model 随时自由切换，且体验丝滑、能力无损——所有厂商方言收口在协议适配层，产品面只暴露统一流式契约与极简意图旋钮。

**必须做到：**
- **按协议适配、业务零厂商特判**：协议差异完全隔离在协议适配层，业务层不按具体供应商身份写分支特判；官方内置模型目录只读保底、保证切换稳定性，自定义供应商只追加不覆盖官方目录。
- **统一流式契约与可靠封口**：全部模型调用统一走流式交互面，事件顺序与中断封口语义一致，绝不向业务层泄漏厂商私有方言。
- **极简产品旋钮与无损切换**：产品面只暴露少量高语义意图（如思考强度与上下文模式），厂商私有参数留在目录映射中；回合间可随时切换任意模型，切完后工具调用、思考与上下文能力无损延续。

**绝对不做：**
- 在业务代码里按具体供应商身份写特判分支，制造第二套模型能力真源。
- 绕过统一流式契约另开平行非流式通道，或把厂商私有参数直接摊给用户。
- 允许自定义供应商配置篡改或覆盖官方已验证的基础目录。

**靠什么：**
- 依据：[embedded](src/provider_catalog/store.rs#embedded)、[EndpointKind](src/provider_catalog/schema.rs#EndpointKind)、[provider_from_model](src/llm/mod.rs#provider_from_model)、[death_list_gate.rs](src/types/death_list_gate.rs)
- 上层：[product-brief](knowledge/product-brief.md)
- 下层：[llm-provider-surface](knowledge/contracts/llm/llm-provider-surface.md)、[llm-stream-contract](knowledge/contracts/llm/llm-stream-contract.md)、[platform-knobs](knowledge/contracts/llm/platform-knobs.md)
- 相关：[agent](knowledge/domains/agent.md)、[config](knowledge/domains/config.md)
