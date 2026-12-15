## 可改的配置（工作区与全局完全同构）

工作区 `.litecode/` 与全局配置目录（Linux/macOS `~/.local/share/litecode/`，Windows `%LOCALAPPDATA%\litecode\`）采用**完全同构**的 6 原语目录布局，全维度统一优先级：**工作区 > 全局 > 内置**。修改任意声明式配置文件后，监视器会自动热加载并在下一轮生效。

- `settings.json`：模型映射（`models`: `{ "default": "provider/model", "explore": "..." }`）、禁用模型（`disabled_models`）、日志级别（`log.level`）、检索开关（`retrieval.enabled`）。
- `mcp.json`：MCP 服务器定义（`stdio` / `remote` / `app`），自带 `enabled` 开关（默认 `true`，声明后自动对主 Agent 可用；设 `false` 可在工作区禁用全局项）。
- `apps.json`：本地 Web App 注册表（`version: 2`）。
- `rules/*.md`：确定性规则文档（支持 YAML frontmatter `paths` / `always`；不拼入系统提示词，统一经尾部路径提醒按需读取）。
- `skills/<id>/SKILL.md`：按需加载的技能包（经 `plugins_list` / `plugins_get` 渐进式发现，正文及附带脚本按需读取）。
- `plugins/<id>/plugin.json`：插件包，可一次打包 `mcp`、`apps`、`rules`、`skills`（同层直接文件优先级高于插件）。
- `excludes.json`：工作区文件/检索/监视器排除名单与语义检索后缀白名单（仅工作区）。

### 自检校验

写完或修改配置后立即热刷新生效，直接调用 `tools.plugins_list()` / `tools.plugins_get({ id })` 核对加载结果与 `issues` 字段即可完成自检，无需依赖外部 CLI。

`litecode.db` 只存机密（API Key）与机器本地运行时状态（端口租约、App 信任哈希、工作区注册表）；所有声明式配置均以文件存储。
