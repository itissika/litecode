```node
node : tool-pipeline
status : enabled
summary : 公共工具执行管线：唯一能力目录准入、按资源声明分批加锁、合作式取消、超时止损与执行相位切换。
domain : tools
x : 990
y : 548
```

**背景：** 工具来自内置、子代理、Custom 与 MCP 四路，若各自拼清单、靠猜并发或任由长命令锁死工作区，就会出现设置页与运行态不一致、并发写破坏文件以及取消/超时行为失控。

**目标一句话：** 所有工具调用经同一条管线完成唯一目录准入、按声明分批加锁与执行期生命周期管控，绝不旁路。

**必须做到：**
- **唯一目录与配置意图显隐**：全局只构建一份能力目录，成员名只归先注册主人，撞名报错并使后者失效不拖垮整轮；`exec` 能力卡统一拥有 `exec_command` 与 `stop_command`；`code_search` 按 `global_retrieval_enabled` 与工作区 `desired`、`lsp` 按工作区 `desired` 在 turn 组装期过滤；设置页与 Agent 面板同取 `GET /api/settings/available-tools` 投影。
- **按声明分批并发**：按 `Tool.effects` 声明的读写资源键分批，写资源非空单独成批，未声明资源的老工具回落 `is_concurrency_safe`（默认串行）；合批仅互斥读写/写写重叠与 `ResourceKey::Workspace` 粗锁，同文件只读调用可并行。
- **双层加锁与长命令早释**：执行前先过进程内 `ResourceGate`（读共享、写独占、按键排序防死锁），再抢跨会话 `WorkspaceWriteLock`（覆盖所有非空 `effects.writes`，抢不到立刻报 `resource busy` 并指出占锁会话，不排队）；非只读 `exec_command` 在子进程 spawn 后立即释锁，`stop_command` 仅限本会话且归 `exec` 直接放行。
- **前置拦截与合作式取消**：同 step 任一调用状态不完整或整轮已取消时整组不执行，直接补中断输出；取消仅发令牌并逐个 `join` 剩余任务落地，不按工具特判也不粗暴 `abort` 丢弃。
- **超时止损、完成优先与相位**：超时先发子取消令牌等待收尾，嵌套在 `run_code` 内的工具受 `MAX_NESTED_TOOL_TIMEOUT`（600s）封顶；已提交结果赢过超时，晚到取消不覆盖已完成结果；进入执行切 `ExecutingTools` 相位，权限应答后（含拒绝）回到执行相位，仅中止转取消。

**绝对不做：**
- 各自翻配置拼第二份工具目录，或让撞名自定义工具顶掉已注册内置工具。
- 在公共管线外绕过 `ResourceGate` / `WorkspaceWriteLock` 执行写操作，或把取消/超时当成底层工作必已停止的保证。
- 用晚到的取消覆盖已完成结果，或另建逐调用状态机替代执行相位。

**靠什么：**
- 依据：[capability_catalog](src/tool/capability.rs#capability_catalog)、[push_capability](src/tool/capability.rs#push_capability)、[build_tool_list_with_resolution](src/tool/registry.rs#build_tool_list_with_resolution)、[available_tools_payload_in](src/tool/availability.rs#available_tools_payload_in)、[partition_tool_calls](src/tool/executor.rs#partition_tool_calls)、[batch_conflicts_with](src/tool/executor.rs#batch_conflicts_with)、[effects_conflict](src/tool/executor.rs#effects_conflict)、[ResourceGate.acquire](src/tool/resource_gate.rs#ResourceGate.acquire)、[WorkspaceWriteLock.try_acquire](src/tool/write_lock.rs#WorkspaceWriteLock.try_acquire)、[run_tool](src/tool/executor.rs#run_tool)、[effective_tool_timeout](src/tool/executor.rs#effective_tool_timeout)、[MAX_NESTED_TOOL_TIMEOUT](src/tool/executor.rs#MAX_NESTED_TOOL_TIMEOUT)、[ToolPipeline.join_tool_handle](src/tool/pipeline.rs#ToolPipeline.join_tool_handle)、[function_call_must_not_execute](src/agent/core.rs#function_call_must_not_execute)、[interrupted_outputs](src/agent/core.rs#interrupted_outputs)、[execute_tools](src/runtime/exec.rs#execute_tools)、[PhasePermissionSink.leave_phase](src/runtime/phase.rs#PhasePermissionSink.leave_phase)、[colliding_custom_name_cannot_drop_the_builtin_tool](src/tool/registry.rs#colliding_custom_name_cannot_drop_the_builtin_tool)、[duplicate_member_names_are_reported_not_merged](src/tool/capability.rs#duplicate_member_names_are_reported_not_merged)、[committed_result_wins_over_tool_timeout](src/tool/executor.rs#committed_result_wins_over_tool_timeout)、[blocking_tool_is_interrupted_by_pipeline_timeout](src/tool/executor.rs#blocking_tool_is_interrupted_by_pipeline_timeout)
- 上层：[tools](knowledge/domains/tools.md)
- 相关：[tool-call-contract](knowledge/contracts/tools/tool-call-contract.md)、[tool-authorization](knowledge/contracts/tools/tool-authorization.md)、[tool-result-delivery](knowledge/contracts/tools/tool-result-delivery.md)、[tool-output-shaping](knowledge/contracts/tools/tool-output-shaping.md)、[model-config](knowledge/domains/model-config.md)、[client-ux](knowledge/domains/client-ux.md)
