```node
node : tool-output-shaping
status : enabled
summary : 出口整形总纲：工具按语义截断、出口管线单点落盘并统一语法，兼顾 token 效率与边界指引。
x : 2394
y : 486
w : 326
h : 346
domain : tools-permission
```

**边界：** 结果是模型唯一的证据来源；工具只返回结构化业务数据，最终文本语法、信号前缀与超限落盘均由公共出口单点负责且幂等。

- **截断与落盘分工：** 允许工具按自身语义粒度做截断（如 `read` 按行数、`grep` 按条数、`exec_command` 按 `CODE_DEFAULT_MAX_OUTPUT_BYTES` 即 1 MiB 截取输出），但统一落盘（spill 到 `.litecode/run/`）只归 `run_code` 出口管线单点兜底，工具不得各自私造落盘。
- **渲染与提醒：** 表格/compact JSON 切换、专项格式与克制提醒见 [tool-result-render](knowledge/contracts/tools/tool-result-render.md)。
- **信号前缀：** `Error:` / `Warning` / `Hint` 合成与幂等见 [tool-result-signals](knowledge/contracts/tools/tool-result-signals.md)。
- **超限落盘：** 视图预算、行对齐切分与唯一落盘点见 [tool-result-spill](knowledge/contracts/tools/tool-result-spill.md)。

上层：[tools](knowledge/framework/tools.md)、[tool-call-contract](knowledge/contracts/tools/tool-call-contract.md)。
