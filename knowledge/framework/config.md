```node
node : config
status : enabled
domain : model-config
summary : 配置只有 SettingsWriter 一道写门，Global 与 Workspace 按 URL 隔离；配置只表达意图，运行态只是只读投影，永不回写文档。
x : 990
y : 350
w : 362
h : 337
```

**一句话**：UI、CLI、API 修改任何配置都只能走唯一写入门 `SettingsWriter`；Global 与 Workspace 是两套按 URL 隔离的写域，配置只写意图，运行态状态是只读投影，绝不反向回写配置文件。

**必须做到**：
- **双写域按 URL 隔离**：Global 写域挂 `/api/settings/*` 与 `/api/daemon/engines/retrieval`（DaemonState，经 `SettingsWriter` 落盘）；Workspace 写域挂 `/api/workspaces/{id}/settings/*`（按区 ServeState）。设置页据此拆成一块 Global 页 + 每工作区一页，页面与写域一一对应。
- **单调 generation 与就近覆盖**：两套写域各自维护单调递增的 generation（标记保存世代而非乐观锁）；解析时由 `ResolvedConfig` 按 `Builtin < Global < Workspace` 分层覆盖、就近生效；各工作区 Turn 异步独立，每次 Turn 开始前按双游标追平配置。
- **引擎意图与运行态分离**：Global 检索总开关走 `PUT /api/daemon/engines/retrieval`（经 `SettingsWriter`）；工作区级引擎启停意图写在 `.litecode/engines.json` 的 `desired` 字段；工具 readiness 从配置意图派生，而真实运行态与执行可用性另由 owner 发布只读投影。

**绝对不允许**：
- 绕过 `SettingsWriter` 直接写盘或另开旁路写入入口。
- 用 `?scope=` 查询参数把 Global 与 Workspace 混在同一个接口或同一个设置页里切换。
- 把运行态健康检查、进程存活或错误状态回写进配置文档。

契约展开：[config-commit](knowledge/contracts/config/config-commit.md)、[engine-lifecycle](knowledge/contracts/workspace/engine-lifecycle.md)、[provider-catalog](knowledge/framework/provider-catalog.md)。
上层：[engine-design](knowledge/design/engine-design.md)。
依据：[SettingsWriter](src/config/settings_writer.rs#SettingsWriter)、[resolved.rs](src/config/resolved.rs)、[engines_api.rs](src/serve/engines_api.rs)。
