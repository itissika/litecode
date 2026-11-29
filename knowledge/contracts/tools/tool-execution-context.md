```node
node : tool-execution-context
status : enabled
summary : 模型只给参数；工作区、路径模式、取消令牌与会话等执行事实由执行器单点注入，工具不得自拼。
x : 2124
y : 378
w : 480
h : 600
domain : tools-permission
```

**解决什么：** 模型只提供调用参数；工具运行所需的真实环境事实（工作区根目录、路径沙箱模式、取消令牌、会话与输出上限）模型无法触达，也不能由模型自证，必须由执行器统一装配后传入。[ToolExecutionContext](src/tool/trait_.rs#ToolExecutionContext)

**必须做到：**

- 每次生产调用在 [run_tool](src/tool/executor.rs#run_tool) 内一次性构造 `ToolExecutionContext`：工作区根取本轮上下文，路径模式取权限引擎对该工具的裁决，取消令牌是当前 turn 的子令牌（单工具超时只停自己，turn 取消向下传播）。
- 工具必须通过 [Tool.execute](src/tool/trait_.rs#Tool.execute) 消费这份注入的上下文。

**绝对不允许：**

- 工具绕过执行器自行拼装上下文或从模型参数推导工作区/权限事实。
- 把测试辅助路径当生产入口：[Tool.call](src/tool/trait_.rs#Tool.call) 只是同步测试包装（仅转发 [Tool.call_inner](src/tool/trait_.rs#Tool.call_inner) 并补信号合成），`ToolPathMode::All` 兜底只存在于单测或工具的 `call_inner` 辅助实现中，绝不出现在生产 `executor.rs` 路径。

上游：[tool-control-boundary](knowledge/contracts/tools/tool-control-boundary.md)。相关：[tool-scheduling](knowledge/contracts/tools/tool-scheduling.md)、[tool-call-lifecycle](knowledge/contracts/tools/tool-call-lifecycle.md)。
