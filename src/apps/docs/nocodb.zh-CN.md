# NocoDB

Airtable 风格的本地数据库界面。LiteCode 把固定版本的 NocoDB 安装到托管目录，并在 loopback 启动。

- 数据保存在当前工作区的 `.litecode/apps/nocodb/`，每个工作区独立分配持久端口，重启不掉登录态。
- 首次安装会下载 npm 包，之后启动很快。
- 卸载会删除应用目录，但保留工作区数据。
- 数据库和表格在应用自己的界面里创建。
- 要用 agent 读写这些表：在下方「工作区 MCP 接入」粘贴 NocoDB 的 MCP URL 与 Token 即可自动写入当前工作区 `.litecode/mcp.json`（使用 `litecode app-mcp` 动态解析端口，重启无需改配置）；保存后需在设置 → Agents 中手动开启 `mcp_nocodb`。
