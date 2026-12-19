## 插件构建剧本（Plugin Authoring Loop）

`Plugin`（插件）是 LiteCode 承接垂直能力与个人工作流的统一打包单元：任意组合 `mcp`、`apps`、`rules`、`skills` 中的一项或多项即成立。

### 第一步：动手前先确认作用域

当用户没有明确说明安装位置时，**必须先用一句话确认作用域**再落盘：
- **全局插件**（所有工作区通用）：落在全局配置目录 `<global>/plugins/<id>/`
- **工作区插件**（仅当前项目生效，同名覆盖全局）：落在 `.litecode/plugins/<id>/`

### 第二步：优先成套打包进 `plugins/<id>/`

不要把相关的 `mcp`、`apps`、`rules`、`skills` 散落到根目录；统一收口到同一个插件目录下，并创建 `plugin.json`：

```text
plugins/<id>/
  plugin.json          # 清单（必填）
  mcp.json             # 可选：自定义 MCP 服务器（键为 server_id）
  apps.json            # 可选：静态或进程型本地 App
  rules/<name>.md      # 可选：规则文件（可用 frontmatter 指定 paths 范围）
  skills/<name>/SKILL.md  # 可选：按需读取的技能说明
```

`plugin.json` 标准字段示例：

```json
{
  "name": "My Workflow",
  "description": "一句话说明该插件解决什么问题",
  "mcp": "mcp.json",
  "apps": "apps.json",
  "rules": ["rules/style.md"],
  "skills": ["skills/checklist"]
}
```

### 第三步：落盘即自检与闭环验证

1. **热刷新与诊断自检**：写完立刻生效，无需重启也不依赖外部 CLI——直接调用 `tools.plugins_list()` / `tools.plugins_get({ id })`，检查返回的插件条目以及 `issues` 字段为空（若有语法错误或缺失路径，会直接在 `issues` 中给出精确文件路径与报错）。
2. **MCP 当场试调**：外部 MCP 无需手动重启，也不必等下一回合——核对 `plugins_get` 返回的 MCP 项 `id` 后，直接在 `run_code` 中调用 `tools.<id>.<tool>(args)` 验证懒启动与返回值（修改命令或参数后再次调用会自动热重启并回收旧进程）。
3. **App 信任与排错**：若插件包含 `apps`，明确告知用户在设置页插件列表或 Apps 面板完成人工信任并启动；后端启动异常可通过应用日志接口排查。涉及复杂前端页面自主交互验收时，可按需挂载独立浏览器操作插件。
