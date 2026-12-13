## Agent 速查

1. 项目规则与硬边界 → 仓库根 `CLAUDE.md` / `AGENTS.md`，以及 `.litecode/rules/*.md`（工作区 > 全局）。
2. 技能与插件 → `.litecode/skills/<id>/SKILL.md`、`.litecode/plugins/<id>/plugin.json`（与全局目录同构，工作区 > 全局）。
3. 声明式配置 → `.litecode/{settings,mcp,apps,excludes}.json`（改盘自动热加载，全维度工作区 > 全局 > 内置；改完可用 `litecode config validate` 自检）。
4. 待办 / 计划 / 记忆 / 知识 → `tools.mind.*`（`todo_write`、`plan_create`/`plan_finish`、`memory_*`、`knowledge_*`）。
5. 语义与历史检索 → `tools.retrieval.*`（`code_search`、`session_search`）。
6. 代码读写 / 搜索 / 命令 / LSP → `tools.coding.*`。
7. 不要删整个 `.litecode/`，也不要动「只读」表里的路径。
