```node
node : model-config
status : enabled
summary : 配置只有 SettingsWriter 一道写门且按 URL 隔离双写域，运行态永不回写文档；模型目录为官方内嵌种子加用户自定义供应商，按 EndpointKind 选 codec。
domain : model-config
x : 990
y : 188
w : 440
h : 440
```

**背景：** 如果 UI、CLI、API 多头写配置文件，或把运行态健康状态回写进配置、在代码里按供应商 ID 写满特判，跨工作区配置与随时切模型都会迅速失控。

**目标一句话：** 配置经 `SettingsWriter` 单门按 URL 隔离双写域、只表意图不混运行态；模型接入按 `EndpointKind` 协议分派，保证对话中途随时切模型稳定可靠。

**必须做到：**
- **唯一写门与双写域隔离**：任何配置修改统一走 `SettingsWriter`；Global 写域挂 `/api/settings/*` 与 `/api/daemon/engines/retrieval`，Workspace 写域挂 `/api/workspaces/{id}/settings/*`，设置页与写域一一对应。
- **单调 generation 与就近覆盖**：双写域各自维护单调递增 generation；`ResolvedConfig` 按 `Builtin < Global < Workspace` 分层解析；各工作区 Turn 开始前按双游标追平配置。
- **意图与运行态严格分离**：配置只记录 `desired` 意图，工具 readiness 从配置派生；真实运行态、进程存活与可用性另由 owner 发布只读投影。
- **按协议分派模型接入**：Rust 侧只维护目录契约和每种 `EndpointKind` 对应的一套 codec，经 `provider_from_model` 路由；运行时目录 = 构建时内嵌的 `default_catalog.toml`（`embedded`，已验证官方种子，只读）+ 用户在设置页追加的 `custom-` 自定义供应商。

**绝对不做：**
- 绕过 `SettingsWriter` 直接写盘，或用 `?scope=` 查询参数把 Global 与 Workspace 混在同一接口或页面里。
- 把运行态健康检查、进程存活或报错信息回写进配置文档。
- 在代码里按 `provider id` 写特判分支制造第二真源（由 `death_list_gate.rs` 门禁守住）。

**靠什么：**
- 依据：[SettingsWriter](src/config/settings_writer.rs#SettingsWriter)、[resolved.rs](src/config/resolved.rs)、[engines_api.rs](src/serve/engines_api.rs)、[embedded](src/provider_catalog/store.rs#embedded)、[EndpointKind](src/provider_catalog/schema.rs#EndpointKind)、[provider_from_model](src/llm/mod.rs#provider_from_model)、[death_list_gate.rs](src/types/death_list_gate.rs)
- 上层：[product-brief](knowledge/product-brief.md)
- 下层：[config-commit](knowledge/contracts/model-config/config-commit.md)、[platform-knobs](knowledge/contracts/model-config/platform-knobs.md)、[llm-provider-surface](knowledge/contracts/model-config/llm-provider-surface.md)、[llm-stream-contract](knowledge/contracts/model-config/llm-stream-contract.md)
- 相关：[workspace](knowledge/domains/workspace.md)、[agent](knowledge/domains/agent.md)

**其他补充：** 官方种子目录经完整验证、保证切模型稳定性；自定义端点沿同一 `EndpointKind` 协议口子开放，只追加不覆盖种子，固定 Bearer 认证、仅 https，表单只开放上下文窗口、最大输出与思考强度映射。
