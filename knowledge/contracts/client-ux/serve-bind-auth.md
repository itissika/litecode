```node
node : serve-bind-auth
status : enabled
summary : 服务入口安全门：非回环必须认证；/api 只认 Bearer，/ws 可用 query token。
domain : client-ux
x : 5094
y : 2556
```

**背景：** `serve` 入口直接暴露工作区文件、终端与 Agent 执行能力，一旦在非回环地址裸奔或在 HTTP API 的 URL 参数中泄露 token，会导致整机暴露或凭据落入访问日志。

**目标一句话：** 非回环监听必须强制开启认证且提供非空令牌；`/api/*` 仅认 `Authorization: Bearer`，`/ws` 因浏览器握手限制额外放行 query token。

**必须做到：**
- **启动前强制校验绑定策略**：开启 `--loopback-only` 时拒绝非回环地址；非回环绑定必须同时指定 `--require-auth` 且 `LITECODE_TOKEN` 非空；`--require-auth` 单独开启时也必须保证令牌非空。
- **区分通道提取令牌**：`/api/*` 仅从 `Authorization: Bearer` 请求头校验令牌；`/ws` 优先认 Bearer 头，并兼容 `?token=` 查询参数以满足原生 WebSocket 握手限制。
- **最小豁免集合**：仅 `/health` 探针与静态页面/前端资源免鉴权，其余 API 与 WS 请求未通过校验一律返回 `401 Unauthorized`。

**绝对不做：**
- 允许非回环地址在无认证或空令牌状态下启动服务。
- 在 `/api/*` 路由接受 query string 令牌，避免令牌进入代理或服务端访问日志。

**靠什么：**
- 依据：[validate_serve_bind](src/serve/run.rs#validate_serve_bind)、[middleware](src/serve/auth.rs#middleware)、[extract_token](src/serve/auth.rs#extract_token)、[extract_query_token](src/serve/auth.rs#extract_query_token)、[bind_auth_matrix](tests/serve_bind_auth.rs#bind_auth_matrix)
- 上层：[client-ux](knowledge/domains/client-ux.md)
