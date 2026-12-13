## Apps（本地应用）

Apps 面板分两类应用：

- **内置应用**：LiteCode 一键安装、卸载、管理全局运行时目录，附带离线说明与官方仓库链接。
- **外置应用**：用户或 Agent 在注册表中声明的本地 Web 应用；LiteCode 只负责启动进程或提供静态站点并嵌入面板。

远程工作区不显示 Apps。

### 架构与数据边界

- **全局安装目录**：`<全局数据>/apps/<id>/app/`，卸载只删除程序与安装日志，不碰工作区数据。
- **全局安全与租约**：信任哈希与端口租约存储在 `litecode.db`（`app_trust`、`app_ports`）。
- **工作区业务数据**：所有应用的数据统一隔离在 `<workspace>/.litecode/apps/<id>/`，首次启动时自动创建目录及内置初始文件。

### 注册表（`version: 2`）

- 工作区：`.litecode/apps.json`
- 全局：Windows 为 `%LOCALAPPDATA%\litecode\apps.json`，macOS / Linux 为 `~/.local/share/litecode/apps.json`
- 合并优先级：**工作区 > 全局 > 内置**（工作区可覆盖同名全局/内置 App；支持由 `plugins/<id>/plugin.json` 贡献）。

外置进程示例：

```json
{
  "version": 2,
  "apps": {
    "my-server": {
      "name": "My Server",
      "description": "A loopback-only local server.",
      "category": "general",
      "icon": "🛠️",
      "permissions": ["clipboard-write"],
      "launch": {
        "kind": "process",
        "command": "node",
        "args": ["server.js", "--port", "{port}", "--data", "{data}"],
        "cwd": "tools/server",
        "port": "auto",
        "url": "http://127.0.0.1:{port}/",
        "ready_path": "/health",
        "timeout_ms": 30000
      }
    }
  }
}
```

静态站点示例：

```json
{
  "version": 2,
  "apps": {
    "my-site": {
      "name": "My Site",
      "description": "A static web app in this workspace.",
      "category": "design",
      "icon": "🎨",
      "permissions": ["file-system", "clipboard-read", "clipboard-write"],
      "launch": { "kind": "static", "dir": "dist", "spa": true }
    }
  }
}
```

### 字段

- 必填：`name`、`description`、`category`、`icon`（emoji、`phosphor:` 或 `data:image/` base64）、`launch`。
- 选填：`description_i18n`、`repo`（https）、`docs`（https）、`single_instance`、`permissions`、`mcp`。
- `category`：`data` / `analysis` / `document` / `design` / `image` / `video` / `audio` / `task` / `general`。
- `permissions`：`microphone`、`camera`、`clipboard-read`、`clipboard-write`、`fullscreen`、`file-system`（File System Access API，仅限 loopback origin）。
- `mcp`：`{ "path": "/mcp/{endpoint}", "token_header": "xc-mcp-token", "server_id": "nocodb" }`。

### 启动、端口与工作区文件直通

- `launch.kind: "process"`：
  - `args`、`cwd`、`env`、`url`、`ready_path` 支持 `{workspace}`、`{port}`、`{data}`（展开为 `<workspace>/.litecode/apps/<id>` 并自动建目录）；`{appdir}` 仅限内置应用。
  - `port: "auto"`（默认）按 `(workspace, app)` 在 `litecode.db` 持久化租约端口，跨重启保持同一 Origin（浏览器存储不丢失）且多工作区互不冲突，无需硬编码固定端口。
  - `url` 必须指向 loopback `http`；启动后校验未监听 LAN 接口。
- `launch.kind: "static"`：
  - 同样使用持久化租约端口；目录不存在或非 SPA 缺 `index.html` 直接报错。
  - **工作区文件直通（同源 API）**：静态站点原生挂载 `/_litecode/files`，严格沙箱在 `<workspace>/.litecode/apps/<id>/`：
    - `GET /_litecode/files`：递归列出文件清单 `{ files: [{ path, size, modified_ms }] }`。
    - `GET /_litecode/files/<path>`：读取文件。
    - `PUT /_litecode/files/<path>`：写入文件（上限 64 MiB，自动建父目录）。
    - `DELETE /_litecode/files/<path>`：删除文件。
    纯前端应用可直接用 `fetch("/_litecode/files/...")` 读写工作区文件，无需自建后端，Agent 也可直接读写同一批文件。
- 桌面端从应用视图下载/导出文件时，保存对话框默认定位到当前工作区根目录。

### 接入应用自带 MCP

应用若提供本地 Streamable HTTP MCP 端点（如 NocoDB），在工作区 `.litecode/mcp.json` 中使用原生 `app` 传输，Daemon 进程内直连活端口（无需子进程桥接脚本）：

```json
{
  "version": 1,
  "servers": {
    "nocodb": {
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

### 信任与外置推荐

- 内置应用直接可信；外置应用首次启动前须由人类在面板确认信任预览（按工作区记录在 `litecode.db`，绑定 `launch`、`single_instance`、`permissions` 哈希）。
- 收到外置推荐安装请求时：确认安装目录（不要写进 `<全局数据>/apps/`）→ 准备依赖 → 写 `.litecode/apps.json` → 请人类在面板确认信任并启动。
