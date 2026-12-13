### `mcp.json`

**干什么。** 声明 MCP 服务器（工作区 `.litecode/mcp.json` 与全局 `mcp.json` 同构，同名时工作区覆盖全局）。支持三种传输：`stdio`（默认）、`remote`（Streamable HTTP URL）和 `app`（进程内直连当前工作区已启动的本地 App）。

**默认即生效。** 每个条目支持 `"enabled": true | false`（省略默认 `true`）。声明且启用的服务器会自动对主 Agent 可用，无需人工二次绑定；若需在当前工作区关闭某个全局 MCP，只需在工作区 `mcp.json` 中对该 ID 设 `"enabled": false`。

**格式。** `version` 为 `1`；`timeout` 单位秒，省略或 `0` 默认 60。`stdio` 子进程 cwd 为工作区根。

```json
{
  "version": 1,
  "servers": {
    "<stdio_id>": {
      "enabled": true,
      "command": "npx",
      "args": [],
      "env": {},
      "transport": { "type": "stdio" },
      "timeout": 60
    },
    "<app_id>": {
      "transport": {
        "type": "app",
        "app_id": "nocodb",
        "path": "/mcp/<endpoint>",
        "headers": { "xc-mcp-token": "<token>" }
      },
      "timeout": 60
    }
  }
}
```

**怎么生效与调用。** 监视器自动热加载，下一个 turn 生效；启用后在 `run_code` 内通过对称命名空间 `tools.<id>.<tool>(args)` 调用（内置服务器为 `tools.coding.*`、`tools.mind.*` 与 `tools.retrieval.*`）。
