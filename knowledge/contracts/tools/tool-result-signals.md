```node
node : tool-result-signals
status : enabled
summary : 信号前缀只在出口合成一次并靠 composed 幂等；嵌套在 run_code 内的调用跳过合成，交由外层统一收口。
x : 3024
y : 378
w : 420
h : 330
domain : tools-permission
```

**解决什么：** 工具只返回结构化字段，模型看到的是拼好的文本；前缀语法由出口统一生成，避免每个工具各自拼出一套方言。

**合成规则：** [compose_full](src/tool/signal.rs#compose_full)、[finalize_signals](src/tool/signal.rs#ToolCallResult.finalize_signals)

- `Error` 拼成 `Error: 正文`；`Ok` 原样输出正文不加前缀；`Warning` 正文在前，可附一条独立状态行。
- `Hint` 永远独立成块，不粘在 `Error` / `Warning` 尾巴上；`appendix` 紧跟在 `Hint` 之后。`Hint` 专供 LSP 使用，其他指引直接写进正文。
- 幂等靠 `composed` 标记保证：首次合成后置位，重复调用 `finalize_signals` 原样返回。
- **收口边界：** 直接调用与测试入口 [Tool.call](src/tool/trait_.rs#Tool.call) 都会执行 `finalize_signals`；嵌套在 `run_code` 内的 `ToolCaller::Code` 调用在 [present_for_caller](src/tool/executor.rs#present_for_caller) 中跳过 `finalize_signals`，由外层 `run_code` 出口统一收口。

**绝对不允许：** 工具在正文手写 `Error:` / `Warning:` / `Hint:`、把非 LSP 指引塞进 `Hint`，或在出口之外重复拼接长出双层前缀。

**守它的测试：** [error_and_ok_prefixes_are_not_doubled](src/tool/signal.rs#error_and_ok_prefixes_are_not_doubled)、[warning_status_is_its_own_block_after_the_body](src/tool/signal.rs#warning_status_is_its_own_block_after_the_body)、[hint_is_a_separate_block_never_glued_onto_a_status_line](src/tool/signal.rs#hint_is_a_separate_block_never_glued_onto_a_status_line)、[appendix_follows_the_hint_block](src/tool/signal.rs#appendix_follows_the_hint_block)、[finalizing_twice_leaves_the_text_unchanged](src/tool/signal.rs#finalizing_twice_leaves_the_text_unchanged)。

上游：[tool-output-shaping](knowledge/contracts/tools/tool-output-shaping.md)。
