```node
node : tool-call-lifecycle
status : enabled
summary : 负责分批执行、合作式取消信号、超时止损与执行相位；结果排序与落库归交付契约。
x : 2124
y : 918
w : 470
h : 531
domain : tools-permission
```

**目标：** 界定一次调用在执行期的生命周期——按批执行、发出取消信号、按预算超时止损并维护执行相位；结果配对、顺序回放与落库一致性归 [tool-result-delivery](knowledge/contracts/tools/tool-result-delivery.md)。

**必须做到：**

- **前置拦截：** 同一 step 中任一调用状态不完整或整轮已取消时，整组不执行，直接补中断输出收尾。
- **合作式取消：** 取消只是信号，框架发令牌并等待落地，不按工具类型特判；批内发现取消时逐个 `join` 剩余任务，不粗暴 `abort` 丢弃。
- **超时止损与嵌套封顶：** 工具超时先发子取消令牌让工具收尾并等待落地；已提交的结果赢过超时，未提交才按超时返回错误。嵌套在 `run_code` 内的工具超时额外受 [MAX_NESTED_TOOL_TIMEOUT](src/tool/executor.rs#MAX_NESTED_TOOL_TIMEOUT)（600s）封顶，不得长于外层 run 上限。[effective_tool_timeout](src/tool/executor.rs#effective_tool_timeout)
- **完成优先与相位切换：** 工具 future 一旦返回即成结果，晚到的取消不覆盖已完成结果；进入执行发 `ExecutingTools` 相位，权限应答后（含拒绝）回到执行相位，仅中止才转取消，不另建逐调用状态机。

**绝对不做：**

- 把取消或超时当成「底层工作一定已停止」的保证。
- 用晚到的取消覆盖已经完成的结果。

依据：[function_call_must_not_execute](src/agent/core.rs#function_call_must_not_execute)、[interrupted_outputs](src/agent/core.rs#interrupted_outputs)、[run_tool](src/tool/executor.rs#run_tool)、[ToolPipeline.join_tool_handle](src/tool/pipeline.rs#ToolPipeline.join_tool_handle)、[execute_tools](src/runtime/exec.rs#execute_tools)、[PhasePermissionSink.leave_phase](src/runtime/phase.rs#PhasePermissionSink.leave_phase)、[committed_result_wins_over_tool_timeout](src/tool/executor.rs#committed_result_wins_over_tool_timeout)、[blocking_tool_is_interrupted_by_pipeline_timeout](src/tool/executor.rs#blocking_tool_is_interrupted_by_pipeline_timeout)。

父节点：[tool-call-contract](knowledge/contracts/tools/tool-call-contract.md)。
相关：[tool-scheduling](knowledge/contracts/tools/tool-scheduling.md)、[tool-result-delivery](knowledge/contracts/tools/tool-result-delivery.md)、[tool-execution-context](knowledge/contracts/tools/tool-execution-context.md)。
