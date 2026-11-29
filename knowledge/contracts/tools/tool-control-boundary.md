```node
node : tool-control-boundary
status : enabled
domain : tools-permission
summary : 控制接缝模型：区分工具声明、政策决定与管线执行，不把入口、上下文或取消当成效果保证。
x : 1494
y : 360
w : 326
h : 416
```

**边界：** 工具声明能力、参数与资源；系统与用户决定政策；管线负责求值并执行结果。本节点是概念边界模型，不宣称每项均已完备。

- 统一入口 ≠ 统一沙箱：走同一入口不等于工具运行在受控隔离边界内。
- 提供上下文 ≠ 消费上下文：管线注入的事实由工具决定是否落实。
- 发出取消 ≠ 底层已停：取消是合作信号，也不撤销已完成的效果。

子契约：[tool-authorization](knowledge/contracts/tools/tool-authorization.md)、[tool-scheduling](knowledge/contracts/tools/tool-scheduling.md)、[tool-execution-context](knowledge/contracts/tools/tool-execution-context.md)、[tool-call-lifecycle](knowledge/contracts/tools/tool-call-lifecycle.md)。
上层：[tools](knowledge/framework/tools.md)。相关：[tool-call-contract](knowledge/contracts/tools/tool-call-contract.md)、[tool-implementation-contract](knowledge/contracts/tools/tool-implementation-contract.md)。
