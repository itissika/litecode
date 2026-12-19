```node
node : tools
status : enabled
summary : 工具域设计要求：内核编码面少而稳且前缀冻结，垂直能力走 Plugin 渐进式按需加载；同一工具集在字段、描述、反馈信号与权限收敛上严格一致。
x : 522
y : 350
w : 440
h : 480
domain : tools
```

**背景：** 如果工具各自发明返回结构、把动态外部定义塞进顶层上下文、把垂类业务硬编码进内核或绕过权限门闸，不仅会击穿缓存、拉垮 token 效率，还会让模型预期混乱、安全边界失控。

**目标一句话：** 内核工具面少而锋利且前缀永久冻结，垂直能力统一走 Plugin 渐进式发现与按需加载；全部工具共享统一执行管线、单向收紧权限门闸与高度一致的契约信号。

**必须做到：**
- **内核与外置基础设施解耦**：代码执行引擎、重型编码基础设施（检索、语言服务、子进程寿命）与产品编排层各自独立，下层通用能力绝不反向耦合产品插件概念。
- **核心面冻结、插件渐进式加载**：内置核心工具面保持精简稳定且前缀冻结以保护缓存命中；垂直工作流与外部工具不预注入顶层声明，由模型按需发现、懒启动并随配置变更热生效。
- **同工具集契约与信号一致性**：同一工具集在参数命名、工具描述、返回字段、错误与反馈信号以及 token 预算控制上保持高度一致，让模型形成稳定预期；描述只写用途与边界，不泄实现细节，不可用能力直接从工具面摘除。
- **统一管线与权限单向收紧**：所有工具共用校验、并发调度、合作式取消与输出整形管线；安全权限底线只允许单向收紧，用户授权仅用于放行需确认操作，绝不突破硬拒绝底线。

**绝对不做：**
- 把插件清单、规则正文或外部工具声明拼入系统提示词或顶层工具前缀。
- 在内核里硬编码网络检索等垂类能力，或靠堆砌内置工具凑功能；垂直能力一律归外部 Plugin。
- 在同一工具集内各自发明互不兼容的字段、错误或反馈信号语法，或绕过权限门闸与统一执行管线直调工具。

**靠什么：**
- 依据：[mod.rs](src/tools/mod.rs)、[code.rs](src/tools/code.rs)、[render.rs](crates/litecode-codemode/src/render.rs)、[lsp.rs](crates/litecode-tools/src/tools/lsp.rs)、[pool.rs](src/mcp/pool.rs)、[plugins.rs](src/tools/internal_mind/tools/plugins.rs)
- 上层：[product-brief](knowledge/product-brief.md)
- 下层：[litecode-tools-runtime](knowledge/contracts/tools/litecode-tools-runtime.md)、[engine-process-lifetime](knowledge/contracts/tools/engine-process-lifetime.md)、[retrieval-contract](knowledge/contracts/tools/retrieval-contract.md)、[plugins](knowledge/contracts/tools/plugins.md)、[plugin-progressive-loading](knowledge/contracts/tools/plugin-progressive-loading.md)、[plugin-authoring-loop](knowledge/contracts/tools/plugin-authoring-loop.md)、[tool-call-contract](knowledge/contracts/tools/tool-call-contract.md)、[tool-pipeline](knowledge/contracts/tools/tool-pipeline.md)、[tool-authorization](knowledge/contracts/tools/tool-authorization.md)、[tool-result-delivery](knowledge/contracts/tools/tool-result-delivery.md)、[tool-output-shaping](knowledge/contracts/tools/tool-output-shaping.md)
- 相关：[agent](knowledge/domains/agent.md)、[subagent-lifecycle](knowledge/contracts/agent/subagent-lifecycle.md)、[workspace](knowledge/domains/workspace.md)
