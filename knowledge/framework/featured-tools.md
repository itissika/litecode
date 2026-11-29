```node
node : featured-tools
status : enabled
domain : harness-core
summary : LiteCode 把核心设计理念直接落成一个个特色工具：以 run_code 为唯一顶层入口，让每个工具各司其职、直奔高频痛点。
x : 1224
y : 352
w : 380
h : 517
```

**一句话**：特色工具集是设计理念的落点，而不是拍脑袋堆出来的功能清单——`run_code` 是唯一顶层工具，code 模式是唯一原生调用方式，目标是用更少的 token 换更高的成功率。

**核心特色工具**：
- **`run_code`**：唯一顶层入口，把多步文件读写、检索、命令执行收敛到一次脚本调用里，避免来回多轮 tool-call 浪费上下文。
- **`session_search`**：全仓会话检索与过滤，只找窗口里还没有的东西——硬排除活跃会话当前 Surface 行，剔除重复回声 `result`、保留调用意图；先按匹配证据与角色排序，同分再偏好当前会话家族与最近更新，在预算内召回演进思路而非倒出全量历史。
- **`code_search`**：与 `session_search` 共用同一检索引擎的代码语料，固定绑定在 Core 套件（模型是否可见由引擎配置意图决定，不靠按 Agent 手动勾选）；索引过期自动续建，输出严格受 token 预算约束。
- **`lsp`**：人机共用 LSP 引擎在 Agent 侧的入口，同样固定绑定在 Core 套件（按配置意图决定可见性），刻意收窄为 7 个 `snake_case` 动作：`go_to_definition`、`find_references`、`hover`、`diagnostics`、`document_symbol`、`workspace_symbol`、`go_to_implementation`。只要 LSP 已启动，即使模型不主动调 `lsp`，`write` / `edit` 也会自动附带克制的诊断反馈（不打扰、不过度、不强制）。
- **`knowledge`**：把会话讨论收敛成稳定、可机械验证的事实网络（节点↔节点、正文↔文件/符号），靠关系判断知识有没有漂移、该不该更新；人类在对话里能一键引用展开，Agent 也能对照知识自省边界。
- **`subagent`**：通过 `tools.subagent.*` 暴露 `launch` / `send`（`queue` / `steer` / `stop_and_send`）/ `wait` / `stop` / `list`。因为底层与主会话完全共用一套基础设施，主 Agent 对子会话的关系就像人类对主 Agent；刻意不开放改模型/上下文/思考强度、换 Agent 类型、回退会话与删除子会话。
- **`exec_command` / `stop_command`**：Shell 命令执行与后台作业控制；超时或切入后台时返回 `job_id`，由 `stop_command({ job_id })` 显式停止，或等待退出通知。
- **`webfetch` / `websearch`**：纯内置网络工具，直接发请求、不挂任何常驻引擎进程。
- **`workspace`**：工作区只读门面（能力卡 id 为 `litecode_workspace`），提供 `workspace.help`（按主题查配置指引）、`workspace.refresh`（一次性校验 excludes / mcp / custom_tools / apps 配置）、`workspace.status`（返回运行态摘要），永不写文件；多会话并行协作由人类统筹。
- **`plan`**：工作区内的 Markdown 计划（`.litecode/plan/`），只做 `create` / `finish`、从不删除，人机共同读改，不是 Agent 私有黑盒。
- **`custom`**：自定义工具是重中之重——只有你最清楚自己的工作流需要什么，把重复动作直接做成最顺手的工具。

契约展开：[subagent-lifecycle](knowledge/contracts/agent/subagent-lifecycle.md)、[retrieval-contract](knowledge/contracts/workspace/retrieval-contract.md)。
上层：[agent-design](knowledge/design/agent-design.md)、[why](knowledge/why.md)。
依据：[code.rs](src/tools/code.rs)、[session_search.rs](src/tools/session_search.rs)、[code_search.rs](src/tools/code_search.rs)、[lsp.rs](src/tools/lsp.rs)、[knowledge.rs](src/tools/knowledge.rs)、[mod.rs](src/tools/subagent/mod.rs)、[exec_command.rs](src/tools/exec_command.rs)、[webfetch.rs](src/tools/webfetch.rs)、[websearch.rs](src/tools/websearch.rs)、[litecode_workspace.rs](src/tools/litecode_workspace.rs)、[plan.rs](src/tools/plan.rs)、[custom.rs](src/tools/custom.rs)、[tools.rs](src/config/global_db/tools.rs)。
