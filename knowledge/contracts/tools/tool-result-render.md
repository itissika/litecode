```node
node : tool-result-render
status : enabled
summary : 渲染由出口管线统一决定：能表格化就表格化否则 compact JSON，提醒克制且只补数据外事实。
x : 3024
y : 1170
w : 460
h : 420
domain : tools-permission
```

**解决什么：** 数据是写成表格还是 JSON、要不要附带提醒，直接影响 token 效率与模型是否返工；渲染策略必须由管线统一收口。[render_result_body](src/tools/code/render.rs#render_result_body)

**渲染规则：**

- **表格优先：** 全是扁平对象、列数 ≤ 16、单元格单行不嵌套时渲染为 `key[N]{列,列}:` 表，否则退回 compact JSON；单元格仅在有歧义（空、逗号/引号/控制符、首尾空白、形似数字/布尔/null）时加引号。[table_columns](src/tools/code/render.rs#table_columns)、[render_table](src/tools/code/render.rs#render_table)、[cell_text](src/tools/code/render.rs#cell_text)
- **字符串数组：** 两条短串留 inline JSON；3 条及以上或较长/多行串逐行原样输出，不做 JSON 转义。[render_string_array](src/tools/code/render.rs#render_string_array)
- **工具专项：**
  - `read`：渲染为 `lines:` 原样行块（空时 `lines: (empty)`）。[render_read_lines_object](src/tools/code/render.rs#render_read_lines_object)
  - `exec_command`：`exit_code == 0` 且输出非空时直接给原样 `output`（省略 `exit_code: 0`），输出为空才写 `exit_code: 0`；非零退出码写 `exit_code: N` 并附 `output`；后台运行（`exit_code: null`）仅在输出为空时写 `(running in background)`，有输出则直接给 `output`。[render_exec_output_object](src/tools/code/render.rs#render_exec_output_object)
- **提醒与告警分档：** 普通提醒走 [reminder_line](src/tools/code/render.rs#reminder_line)（`↳ #N tools.x: 文本`，上限 [REMINDER_MAX_CHARS](src/tools/code/render.rs#REMINDER_MAX_CHARS) = 120 字符），例如 `exec_command` 后台切换提示 `background (job_id: ...); stop with stop_command or wait for exit notice`（[exec_reminders](src/tools/code/render.rs#exec_reminders)）；契约告警走 [warning_line](src/tools/code/render.rs#warning_line)（上限 [WARNING_MAX_CHARS](src/tools/code/render.rs#WARNING_MAX_CHARS) = 400 字符），避免截断真实字段列表。
- **克制与投影去重：** 正常空结果（如 `no_match` / `no_files`）不发提醒；[project_code_result](src/tool/result_projection.rs#project_code_result) 先把 `clamped`、分页元数据等移出模型可见 `data` 放入 `metadata` 只在提醒中呈现一次；`exec_command` 后台态的 `job_id` 既保留在 `data` 供同轮 `stop_command` 调用，也同步写入 `metadata` 供提醒行展示。
- **统一坐标：** 文件行 1-based，命中 offset 0-based；标签 `L12` / `L12-15` / `{path}:L12`；行号列表最多 8 个，超出补 `(and N more)`；续页统一用 `More hits: pass offset=N.`；列号不进视图。[coords.rs](src/tool/coords.rs)

**绝对不允许：** 工具自行渲染最终文本、在提醒里复述数据已有事实，或为单个工具发明第二套表格/标签语法。

**守它的测试：** [uniform_object_array_renders_as_a_table](src/tools/code/render.rs#uniform_object_array_renders_as_a_table)、[too_many_columns_fall_back_to_compact_json](src/tools/code/render.rs#too_many_columns_fall_back_to_compact_json)、[table_nested_in_an_object_renders_as_a_keyed_block](src/tools/code/render.rs#table_nested_in_an_object_renders_as_a_keyed_block)、[table_cells_quote_ambiguous_strings](src/tools/code/render.rs#table_cells_quote_ambiguous_strings)、[read_lines_object_renders_verbatim_without_json_escaping](src/tools/code/render.rs#read_lines_object_renders_verbatim_without_json_escaping)、[render_result_body_formats_exec_output_object_cleanly](src/tools/code/render.rs#render_result_body_formats_exec_output_object_cleanly)、[render_result_body_renders_string_arrays_one_per_line](src/tools/code/render.rs#render_result_body_renders_string_arrays_one_per_line)、[call_reminders_sit_above_the_stream_in_call_order](src/tools/code/render.rs#call_reminders_sit_above_the_stream_in_call_order)、[a_reminder_is_one_short_line](src/tools/code/render.rs#a_reminder_is_one_short_line)、[grep_fields_and_their_reminder_lines](src/tools/code/render.rs#grep_fields_and_their_reminder_lines)、[read_moves_paging_to_metadata_and_drops_path](src/tool/result_projection.rs#read_moves_paging_to_metadata_and_drops_path)、[exec_reminders_surface_background_handoff_and_clamp_from_metadata](src/tools/code/render.rs#exec_reminders_surface_background_handoff_and_clamp_from_metadata)、[labels_use_one_l_prefix_and_collapse_equal_ranges](src/tool/coords.rs#labels_use_one_l_prefix_and_collapse_equal_ranges)、[line_lists_cap_at_eight_and_report_the_rest](src/tool/coords.rs#line_lists_cap_at_eight_and_report_the_rest)、[hit_offsets_are_zero_based_continuation_tokens](src/tool/coords.rs#hit_offsets_are_zero_based_continuation_tokens)。

上游：[tool-output-shaping](knowledge/contracts/tools/tool-output-shaping.md)。相关：[tool-result-spill](knowledge/contracts/tools/tool-result-spill.md)。
