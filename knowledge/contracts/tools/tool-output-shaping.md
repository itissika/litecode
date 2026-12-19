```node
node : tool-output-shaping
status : enabled
summary : 工具只返回干净的结构化数据并按业务粒度截断，最终排版、顶部关键提醒与超限落盘全由公共出口单点负责。
x : 2394
y : 486
domain : tools
```

**背景：** 工具结果是模型唯一的证据来源；如果各工具各自拼文本排版、各写各的错误前缀或到处乱落大文件，既会疯狂浪费上下文预算，也会让模型丢失关键报错与缺口位置。

**目标一句话：** 工具只负责返回结构化数据或结构化错误并按业务粒度适度截断，最终渲染版式、顶部坐标提醒与超限落盘全由公共出口单点负责。

**必须做到：**
- **统一结构化渲染**：扁平列表自动渲染成紧凑表格，长文本和文件行按原样清晰输出，常规成功命令省去冗余状态信息；模型看到的始终是一套稳定、省 token 的统一版式。
- **顶部提醒只抓关键边界**：生产工具不手写文本信号前缀，出口统一把结果呈现为「结构化正文 + 顶部坐标提醒」；顶部提醒只高亮真正需要模型留意的异常或边界（如工具失败、写后代码诊断、后台运行态、参数被截断或只读未命中），不复述数据里已有的常规信息，写后 LSP 诊断直接走结构化诊断数组。
- **工具按业务粒度截断，但不私自落盘**：读文件、搜内容、列目录和跑命令各自按合理的行数或字节上限截断，并用统一分页字段告知还有更多内容；后台命令日志独立保存，随等待或退出返回尾部输出。
- **`run_code` 是唯一超限落盘点**：整次执行输出受统一字节上限保护，超限时首尾各保留一半并在中段标出省略行号，同时把全文一次性落盘并给出可读路径与精确缺口范围，方便模型按需回读。

**绝对不做：**
- 在工具正文里手写信号前缀，或绕过统一出口自造第二套表格、错误或提醒语法。
- 在顶部提醒里复述返回数据已经写明的常规事实。
- 在 `run_code` 出口之外私自把工具全文落盘，或超限截断后不给缺口行号与回读路径。

**靠什么：**
- 依据：[render_result_body](crates/litecode-codemode/src/render.rs#render_result_body)、[table_columns](crates/litecode-codemode/src/render.rs#table_columns)、[render_table](crates/litecode-codemode/src/render.rs#render_table)、[cell_text](crates/litecode-codemode/src/render.rs#cell_text)、[render_string_array](crates/litecode-codemode/src/render.rs#render_string_array)、[render_read_lines_object](crates/litecode-codemode/src/render.rs#render_read_lines_object)、[render_exec_output_object](crates/litecode-codemode/src/render.rs#render_exec_output_object)、[reminder_line](crates/litecode-codemode/src/render.rs#reminder_line)、[warning_line](crates/litecode-codemode/src/render.rs#warning_line)、[reminders_for_call](crates/litecode-codemode/src/render.rs#reminders_for_call)、[REMINDER_MAX_CHARS](crates/litecode-codemode/src/render.rs#REMINDER_MAX_CHARS)、[WARNING_MAX_CHARS](crates/litecode-codemode/src/render.rs#WARNING_MAX_CHARS)、[RUN_CODE_VIEW_MAX_BYTES](crates/litecode-codemode/src/render.rs#RUN_CODE_VIEW_MAX_BYTES)、[render_model_view](crates/litecode-codemode/src/render.rs#render_model_view)、[read.rs](crates/litecode-tools/src/tools/read.rs)、[present_for_caller](src/tool/executor.rs#present_for_caller)、[cut_and_spill_lines](crates/litecode-codemode/src/spill.rs#cut_and_spill_lines)、[spill_full_text](crates/litecode-codemode/src/spill.rs#spill_full_text)、[DEFAULT_LINE_LIMIT](crates/litecode-tools/src/tools/read.rs#DEFAULT_LINE_LIMIT)、[DEFAULT_GREP_LIMIT](crates/litecode-tools/src/tools/gr... [+414 chars]
- 上层：[tools](knowledge/domains/tools.md)
- 相关：[tool-pipeline](knowledge/contracts/tools/tool-pipeline.md)、[tool-result-delivery](knowledge/contracts/tools/tool-result-delivery.md)
