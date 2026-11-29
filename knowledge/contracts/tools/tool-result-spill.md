```node
node : tool-result-spill
status : enabled
summary : 允许工具按语义粒度截断，但超限落盘只归 run_code 出口管线单点兜底并给出精确缺口行号。
x : 3024
y : 756
w : 440
h : 380
domain : tools-permission
```

**解决什么：** 既要允许工具在自己的业务粒度上控制单次返回体量，又必须禁止各工具私造落盘格式；完整事实的统一超限落盘只能由 `run_code` 出口单点兜底，确保模型视图严格不超预算且缺口可追踪。[cut_and_spill_lines](src/tool/output.rs#cut_and_spill_lines)、[spill_full_text](src/tool/output.rs#spill_full_text)

**两层分工：**

- **工具语义截断（不落盘）：**
  - `read`：默认 2000 / 上限 5000 行、单行 1500 字符（[DEFAULT_LINE_LIMIT](src/tools/read.rs#DEFAULT_LINE_LIMIT)）。
  - `grep`：默认 40 / 上限 100 条、单行 500 字符，外加 8K token 数据护栏（[DEFAULT_GREP_LIMIT](src/tools/grep.rs#DEFAULT_GREP_LIMIT)）。
  - `glob`：默认 1000 / 上限 5000 条（[MAX_GLOB_LIMIT](src/tools/glob.rs#MAX_GLOB_LIMIT)）。
  - `exec_command`：单次返回输出按 [CODE_DEFAULT_MAX_OUTPUT_BYTES](src/tools/exec_command.rs#CODE_DEFAULT_MAX_OUTPUT_BYTES)（1 MiB）截取；后台任务用 `stop_command({ job_id })` 停止（[StopCommandTool](src/tools/exec_command.rs#StopCommandTool)），后台日志写到 `.litecode/run/<job>.stdout`（上限 [FILE_MAX](src/terminal/tee.rs#FILE_MAX) = 8 MiB），退出时发 `bash_exit` 通知。
- **`run_code` 唯一落盘点：**
  - 模型视图硬预算 [RUN_CODE_VIEW_MAX_BYTES](src/tools/code/render.rs#RUN_CODE_VIEW_MAX_BYTES)（20_480 字节）；先扣 header、manifest 与上浮提示行预算，保证最终文本不超限。
  - 超限时按 50/50 首尾、按行对齐切分，中段留一行 `… lines A-B omitted`，全文一次性写入 `.litecode/run/run_code_<nonce>.txt` 并在提示行给出路径与精确缺口行号；写盘失败只报缺口，不假装完整。
  - 全仓仅渲染出口一处落盘；执行器若检测到视图超预算仅打日志，不二次落盘。

**绝对不允许：** 工具私自把超限输出落盘、在唯一出口外重复写全文，或超限后不给缺口行号与可再取路径。

**守它的测试：** [death_list_no_bespoke_spill_or_bypass_in_src](tests/unified_output_spill_invariants.rs#death_list_no_bespoke_spill_or_bypass_in_src)、[run_code_2mb_stream_succeeds_and_spills_full_output_to_litecode_run](tests/unified_output_spill_invariants.rs#run_code_2mb_stream_succeeds_and_spills_full_output_to_litecode_run)、[exec_command_direct_inspect_spills_only_through_run_code_view](tests/unified_output_spill_invariants.rs#exec_command_direct_inspect_spills_only_through_run_code_view)、[knowledge_tool_never_spills_to_disk](tests/unified_output_spill_invariants.rs#knowledge_tool_never_spills_to_disk)、[only_the_model_view_spills_tool_output](tests/unified_output_spill_invariants.rs#only_the_model_view_spills_tool_output)。

上游：[tool-output-shaping](knowledge/contracts/tools/tool-output-shaping.md)。相关：[tool-result-render](knowledge/contracts/tools/tool-result-render.md)。
