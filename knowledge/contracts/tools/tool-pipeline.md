```node
node : tool-pipeline
status : enabled
summary : 所有工具统一走公共执行管线：唯一能力目录准入、按读写声明自动分批并发加锁、合作式取消与超时止损。
x : 990
y : 548
domain : tools
```

**背景：** 工具来自内置能力、子代理/Bot 和外部插件，如果各自拼目录、靠猜决定并发，或者任由一条长命令把整个工作区锁死，很快就会撞出目录漂移、并发写坏文件和取消失控。

**目标一句话：** 所有工具调用必须经过同一条执行管线，统一完成能力目录准入、按资源声明安全并发、合作式取消与超时止损，绝不旁路。

**必须做到：**
- **唯一能力目录与冻结核心面**：全局只构建一份能力目录，先注册者占名，撞名只让后者失效不拖垮整轮；核心工具面永久冻结，外部插件在代码执行期按需解析；像语义检索这类依赖外部条件的能力，不可用时直接从工具面摘除。
- **按读写声明自动分批并发**：工具只需声明自己读或写哪些资源，管线自动把无冲突的只读调用合并并行、把写操作隔离串行，并按固定顺序加锁防死锁；未声明资源的老工具保守按串行处理，长命令在子进程拉起后尽快释放写锁。
- **合作式取消与超时止损**：同一步里只要有调用不完整或整轮已取消，整组直接跳过并补中断结果；取消与超时通过取消信号通知任务优雅收尾，不粗暴强杀丢状态；已经提交的结果优先于晚到的取消或超时。
- **执行状态相位清晰**：进入工具执行阶段统一切换状态，等待权限确认后回到执行态，仅在用户中止时转取消，不另建零散的逐调用状态机。

**绝对不做：**
- 各自翻配置拼第二份工具目录，或让外部插件顶掉已注册的内置核心工具。
- 绕过公共管线与资源锁直接执行写操作，或把发出取消/超时当成底层任务必已停止的保证。
- 让晚到的取消覆盖已经提交的结果，或另造一套逐调用状态机替代执行相位。

**靠什么：**
- 依据：[capability_catalog](src/tool/capability.rs#capability_catalog)、[push_capability](src/tool/capability.rs#push_capability)、[build_tool_list_with_resolution](src/tool/registry.rs#build_tool_list_with_resolution)、[available_tools_payload_in](src/tool/availability.rs#available_tools_payload_in)、[partition_tool_calls](src/tool/executor.rs#partition_tool_calls)、[batch_conflicts_with](src/tool/executor.rs#partition_tool_calls)、[effects_conflict](src/tool/executor.rs#partition_tool_calls)、[execute_tool_call](src/tool/executor.rs#execute_tool_call)、[check_plan_file_only](src/permission/engine.rs#check_plan_file_only)、[run_tool](src/tool/executor.rs#run_tool)、[effective_tool_timeout](src/tool/executor.rs#effective_tool_timeout)、[MAX_NESTED_TOOL_TIMEOUT](src/tool/executor.rs#MAX_NESTED_TOOL_TIMEOUT)、[ToolPipeline.join_tool_handle](src/tool/pipeline.rs#ToolPipeline.join_tool_handle)、[function_call_must_not_execute](src/agent/core.rs#function_call_must_not_execute)、[interrupted_outputs](src/agent/core.rs#interrupted_outputs)、[execute_tools](src/runtime/exec.rs#execute_tools)、[PhasePermissionSink.leave_phase](src/runtime/phase.rs#PhasePermissionSink.leave_phase)、[mcp_members](src/tool/registry.rs#mcp_members)、[CapabilityKind](src/tool/capability.rs#CapabilityKind)、[committed_result_wins_over_tool_timeout](src/tool/executor.rs#committed_result_wins_over_tool_timeout)、[blocking_tool_is_interrupted_by_pipeline_timeout](src/tool/executor.rs#blocking_tool_is_interrupted_by_pipeline_timeout... [+1 chars]
- 上层：[tools](knowledge/domains/tools.md)
- 相关：[tool-call-contract](knowledge/contracts/tools/tool-call-contract.md)、[tool-authorization](knowledge/contracts/tools/tool-authorization.md)、[tool-result-delivery](knowledge/contracts/tools/tool-result-delivery.md)、[tool-output-shaping](knowledge/contracts/tools/tool-output-shaping.md)、[config](knowledge/domains/config.md)、[client-ux](knowledge/domains/client-ux.md)
