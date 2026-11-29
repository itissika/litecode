```node
node : engine-lifecycle
status : enabled
domain : ide-substrate
summary : 引擎拆清全局检索总开关与工作区启用意图、运行态及索引态，工作区不能停掉全局共享的 embed-worker。
x : 756
y : 710
w : 416
h : 414
```

**一句话：** 引擎「想不想开」「跑没跑起来」「索引好没好」是三件不同的事，且全局共享的检索基座与单工作区的索引/LSP 必须分层管理。

**必须做到：**

- 配置意图与运行状态分离：配置只表达是否启用，owner 持有运行状态（`Idle` / `Warming` / `Warm` / `Failed` / `Stopped`）；工具绑定不接管生命周期，显式刷新只能请求启动或维护，不能反向改配置。
- 索引状态独立于启停配置：语料是否需要构建或更新由索引自己判断，对消费方暴露的「可用性」是派生视图，不是配置项。
- 工具可见性与执行门解耦：工具能不能被看到由目录和 agent 绑定决定；执行时由门闸按运行态和索引态决定等待或报错，不拿旧索引假装成功。
- code 与 session 两类检索门彼此解耦：code 检索同时要求引擎运行且索引可用；session 语义检索只要求共享 `embed-worker` 处于 `Warm`，索引滞后只影响召回，命中后仍回原文核对。
- 全局与工作区双层分面：
  - **全局维度**：通过 `GET /api/daemon/engines` 查看全局检索开关（`retrieval_enabled` / `retrieval_accepted`）、Embedding 模型安装态与共享 `embed-worker` 存活/PID，通过 `PUT /api/daemon/engines/retrieval` 切换全局检索总开关；共享 `embed-worker` 独立于任意工作区存亡，带版本握手与优先队列。
  - **工作区维度**：由本区 `.litecode/engines.json` 的 `desired` 表达本区启用意图，按区管理 code-search 索引进度与本区 LSP 实例，支持空闲回收 / LRU 休眠及逐工作区 `stop_all` 收口。
- 人类界面与 agent 消费同一份工作区 owner 的状态与数据；界面只读投影，不反向伪造生命周期。

**绝对不允许：**

- 把「启用意图」「运行态」「索引就绪」压成单个布尔值。
- 让单个工作区关闭、休眠或 `stop_all` 时顺手杀掉全局共享的 `embed-worker`。
- 按工作区数量线性复制重型 Embedding 推理进程，或把单工作区运行态冒充全局状态。
- 在索引不可用时静默返回陈旧结果假装检索成功。

契约展开：[lsp-hub-lifecycle](knowledge/contracts/workspace/lsp-hub-lifecycle.md)、[process-lifetime](knowledge/contracts/workspace/process-lifetime.md)。
上层：[config](knowledge/framework/config.md)、[engine-design](knowledge/design/engine-design.md)。
依据：[mod.rs](src/engines/mod.rs)、[status_view.rs](src/engines/status_view.rs)、[get_engines](src/serve/engines_api.rs#get_engines)、[put_global_retrieval](src/serve/engines_api.rs#put_global_retrieval)。
