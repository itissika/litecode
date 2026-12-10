## Agent 速查

1. 项目规则 → 仓库根 `CLAUDE.md` / `AGENTS.md`（后者不会自动建）。
2. 排除 / MCP → 「可改的配置」或设置页。第三方 MCP 写好定义后，等人在 Agents 里打开。
3. 待办 / 计划 / 记忆 / 知识 / 历史会话 → `tools.mind.*`（`todo_write`、`plan_create`/`plan_finish`、`memory_*`、`knowledge_*`、`session_search`）。
4. 代码读写 / 搜索 / 命令 / LSP → `tools.coding.*`。
5. 不要删整个 `.litecode/`，也不要动「只读」表里的路径。
