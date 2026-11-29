```node
node : tool-call-contract
status : enabled
summary : 调用侧契约总览：管线负责把一次调用接进来、验清楚、跑完并按序交代。
x : 1224
y : 540
w : 362
h : 380
domain : tools-permission
```

**边界：** 工具只做具体操作，公共管线负责一次调用从接纳到交卷的全程；`tool name` 是工具身份，`call_id` 是调用身份，二者不混用。

- **目录与准入：** 工具能力归属与唯一目录见 [tool-request-entry](knowledge/contracts/tools/tool-request-entry.md)。
- **参数校验：** 形状与语义两关校验见 [tool-input-validation](knowledge/contracts/tools/tool-input-validation.md)。
- **执行生命周期：** 分批执行、取消信号与超时止损见 [tool-call-lifecycle](knowledge/contracts/tools/tool-call-lifecycle.md)。
- **结果交付：** 按 `call_id` 配对、按序回放与落库封口见 [tool-result-delivery](knowledge/contracts/tools/tool-result-delivery.md)。
- **出口整形：** 渲染、信号前缀与超限落盘见 [tool-output-shaping](knowledge/contracts/tools/tool-output-shaping.md)。

上层：[tools](knowledge/framework/tools.md)。相关：[tool-pipeline](knowledge/contracts/tools/tool-pipeline.md)、[tool-identity](knowledge/contracts/tools/tool-identity.md)。
入口：[run_tool](src/tool/executor.rs#run_tool)。
