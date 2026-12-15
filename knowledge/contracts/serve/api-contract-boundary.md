```node
node : api-contract-boundary
status : enabled
summary : 前后端 HTTP 边界由 ts-rs 强类型导出与门禁测试锁死，前端以三级 ErrorBoundary 隔离局部渲染故障。
domain : serve
```

**背景：** 前后端手写两份 JSON 类型极易在重构中发生字段漂移或死路由；同时单页工作台一旦某个面板或设置卡片因异常崩溃，若无分层错误边界会直接白屏拖垮整个工作台。

**目标一句话：** Rust DTO 经 `ts-rs` 单向生成 TypeScript 契约并由自动化门禁验证真实路由与信封，前端通过三级 `ErrorBoundary` 把渲染故障隔离在最小粒度。

**必须做到：**
- **单一类型真源与自动门禁**：跨边界 DTO 在 Rust 侧标注 `TS` 并导出至 `web/src/api/generated/contracts.ts`；`api_contract_gate` 在测试期守住 TS 文件同步、真实 HTTP 信封反序列化往返以及前端调用路由在真实 Router 上的存在性。
- **边界禁止无类型透传**：引擎与设置等核心 HTTP 边界统一使用强类型结构体，禁止直接拼装无类型 `serde_json::Value` 绕过契约校验。
- **前端三级故障隔离**：应用根节点、设置卡片与 Dockview 面板三级分别包裹 `ErrorBoundary`，局部异常只降级当前卡片或面板并支持重试恢复，不拖垮全局工作台与活跃会话。

**绝对不做：**
- 在前端手写与 Rust DTO 脱节的平行接口定义，或修改 Rust 字段后跳过 TS 契约同步。
- 让单个面板或设置卡的渲染异常击穿整个应用根导致白屏。

**靠什么：**
- 依据：[ts_contracts_stay_in_sync](tests/api_contract_gate.rs#ts_contracts_stay_in_sync)、[live_http_envelopes_roundtrip_into_dtos](tests/api_contract_gate.rs#live_http_envelopes_roundtrip_into_dtos)、[web_api_routes_exist_on_real_router](tests/api_contract_gate.rs#web_api_routes_exist_on_real_router)、[ErrorBoundary](web/src/components/ErrorBoundary.tsx#ErrorBoundary)
- 上层：[serve](knowledge/domains/serve.md)
- 相关：[client-projection](knowledge/contracts/serve/client-projection.md)、[layout-ssot](knowledge/contracts/client-ux/layout-ssot.md)
