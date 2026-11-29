```node
node : tools
status : enabled
summary : 所有工具走同一套合约、权限门闸与出口：底层返回结构化数据再统一渲染，权限 Allow / Ask / Deny 只收紧不放宽。
x : 522
y : 350
w : 380
h : 481
```

**一句话**：内置、Custom 与 MCP 工具全部走同一套合约、权限门闸与输出渲染管道；权限只能单向收紧，输出先保结构化事实、再由渲染层整理成紧凑可读的视图。

**必须做到**：
- **统一合约与并发纪律**：内置、Custom、MCP 同合约；只有确认并发安全且资源不冲突的调用才并行，其余按批串行。
- **可见性与权限单向收紧**：未定义或未绑定的工具对模型不可见；`code_search` 与 `lsp` 固定绑定在 Core 套件，是否对模型可见由引擎配置意图决定；`webfetch` / `websearch` 是纯内置工具，不依赖引擎进程。配置 readiness 不等于运行态 Warm，真正执行前仍有门闸；权限 `Allow / Ask / Deny` 的 floor 不可放宽，用户授权（grant）只能软化 `Ask`。
- **结构化数据 + 统一渲染**：`run_code` 内置工具返回结构化 JSON `data`，再由渲染层（`render.rs`）按稳定版式整理——摘要统计放开头、主体有序聚合、必要提醒落尾部，兼顾模型省 token 与前端可读性。
- **信号克制与描述聚焦**：`Error` / `Warning` / `Hint` 是固定信号语法，其中 `Hint` 只留给 LSP 成功反馈；工具描述只讲清使用场景与参数边界，让 system prompt 专注人格与工作方式。

**绝对不允许**：
- 手写杂乱前缀、发明第二套信号语法，或把 `Hint` 挪作 LSP 之外的用途。
- 用内部实现细节污染工具描述，或让配置就绪直接跳过运行态门闸与权限 floor。

契约展开：[tool-pipeline](knowledge/contracts/tools/tool-pipeline.md)。
上层：[agent-design](knowledge/design/agent-design.md)。
依据：[mod.rs](src/tools/mod.rs)、[code.rs](src/tools/code.rs)、[render.rs](src/tools/code/render.rs)、[lsp_feedback.rs](src/tools/lsp_feedback.rs)、[tools.rs](src/config/global_db/tools.rs)。
