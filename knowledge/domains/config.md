```node
node : config
status : enabled
summary : 配置域设计要求：全系统单写门、全局与工作区双写域严格隔离，分层解析并同构承载设置与 Plugin，意图与运行态绝不混写。
domain : config
```

**背景：** 如果不同入口多头写配置、把全局与工作区配置混在同一写面，或者把运行态健康状态回写进配置文件，跨工作区配置与插件热加载很快会失控。

**目标一句话：** 全系统配置经唯一写门按作用域严格隔离，以分层同构模型统一承载设置与 Plugin，只表达用户意图、绝不混入运行态事实。

**必须做到：**
- **唯一写门与双写域隔离**：配置修改统一经过单一原子写入出口；全局写域与工作区写域从接口边界到设置界面严格分离、一一对应，互不越权串写。
- **分层解析与同构承载**：配置按内置默认、全局覆盖、工作区覆盖的清晰优先级解析，并用同一套同构模型管理通用设置、模型偏好（供模型域消费）以及 Plugin；核心运行配置与外部插件配置的生效边界分离，确保外部插件变更可实时热生效。
- **意图与运行态严格分离**：配置文档只记录用户期望状态（意图），绝不混入进程存活、连接健康检查或报错信息；真实运行态由各自归属模块以只读投影另行发布。

**绝对不做：**
- 绕过统一写门直接改写配置文件，或把全局与工作区写入混在同一接口或同一设置页里。
- 把运行态健康状态、进程存活或错误诊断回写进配置文档。
- 把模型协议编解码或流式契约揉进配置域。

**靠什么：**
- 依据：[SettingsWriter](src/config/settings_writer.rs#SettingsWriter)、[resolved.rs](src/config/resolved.rs)、[layer/mod.rs](src/config/layer/mod.rs)、[tools_config.rs](crates/litecode-retrieval/src/tools_config.rs)、[engines_api.rs](src/serve/engines_api.rs)
- 上层：[product-brief](knowledge/product-brief.md)
- 下层：[config-commit](knowledge/contracts/config/config-commit.md)、[config-layer](knowledge/contracts/config/config-layer.md)
- 相关：[llm](knowledge/domains/llm.md)、[workspace](knowledge/domains/workspace.md)、[tools](knowledge/domains/tools.md)
