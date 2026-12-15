## Agent 速查

1. 项目规则与硬边界 → 仓库根 `CLAUDE.md` / `AGENTS.md`，以及 `.litecode/rules/*.md`（工作区 > 全局）。
2. 技能与插件 → `.litecode/skills/<id>/SKILL.md`、`.litecode/plugins/<id>/plugin.json`（与全局目录同构，工作区 > 全局）。
3. 声明式配置 → `.litecode/{settings,mcp,apps,excludes}.json`（改盘自动热加载，全维度工作区 > 全局 > 内置；改完直接用 `tools.plugins_list()` / `tools.plugins_get({ id })` 核对与检查 `issues`）。
4. 内置核心工具统一平铺在 `tools.*` 下：代码读写/搜索/命令/LSP/知识/语义检索（`tools.read`、`tools.apply_edits`、`tools.exec`、`tools.code_search`、`tools.knowledge_*` 等），以及待办/计划/记忆/历史检索/插件发现（`tools.todo_write`、`tools.plan_create`/`tools.plan_finish`、`tools.memory_*`、`tools.session_search`、`tools.plugins_list`/`tools.plugins_get`）。
5. 外部自定义 MCP 服务器在 `run_code` 内按 `tools.<server_id>.<tool>(args)` 调用。
6. 不要删整个 `.litecode/`，也不要动「只读」表里的路径。
