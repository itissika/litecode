```node
node : plugin-progressive-loading
status : enabled
summary : Core 前缀只锁系统提示词与含 plugins.list/get 的核心工具面保缓存命中，规则路径合并为单条 reminder 按会话与压缩节点尾部追加，插件全维度懒加载按需展开。
domain : tools
```

**背景：** 模型前缀缓存（KV-Cache）依赖前缀字节严格不变，只要把规则、技能或动态外部工具放进系统提示词或顶层工具声明，每次装改插件都会击穿缓存；而若把多份规则拆成零散全文硬塞进对话，又会挤占上下文并冲散模型对当前任务的注意力权重。

**目标一句话：** 前缀永远只锁 Core（系统提示词 + 含 `plugins.list` / `plugins.get` 的核心工具声明），所有规则以单条路径清单在尾部按需追加，所有插件能力走按需展开与懒启动。

**必须做到：**
- **Core 前缀永久锁死**：系统提示词与核心工具声明（含常驻裸接口 `plugins.list` 与 `plugins.get`）在会话内永不因插件增删改而变化；Turn 内保护只锁 Core，除切换 Agent 或模型外绝不破坏前缀缓存。
- **规则合并为单条路径 reminder**：`AGENTS.md`、`CLAUDE.md` 与 `rules/*.md` 均不进系统提示词，由系统在首轮与每次 `compact` 后将所有适用规则路径收拢进**同一个 reminder item** 追加到用户请求尾部（中途变更时仅追加一次路径提醒），只给路径与简要范围，由 Agent 按需自读，避免多条全文冲爆注意力权重。
- **插件两步发现与按需懒启动**：通过 `plugins.list` 查看插件名称与简介，通过 `plugins.get` 展开目标插件的 `mcp` / `apps` / `rules` / `skills` 细节与路径；`mcp` 不进顶层工具声明，调用时懒启动且配置变更自动热重启（支持回合内配置即用）；`apps` 独立托管，零前缀开销。

**绝对不做：**
- 将插件目录、规则正文或动态外部 MCP 工具定义拼入系统提示词或顶层工具声明前缀。
- 将多份规则拆成一堆零散 reminder item 或无条件全量展开灌入上下文。
- 用进程级全局锁定阻塞外部插件的回合内加载与热就绪。

**靠什么：**
- 依据：[PluginManifest](src/config/layer/mod.rs#PluginManifest)、[RulesIndexStateProvider](src/runtime/context_providers.rs#RulesIndexStateProvider)、[run_list_in](src/tools/internal_mind/tools/plugins.rs#run_list_in)、[run_get_in](src/tools/internal_mind/tools/plugins.rs#run_get_in)、[McpConnectionPool](src/mcp/pool.rs#McpConnectionPool)、[definition_hash](src/mcp/pool.rs#definition_hash)、[AppService](src/apps/service.rs#AppService)
- 上层：[tools](knowledge/domains/tools.md)
- 相关：[plugins](knowledge/contracts/tools/plugins.md)、[plugin-authoring-loop](knowledge/contracts/tools/plugin-authoring-loop.md)、[context-delivery](knowledge/contracts/session-context/context-delivery.md)、[config-commit](knowledge/contracts/config/config-commit.md)
