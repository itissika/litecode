```node
node : workspace-sandbox
status : enabled
summary : 工作区路径唯一安全门：所有工作区内路径统一经 Sandbox.resolve 解析，越界即返回 Escape 且不可放宽。
domain : workspace
x : 5094
y : 2178
```

**背景：** 文件 API、Agent 工具与 LSP 如果各自拼接或校验工作区路径，很容易在 `..` 逃逸、符号链接或跨平台分隔符处理上出现分歧，破坏整仓安全边界。

**目标一句话：** `Sandbox` 是工作区唯一的路径安全门，所有工作区内相对与映射路径必须经由统一原语解析，越界一律拒绝为 `Escape`。

**必须做到：**
- **统一底层原语**：人类文件接口、Agent 安全模式工具与 LSP 工作区路径共用同一套 `Sandbox.resolve` 解析原语，仅在入口策略层区分允许的调用语义。
- **严格拦截越界与逃逸**：对父目录逃逸（`..`）、绝对路径越界及指向工作区外的符号链接目标一律返回 `Escape` 错误，不自动截断或放宽。
- **绑定工作区根实例**：每个工作区持有独立的 `Sandbox` 实例，路径解析只相对该工作区规范化根目录生效。

**绝对不做：**
- 在业务接口、引擎或工具内自行 `Path::join` 绕过 `Sandbox.resolve` 访问工作区文件。
- 为兼容特定工具或前端输入而对越界路径做静默降级或回退到进程 `cwd`。

**靠什么：**
- 依据：[Sandbox.resolve](src/workspace/sandbox.rs#Sandbox.resolve)、[rejects_parent_dir_escape](src/workspace/sandbox.rs#rejects_parent_dir_escape)、[resolve_human_relative](src/workspace/tool_path.rs#resolve_human_relative)、[resolve_agent](src/workspace/tool_path.rs#resolve_agent)、[resolve_lsp_workspace](src/workspace/tool_path.rs#resolve_lsp_workspace)
- 上层：[workspace](knowledge/domains/workspace.md)
- 相关：[workspace-hosting](knowledge/contracts/workspace/workspace-hosting.md)
