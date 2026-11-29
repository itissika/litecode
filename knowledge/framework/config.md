```node
node : config
status : enabled
domain : model-config
summary : config：唯一写入门（ConfigGate）；运行时状态是投影，永不写文档。
x : 990
y : 350
w : 362
h : 337
```

- 唯一写入门、双写域：UI / CLI / API 同一写面，拆分为 Global 写域与按 `WorkspaceId` 隔离的 Workspace 写域；各自维护单调 generation（表示保存世代而非乐观锁）。
- 作用域是 URL 维度、不是查询开关：Global 写域挂 `/api/settings/*`（DaemonState），Workspace 写域挂 `/api/workspaces/{id}/settings/*`（按区 ServeState），不存在 `?scope=`；设置界面因此是一块 Global 页面 + 每工作区一页，页面与写域一一对应。
- 配置是意图，运行态是投影：投影由 owner 发布、只读，永不回写文档；各工作区 Turn 生命周期异步独立，Turn 前按双游标追平配置。
- 分层覆盖：Builtin < Global < Workspace，就近生效。
- engines.json 表达引擎启停意图；工具 readiness 从配置意图派生，运行状态与执行可用性另由 owner 发布。

契约展开：[config-commit](knowledge/contracts/config/config-commit.md)、[engine-lifecycle](knowledge/contracts/workspace/engine-lifecycle.md)、[provider-catalog](knowledge/framework/provider-catalog.md)。
上层：[engine-design](knowledge/design/engine-design.md)。

- 唯一写入门 ConfigGate / SettingsWriter —— 见 [config-commit](knowledge/contracts/config/config-commit.md)；分层 Builtin < Global < Workspace 由 ResolvedConfig 兑现。
- 运行态是投影、永不写文档 —— 与 [config-commit](knowledge/contracts/config/config-commit.md) 一致，无旁路写入。
