```node
node : tool-web
status : enabled
summary : MCP-First 架构下内核不再内置 webfetch/websearch，网络检索由外部 MCP 服务接入并统一走 MCP 授权与输出整形。
domain : tools
x : 2394
y : 918
```

**背景：** 在 MCP-First 重构完成后，原进程内内置的 `webfetch` / `websearch` 已从内核移除；网络抓取与检索能力统一通过标准 MCP 服务接入，避免内核承担第三方网络协议与 SSRF 适配维护成本。

**目标一句话：** 内核不内置直连公网工具，外部网络 MCP 工具统一通过 `McpConnectionPool` 接入，并受公共 `PermissionEngine`（基于 MCP `annotations`）与 `run_code` 输出整形约束。

**必须做到：**
- **统一经 MCP 连接池接入**：任何网络检索/抓取工具均作为标准 MCP 服务配置，由 [McpConnectionPool](src/mcp/pool.rs#McpConnectionPool) 托管生命周期与调用超时。
- **统一注解授权与输出整形**：外部网络工具默认携带 `openWorldHint` / 注解由 [PermissionEngine.evaluate_tool_with_annotations](src/permission/engine.rs#PermissionEngine.evaluate_tool_with_annotations) 裁决，返回值经 [render_model_view](crates/litecode-codemode/src/render.rs#render_model_view) 统一截断与落盘。

**绝对不做：**
- 在主进程内核重新引入绕过 MCP 协议的内置 HTTP/搜索工具。
- 跳过权限注解评估或结果大小限制直接向模型回灌原始网页正文。

**靠什么：**
- 依据：[McpConnectionPool](src/mcp/pool.rs#McpConnectionPool)、[PermissionEngine.evaluate_tool_with_annotations](src/permission/engine.rs#PermissionEngine.evaluate_tool_with_annotations)、[render_model_view](crates/litecode-codemode/src/render.rs#render_model_view)
