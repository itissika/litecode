```node
node : tool-pipeline
status : enabled
domain : tools-permission
summary : 公共工具管线总纲：统一入口、事实注入、授权调度与出口整形，各环节由子契约细化。
x : 990
y : 548
w : 452
h : 414
```

**边界：** 所有工具（内置 / Custom / MCP）都必须经统一执行管线；工具只做业务，入口校验、执行事实注入、授权裁决、并发调度、结果交代与出口整形由公共管线单点兜底。

- **跨会话写锁：** `WorkspaceWriteLock` 覆盖所有 `effects.writes` 非空的工具（`write`、`apply_edits`、非只读 `exec_command` 持 `ResourceKey::Workspace` 至子进程 spawn、`knowledge.create`），抢不到直接报冲突不排队；`stop_command` 仅限本会话且归 `exec` 能力卡直接放行。
- **调用侧契约：** 入口目录、参数校验、生命周期与顺序落库见 [tool-call-contract](knowledge/contracts/tools/tool-call-contract.md)。
- **控制接缝：** 授权规则、并发调度与执行上下文见 [tool-control-boundary](knowledge/contracts/tools/tool-control-boundary.md)、[tool-authorization](knowledge/contracts/tools/tool-authorization.md)、[tool-scheduling](knowledge/contracts/tools/tool-scheduling.md)。
- **实现与出口：** 工具接入规范见 [tool-implementation-contract](knowledge/contracts/tools/tool-implementation-contract.md)，统一出口整形见 [tool-output-shaping](knowledge/contracts/tools/tool-output-shaping.md)。

上层：[tools](knowledge/framework/tools.md)。相关：[ux-interaction](knowledge/framework/ux-interaction.md)。
依据：[executor.rs](src/tool/executor.rs)、[engine.rs](src/permission/engine.rs)。
