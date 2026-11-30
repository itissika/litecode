```node
node : tool-web
status : enabled
summary : webfetch 逐跳公网 SSRF 门闸（放行 fake-ip），websearch 只读检索。
domain : tools
x : 2394
y : 918
```

**背景：** `webfetch` 直接请求模型给出的任意 URL，若缺少出站地址校验与重定向重验会把内网当公网拉取；`websearch` 面向固定搜索端点执行只读检索，二者同属无状态可选内置网络工具但风险模型不同，需一并钉死边界。

**目标一句话：** `webfetch` 仅允许公网 `http(s)` 并逐跳重验且钉死解析 IP 防 SSRF/DNS rebinding，`websearch` 经配置端点做只读检索，二者统一走公共授权与输出出口。

**必须做到：**
- **公网出站门闸**：`webfetch` 经 `resolve_and_validate_public_http_url` 仅放行 `http`/`https` 且必须带主机；拒绝 RFC1918 私网、loopback、unspecified、link-local、`fe80`、ULA、CGNAT `100.64/10` 及映射到非公网 IPv4 的 IPv6 地址。
- **TUN fake-ip 显式放行**：将 `198.18.0.0/15`（RFC 2544 benchmarking，常见 TUN fake-ip 网段）视为可通过出站门，使代理环境下的公网域名解析正常可用，同时不放松上述真私网/回环/CGNAT 拦截。
- **逐跳重验与 IP 钉死**：`fetch_hops` 禁用客户端自动重定向（最多 10 跳），每跳 `Location` 重新解析校验，并通过 `client_for_validated_hop` 将已验 IP 钉在客户端（`resolve_to_addrs`）避免二次 DNS 解析引入 rebinding 窗口；响应正文按 `MAX_OUTPUT_BYTES`（100_000 字节）截断。
- **只读搜索适配**：`websearch` 为只读网络检索工具，按配置的 Exa 端点执行查询（`DEFAULT_TOP_K` = 10、`MAX_TOP_K` = 100），不经 URL 出站门，返回结构化搜索结果并复用公共超时与输出整形。

**绝对不做：**
- 允许 `webfetch` 访问非 `http(s)` 协议、真私网/回环/link-local/ULA/CGNAT 地址，或开启自动重定向跳过逐跳校验。
- 把 `webfetch` 局部出站门当作工作区沙箱或权限 floor 的替代品。
- 在 `webfetch` 或 `websearch` 内自造授权裁决或结果信号方言。

**靠什么：**
- 依据：[resolve_and_validate_public_http_url](src/tools/webfetch.rs#resolve_and_validate_public_http_url)、[validate_public_http_url](src/tools/webfetch.rs#validate_public_http_url)、[client_for_validated_hop](src/tools/webfetch.rs#client_for_validated_hop)、[fetch_hops](src/tools/webfetch.rs#fetch_hops)、[is_non_public_ip](src/tools/webfetch.rs#is_non_public_ip)、[is_non_public_ipv4](src/tools/webfetch.rs#is_non_public_ipv4)、[is_ipv4_shared](src/tools/webfetch.rs#is_ipv4_shared)、[MAX_OUTPUT_BYTES](src/tools/webfetch.rs#MAX_OUTPUT_BYTES)、[WebFetchTool.Tool.call_inner](src/tools/webfetch.rs#WebFetchTool.Tool.call_inner)、[WebSearchTool.Tool.call_inner](src/tools/websearch.rs#WebSearchTool.Tool.call_inner)、[WebSearchTool.search_outcome](src/tools/websearch.rs#WebSearchTool.search_outcome)、[DEFAULT_TOP_K](src/tools/websearch.rs#DEFAULT_TOP_K)、[MAX_TOP_K](src/tools/websearch.rs#MAX_TOP_K)
- 上层：[tools](knowledge/domains/tools.md)
- 相关：[tool-call-contract](knowledge/contracts/tools/tool-call-contract.md)、[tool-authorization](knowledge/contracts/tools/tool-authorization.md)、[tool-adapters](knowledge/contracts/tools/tool-adapters.md)
