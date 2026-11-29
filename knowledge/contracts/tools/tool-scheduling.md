```node
node : tool-scheduling
status : enabled
summary : 按工具声明的读写资源分批与加锁：读写冲突或工作区粗锁才互斥，读与读可并行，跨会话写冲突立刻报错。
x : 2124
y : 594
w : 398
h : 536
domain : tools-permission
```

**一句话：** 调度不靠猜，全看工具声明的 [Tool.effects](src/tool/trait_.rs#Tool.effects)（读哪些键、写哪些键）来决定分批并行和加锁。

**分批与加锁规则：**

- **按声明分批：** 声明了写资源（`effects.writes` 非空）的调用不并发，单独成批；未声明资源的老工具回落到 `is_concurrency_safe`（默认 `false` 串行）。合批时 [batch_conflicts_with](src/tool/executor.rs#batch_conflicts_with) 调用 [effects_conflict](src/tool/executor.rs#effects_conflict) 检查读写/写写重叠以及 `ResourceKey::Workspace` 粗锁——并非要求所有键都不同，两个只读调用读同一个文件可安全并行。[partition_tool_calls](src/tool/executor.rs#partition_tool_calls)
- **执行前两道锁：** 先过进程内读写门控 [ResourceGate.acquire](src/tool/resource_gate.rs#ResourceGate.acquire)（读共享、写独占、按键排序防死锁，无声明直接过）；再抢跨会话写锁 [WorkspaceWriteLock.try_acquire](src/tool/write_lock.rs#WorkspaceWriteLock.try_acquire)（覆盖所有非空 `effects.writes`），抢不到当场报 `resource busy` 并指出占锁会话，不排队干等。
- **长命令提前释锁：** 非只读 `exec_command` 声明写 `ResourceKey::Workspace`，但在子进程 spawn 成功后立即释放锁，不让后台或长跑命令阻塞整个工作区。

**不变量：** 同一资源同一时刻至多一个写者（跨会话亦然），写期间互斥读写；只读调用可并行。

上游：[tool-control-boundary](knowledge/contracts/tools/tool-control-boundary.md)。
下游：[tool-execution-context](knowledge/contracts/tools/tool-execution-context.md)、[tool-call-lifecycle](knowledge/contracts/tools/tool-call-lifecycle.md)。
