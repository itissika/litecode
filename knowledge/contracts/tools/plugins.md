```node
node : plugins
status : enabled
summary : 插件（Plugin）是面对自定义能力的全面升级：任意组合 mcp/apps/rules/skills 即成立，构建全部由agents代劳，一句话就能创建一套agent原生工作体系
domain : tools
```

**背景：** 个人工作流和垂直能力往往需要工具、界面、规则与技能配合才能跑通；如果这些能力零散分布、概念不统一，既不利于整体复用，也无法让 Agent 端到端代劳构建。

**目标一句话：** `Plugin`（插件）是 LiteCode 承接垂直能力与个人工作流的唯一打包与管理单元——包含 `mcp` / `apps` / `rules` / `skills` 中任意一项或多项即成立，由 Agent 按需构建并在单一二级列表里统一管理。

**必须做到：**
- **四维能力任意组合即成立**：通过 `plugins/<id>/plugin.json`（`PluginManifest`）按需打包 `mcp`、`apps`、`rules`、`skills` 中的任意一项或多项；启用或停用按插件整包生效。
- **概念与入口唯一统一**：全链路统一命名为 **`Plugin`（插件）**；设置页有且仅有一个二级嵌套列表——一级看插件包与总开关，二级看插件内含的各维能力与运行态。
- **双域同构、工作区优先**：全局与工作区采用同一套目录形态与解析规则，同名插件或能力项按「工作区 > 全局」就近覆盖，内核核心能力独立于插件之外。
- **Agent 原生构建**：插件的规划、组装与落盘由 Agent 代劳完成，配合渐进式加载与懒启动实现配置即用。
- **职责严格归属 LiteCode 本体**：插件解析、`plugins_list` / `plugins_get` 发现接口、规则路径投递与外部 MCP 托管全部归属 LiteCode 主进程，零侵入独立的 `litecode-codemode` 与 `litecode-tools` crate。

**绝对不做：**
- 为同一套能力体系另造「扩展 / 拓展」等平行名词，或在设置中把 `mcp`、`apps` 等拆成相互割裂的独立入口。
- 把具体垂直业务硬编码进内核，或要求用户退回纯手工零散拼装配置。
- 允许插件覆盖或替换内核核心能力。

**靠什么：**
- 依据：[PluginManifest](src/config/layer/mod.rs#PluginManifest)、[load_plugins_into](src/config/layer/mod.rs#load_plugins_into)、[LayerConfig](src/config/layer/mod.rs#LayerConfig)、[run_list_in](src/tools/internal_mind/tools/plugins.rs#run_list_in)、[run_get_in](src/tools/internal_mind/tools/plugins.rs#run_get_in)、[ExtensionsSection](web/src/dockview/panels/settings/ExtensionsSection.tsx#ExtensionsSection)
- 上层：[tools](knowledge/domains/tools.md)
- 相关：[plugin-progressive-loading](knowledge/contracts/tools/plugin-progressive-loading.md)、[plugin-authoring-loop](knowledge/contracts/tools/plugin-authoring-loop.md)、[config-layer](knowledge/contracts/config/config-layer.md)、[product-brief](knowledge/product-brief.md)
