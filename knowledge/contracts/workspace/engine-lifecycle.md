```node
node : engine-lifecycle
status : enabled
domain : ide-substrate
summary : 引擎契约：desired、运行 state、索引状态与工具可见性各有含义；code/session 执行门解耦。
x : 756
y : 710
w : 416
h : 414
```

**主张：** 是否启用、是否运行、数据是否就绪不能压成一个布尔值。

- 意图与状态分离：配置表达启用意图，owner 持有运行状态（Idle / Warming / Warm / Failed / Stopped）；工具绑定不拥有生命周期，显式刷新只能请求启动或维护，不能反向开配置。
- 索引状态独立：语料是否需要构建或更新是索引自己的事；可用性是面向消费者的派生视图，不是配置。
- 门闸与可见性解耦：工具可见性只由目录候选与 agent 绑定决定；执行门在消费时按运行与索引状态给出等待或失败，不拿旧索引假装成功。
- 两类语料各自独立：code 与 session 的执行门解耦——code 门同时要运行与索引可用；session 语义门只要求共享 worker Warm，滞后只损召回，命中仍回真源水合。
- 多消费者共享与内存收口：人类界面与 agent 消费同一工作区 owner 的状态与数据；界面只能读投影，不能回写意图或伪造生命周期。重型 Embedding 推理基座跨工作区全局共享（独立于任意工作区存亡，带版本握手与优先队列），工作区级索引与 LSP 实例严格隔离并具备空闲回收/LRU 休眠及逐工作区 `stop_all` 收口，禁止 N 工作区线性堆叠重型引擎内存。
- 两个维度、两套面：全局维度是 `GET /api/daemon/engines`，只报安装级资产（Embedding 模型安装态、共享 `embed-worker` 存活与 pid、`webfetch` / `websearch` 共享引擎）；工作区维度按区报 `engines.json` 启停意图、code-search 索引进度与计数、本区 LSP 实例。全局资产不按区复制，工作区运行态不冒充全局，界面读投影不回写。

契约展开：[lsp-hub-lifecycle](knowledge/contracts/workspace/lsp-hub-lifecycle.md)、[process-lifetime](knowledge/contracts/workspace/process-lifetime.md)。
上层：[config](knowledge/framework/config.md)、[engine-design](knowledge/design/engine-design.md)。
依据：[mod.rs](src/engines/mod.rs)、[status_view.rs](src/engines/status_view.rs)、[engines_api.rs](src/serve/engines_api.rs#get_engines)。
