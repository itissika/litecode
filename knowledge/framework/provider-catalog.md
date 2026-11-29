```node
node : provider-catalog
status : enabled
summary : Provider 目录以构建时内嵌的官方种子为唯一来源，按 EndpointKind 选 codec，不开放手填自定义端点，确保切模型稳如磐石。
x : 1728
y : 684
w : 480
h : 449
domain : model-config
```

**一句话**：只内置经过完整验证的官方目录——新供应商和模型按需收进内嵌种子，不开放随意手填自定义端点，保证对话中途随时切模型不出岔子。

**必须做到**：
- **唯一内嵌真源**：运行时只解析构建时内嵌的 `default_catalog.toml`（`embedded`），不读盘上零散 catalog 文件；接入同协议新厂商或新模型，只需更新种子并跑通完整验证。
- **按协议分派**：Rust 侧只维护目录契约和每种 `EndpointKind` 对应的一套 codec，经 `provider_from_model` 路由，保持协议层干净统一。

**绝对不允许**：
- 在运行时另拉远程厂商目录、读取磁盘覆写文件，或给用户开放不受控的自定义端点入口。
- 在代码里按 `provider id` 写特判分支，制造第二真源（由 `death_list_gate.rs` 门禁守住）。

依据：[embedded](src/provider_catalog/store.rs#embedded)、[EndpointKind](src/provider_catalog/schema.rs#EndpointKind)、[death_list_gate.rs](src/types/death_list_gate.rs)、[provider_from_model](src/llm/mod.rs#provider_from_model)。
上层：[config](knowledge/framework/config.md)。
