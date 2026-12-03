### `mcp.json`

**干什么。** 本工作区 MCP 服务器（可覆盖同名全局项），支持三种传输：`stdio`（默认）、`remote`（Streamable HTTP URL）和 `app`（进程内直连当前工作区已启动的本地 App）。

**怎么改。** 设置页增删改、App 详情页「工作区 MCP 接入」一键保存，或按格式编辑 `.litecode/mcp.json`。`id` 必须匹配 `[a-z][a-z0-9_]*` 且不能与内置工具撞名。

**格式。** `version` 为 `1`；`timeout` 单位秒，省略或 `0` 默认 60。`stdio` 子进程 cwd 为工作区根。

```json
{
  "version": 1,
  "servers": {
    "<stdio_id>": {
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

**怎么生效。** 下一个 turn 开始时读盘生效，进行中的 turn 不受影响。

**怎么验证。** 调用 `workspace.refresh()` 校验配置；启用后在 `run_code` 内通过 `tools.mcp_<id>.<tool>(args)` 调用。

**下一步。** 写好定义还不够：需要人类在设置页 **Agents** 里打开 `mcp_<id>`（审阅开关，不要替人打开）。未打开时 `workspace.status()` 会把它列成 off for you，并补一句：只有你这次真的需要它，才去找人打开；否则不要提。
