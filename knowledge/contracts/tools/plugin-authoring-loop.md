```node
node : plugin-authoring-loop
status : enabled
summary : 由内置 customize-litecode 引导 Agent 先问作用域、再按需打包四维能力进 plugins/<id>/、自检校验并闭环验证，一句话落地一套工作体系。
domain : tools
```

**背景：** 用户用一句话描述需求时，往往不会主动交代「装全局还是装当前项目」，如果缺少清晰引导，Agent 要么瞎猜作用域，要么把规则、脚本、MCP 散写得到处都是，做完也不验证能不能跑通。

**目标一句话：** 内置 `customize-litecode` 作为插件构建的总剧本，引导 Agent「先定作用域 → 成套打包 → 自动校验 → 就绪闭环」，让用户只用一句话就能拿到能直接开工的插件。

**必须做到：**
- **动手前先问清作用域**：当用户没有明确指定时，Agent 先用一句话确认是做成「全局通用插件」（所有项目都能用）还是「当前工作区插件」（只服务这个仓库），再决定落盘位置。
- **优先成套收口进 `plugins/<id>/`**：根据需求按需组合 `mcp`、`apps`、`rules`、`skills`，统一收进同一个插件目录并配齐 `plugin.json`，不把零散文件铺满根目录。
- **热刷新自检与闭环验证**：配置落盘即热生效，不依赖外部 CLI——写完直接用 `plugins_list` / `plugins_get` 核对加载结果并确认 `issues` 诊断字段为空；含 `mcp` 时当场在 `run_code` 中试调验证；含 `apps` 时给出明确的信任与启动引导并通过日志排查启动异常。

**绝对不做：**
- 未向用户确认作用域就擅自猜测落盘到全局或工作区。
- 把同一插件的能力零散写满根目录，或写完配置不做校验与试调就直接交付。
- 为自定义 App 绕过人工信任确认，或把重型浏览器引擎硬塞进 LiteCode 内核（复杂前端自主验收按需挂载独立浏览器插件）。

**靠什么：**
- 依据：[WORKSPACE_README](src/config/guides.rs#WORKSPACE_README)、[PLUGINS](src/config/guides.rs#PLUGINS)、[AppService](src/apps/service.rs#AppService)
- 上层：[tools](knowledge/domains/tools.md)
- 相关：[plugins](knowledge/contracts/tools/plugins.md)、[plugin-progressive-loading](knowledge/contracts/tools/plugin-progressive-loading.md)、[config-layer](knowledge/contracts/config/config-layer.md)
