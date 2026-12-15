```node
node : tool-output-shaping
status : enabled
summary : 出口整形总契约：统一渲染与坐标提醒、单次幂等信号合成、工具语义截断与 run_code 唯一落盘点。
domain : tools
x : 2394
y : 486
```

**背景：** 结果是模型唯一的证据来源；若各工具各自发明文本排版、信号前缀或超限落盘格式，不仅会浪费 token 预算、长出双层前缀，还会让模型丢失缺口定位。

**目标一句话：** 工具只返回结构化业务数据并按语义粒度截断，最终渲染、提醒坐标、信号前缀与超限落盘全由公共出口单点负责且幂等。

**必须做到：**
- **统一渲染与专项版式**：扁平对象数组（列数 ≤ 16、单行不嵌套）渲染为 `key[N]{列,列}:` 表，否则退回 compact JSON，单元格仅在有歧义时加引号；字符串数组 ≤ 2 条短串留 inline JSON，3 条及以上或长/多行串逐行原样输出；`read` 渲染为 `lines:` 原样行块（空时 `(empty)`）；`exec_command` 正常且非空时直接给 `output`（省 `exit_code: 0`），非零写 `exit_code: N`，后台态（`exit_code: null`）仅空输出时写 `(running in background)`。
- **提醒分档、投影去重与坐标**：普通提醒走 `reminder_line`（`↳ #N tools.x: 文本`，上限 `REMINDER_MAX_CHARS` = 120 字符；常规 `has_more` 属于数据事实不刷顶部提醒，顶部仅保卫写后 `diagnostics`、后台 `running`、`clamped`、字节硬切/不可用 `notice` 及 `not_found`/`not_a_directory`/`glob_no_files`/`no_files` 防误判），契约告警走 `warning_line`（上限 `WARNING_MAX_CHARS` = 400 字符）；`project_code_result` 把 `clamped` 与分页元数据移入 `metadata` 仅在提醒呈现一次（后台 `job_id` 同时保留在 `data` 供同轮 `stop_command` 使用）；失败回放清单预算收紧至 8 KiB，连续只读成功调用按区间折叠而写操作逐条保留；坐标统一 1-based 行号（单点 `line`、区间 `start_line`/`end_line`）、0-based 分页 `offset` 与批处理 `index`、`L12`/`L12-15`/`{path}:L12`、行号列表最多 8 个超限补 `(and N more)`、续页 `More hits: pass offset=N.`、列号不进视图。
- **信号单次合成与幂等**：`Error` 拼 `Error: 正文`、`Ok` 原样、`Warning` 正文在前可附独立状态行，`Hint` 专供 LSP 且独立成块、`appendix` 紧随其后；`composed` 标记保证 `finalize_signals` 幂等；嵌套在 `run_code` 内的 `ToolCaller::Code` 在 `present_for_caller` 跳过合成，交外层统一收口。
- **工具语义截断不落盘**：允许工具按业务粒度截断并以统一 `has_more` 表达——`read` 默认 2000 行 / 64 KiB 软上限、上限 5000 行、单行 1500 字符；`grep` 内容模式默认 40/上限 200 条、单行 500 字符、32 KB 护栏（`files` 模式默认 200/上限 500 文件）；`glob` 默认 500/上限 5000 条；`exec_command` 单次捕获上限 `MAX_CAPTURE_BYTES`（512 KiB），后台日志写 `.litecode/run/<job>.stdout` 并在退出时发 `bash_exit` 通知。
- **`run_code` 唯一落盘点**：模型视图硬预算 `RUN_CODE_VIEW_MAX_BYTES`（131_072 字节 = 128 KiB），先扣 header、manifest 与提醒预算；超限时按 50/50 首尾行对齐切分、中段留 `… lines A-B omitted`，全文一次性落盘 `.litecode/run/run_code_<nonce>.txt` 并在提示行给出路径与精确缺口行号；写盘失败只报缺口，执行器检测到超预算仅打日志不二次落盘。

**绝对不做：**
- 在工具正文手写 `Error:` / `Warning:` / `Hint:`、把非 LSP 指引塞进 `Hint`，或在出口之外重复拼接前缀。
- 在工具内自行渲染最终文本、在提醒里复述数据已有事实，或私造第二套表格/标签语法。
- 在 `run_code` 渲染出口之外私自落盘工具全文，或超限后不给缺口行号与可再取路径。

**靠什么：**
- 依据：[render_result_body](crates/litecode-codemode/src/render.rs#render_result_body)、[table_columns](crates/litecode-codemode/src/render.rs#table_columns)、[render_table](crates/litecode-codemode/src/render.rs#render_table)、[cell_text](crates/litecode-codemode/src/render.rs#cell_text)、[render_string_array](crates/litecode-codemode/src/render.rs#render_string_array)、[render_read_lines_object](crates/litecode-codemode/src/render.rs#render_read_lines_object)、[render_exec_output_object](crates/litecode-codemode/src/render.rs#render_exec_output_object)、[reminder_line](crates/litecode-codemode/src/render.rs#reminder_line)、[warning_line](crates/litecode-codemode/src/render.rs#warning_line)、[exec_reminders](crates/litecode-codemode/src/render.rs#reminders_for_call)、[REMINDER_MAX_CHARS](crates/litecode-codemode/src/render.rs#REMINDER_MAX_CHARS)、[WARNING_MAX_CHARS](crates/litecode-codemode/src/render.rs#WARNING_MAX_CHARS)、[RUN_CODE_VIEW_MAX_BYTES](crates/litecode-codemode/src/render.rs#RUN_CODE_VIEW_MAX_BYTES)、[project_code_result](crates/litecode-codemode/src/render.rs#render_model_view)、[read.rs](crates/litecode-tools/src/tools/read.rs)、[compose_full](src/tool/signal.rs#compose_full)、[ToolCallResult.finalize_signals](src/tool/signal.rs#ToolCallResult.finalize_signals)、[present_for_caller](src/tool/executor.rs#present_for_caller)、[cut_and_spill_lines](crates/litecode-codemode/src/spill.rs#cut_and_spill_lines)、[spill_full_text](crates/litecode-codemode/src/spill.rs#spill_full_text)、[DEFAULT_LINE_LIMIT](crates/litecode-tools/src/tools/read.rs#DEFAULT_LINE_LIMIT)、[DEFAULT_GREP_LIMIT](crates/litecode-tools/src/tools/grep.rs#DEFAULT_GREP_LIMIT)、[MAX_GLOB_LIMIT](crates/litecode-tools/src/tools/glob.rs#MAX_GLOB_LIMIT)、[MAX_CAPTURE_BYTES](crates/litecode-tools/src/jobs.rs#MAX_CAPTURE_BYTES)、[stop.rs](crates/litecode-tools/src/tools/stop.rs)、[only_the_model_view_spills_tool_output](crates/litecode-codemode/src/render.rs#render_model_view_in)、[finalizing_twice_leaves_the_text_unchanged](src/tool/signal.rs#finalizing_twice_leaves_the_text_unchanged)
- 上层：[tools](knowledge/domains/tools.md)
- 相关：[tool-pipeline](knowledge/contracts/tools/tool-pipeline.md)、[tool-result-delivery](knowledge/contracts/tools/tool-result-delivery.md)、[tool-adapters](knowledge/contracts/tools/tool-adapters.md)
