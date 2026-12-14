```node
node : tools
status : enabled
summary : 内置、Custom 与 MCP 工具统一合约、权限门闸与结构化渲染出口；核心编码工具少而锋利，垂直工作流由 Custom/MCP 挂载。
domain : tools
x : 522
y : 350
w : 440
h : 480
```

**背景：** 工具如果各自发明返回格式、绕过权限门闸或无节制堆砌垂类功能，不仅会污染上下文、拉垮 token 效率，还会让维护与安全边界彻底失控。

**目标一句话：** 所有工具（内置 / Custom / MCP）走同一套合约、单向收紧权限门闸与结构化渲染出口——核心编码面少而锋利，垂直创造流靠 Custom 与 MCP 开放挂载。

**必须做到：**
- **统一合约与并发纪律**：内置、Custom 与 MCP 走同一套入参校验、执行管线、权限门闸与输出出口；仅确认并发安全且资源不冲突的调用并行，其余按批串行。
- **可见性与权限单向收紧**：未定义或未绑定的工具对模型不可见；适应过的内置 MCP（外部独立二进制 `litecode-tools` + 进程内 `internal_mind`）扁平挂载至 `tools.<tool>`，第三方外部 MCP 保留 `tools.<server>.<tool>`；Embedding 模型缺失或检索禁用时，`code_search` 严格从 `tools/list` 与 `run_code` SDK 中删除（不做词法降级）；权限 `Allow / Ask / Deny` 的 floor 不可放宽，用户 grant 只能软化 `Ask`。
- **结构化事实 + 统一渲染**：`run_code` 与共享执行引擎沉淀在独立 crate `litecode-codemode`（`litecode` 内核与独立 `litecode-tools` 共用同一份 `CodeModeRunner` 与 `render.rs`），按稳定版式（摘要统计在前、主体聚合居中、必要提醒落尾）渲染，严格控 token 预算。
- **信号克制与描述聚焦**：固定使用 `Error` / `Warning` / `Hint` 三级信号，其中 `Hint` 仅留给 LSP 诊断反馈；工具描述只写使用场景与参数边界，不写实现细节。
- **核心面克制、自定义开放**：内置核心工具聚焦编码与工作区高频痛点（检索、LSP、终端、知识库、子会话、计划等），具体垂直业务不塞进内核，交由 `custom` 工具与 MCP 承接。

**绝对不做：**
- 发明第二套工具信号语法，或把 `Hint` 挪作 LSP 之外的用途。
- 用内部实现细节污染工具描述，或让配置就绪直接跳过运行态门闸与权限 floor。
- 靠不断堆砌新内置工具凑数解决工程问题，或把垂直业务硬编码进默认 `run_code` 内核面。

**靠什么：**
- 依据：[mod.rs](src/tools/mod.rs)、[code.rs](src/tools/code.rs)、[render.rs](crates/litecode-codemode/src/render.rs)、[lsp.rs](crates/litecode-tools/src/tools/lsp.rs)、[pool.rs](src/mcp/pool.rs)、[tools.rs](src/config/global_db/tools.rs)
- 上层：[agent](knowledge/domains/agent.md)
- 下层：[tool-pipeline](knowledge/contracts/tools/tool-pipeline.md)、[tool-call-contract](knowledge/contracts/tools/tool-call-contract.md)、[tool-authorization](knowledge/contracts/tools/tool-authorization.md)、[tool-result-delivery](knowledge/contracts/tools/tool-result-delivery.md)、[tool-output-shaping](knowledge/contracts/tools/tool-output-shaping.md)、[tool-adapters](knowledge/contracts/tools/tool-adapters.md)、[tool-web](knowledge/contracts/tools/tool-web.md)
- 相关：[why](knowledge/why.md)、[subagent-lifecycle](knowledge/contracts/agent/subagent-lifecycle.md)、[retrieval-contract](knowledge/contracts/workspace/retrieval-contract.md)
