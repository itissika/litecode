```node
node : config-layer
status : enabled
summary : 全局与工作区共享同一套同构配置层（mcp/apps/rules/skills 与 settings），Plugin 将四类能力任意组合打包并按「工作区 > 全局」覆盖。
domain : config
```

**背景：** 过去 MCP、Apps、Rules、Skills 与模型设置在全局和工作区各自演化，既导致前端设置页与后端目录结构分裂，也让一组相关的插件能力难以按包复用和整体启停。

**目标一句话：** 全局与工作区共用同一套同构配置层（`LayerConfig`），统一承载 `mcp` / `apps` / `rules` / `skills` 四类能力与 `settings`；`Plugin` 将四类能力任意组合打包，按「工作区 > 全局」就近覆盖。

**必须做到：**
- **四类原子能力 + 插件打包与优先级**：全局与工作区共享完全一致的目录布局（`mcp.json`、`apps.json`、`rules/`、`skills/`、`settings.json` 与 `plugins/`）；每个 `plugins/<id>/plugin.json`（`PluginManifest`）可包含四类能力中的任意一项或多项，同层内散放声明覆盖插件包，跨层按「工作区 > 全局」覆盖。
- **启停权归人类设置页**：插件整包支持 `enabled` 开关，仅由人类在设置页管理；已停用插件不展开入生效层，对 Agent 插件发现面不可见。
- **按 URL 严格分域**：全局层经 `/api/settings/layer/*` 读写，工作区层经 `/api/workspaces/{id}/settings/layer/*` 读写，前端插件与设置页与写域一一对应。
- **容错加载与显式错误**：单条插件或规则解析失败记录为结构化 `LayerError`，不拖垮整层配置加载，并原样投影给设置页呈现。

**绝对不做：**
- 为全局和工作区发明两套互不兼容的 rules / skills / plugins 存储格式。
- 用 `?scope=` 查询参数把双层写入混在同一接口里。

**靠什么：**
- 依据：[LayerConfig](src/config/layer/mod.rs#LayerConfig)、[LayerSource](src/config/layer/mod.rs#LayerSource)、[load_layer](src/config/layer/mod.rs#load_layer)、[McpFile](src/config/layer/mod.rs#McpFile)、[RuleDoc](src/config/layer/mod.rs#RuleDoc)、[SkillEntry](src/config/layer/mod.rs#SkillEntry)、[PluginManifest](src/config/layer/mod.rs#PluginManifest)
- 上层：[config](knowledge/domains/config.md)
- 相关：[config-commit](knowledge/contracts/config/config-commit.md)、[plugins](knowledge/contracts/tools/plugins.md)
