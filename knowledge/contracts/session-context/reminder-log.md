```node
node : reminder-log
status : enabled
summary : 提醒是带独立 seq 且正文写入即冻结的日志事实；压缩后四类隐藏提醒折成单条 restore 行。
domain : session-context
x : 5094
y : 1962
```

**背景：** 若系统提醒只做临时内存注入或由视图按现场状态重算，压缩后恢复语义、历史重放一致性以及人类视图隐藏纪律都会失真。

**目标一句话：** 提醒是带独立 `seq`、写入即冻结正文的会话日志事实，视图只渲染冻结文本，绝不按现场状态重算。

**必须做到：**
- **入账即冻结**：提醒行属于会话日志真源的一部分，请求缝隙按固定顺序追加，每条占独立 `seq` 并在写入时冻结 `text`。
- **视图纯渲染**：模型视图经 `render_item` 直接渲染冻结正文，不向 runtime 回查或重算现场状态。
- **压缩后合并恢复**：当脊骨以 `compacted` 开头时，同一缝隙里的 `env` / `tasks` / `memory` / `background` 四类隐藏提醒由 `fold_restore` 折成单条 `reminder/restore` 行，各分量保留在 `RestoreBody.parts`，仍守“一条提醒、一个 `seq`、一个冻结正文、一个 Item”的不变量。
- **逐分量语义不变**：`view_from_spine` 通过 `Reminder.components` 逐分量登记 `latest_by_kind` 与 `kinds_after_compacted`，保持 Diff 与压缩后仅恢复一次（Restore-once）语义不变。

**绝对不做：**
- 把系统提醒做成不落日志的 ephemeral 隐式注入。
- 在构造模型视图时按当前现场状态重新计算已落盘提醒的文本。
- 将四类隐藏提醒之外的提醒种类混入 `reminder/restore` 折叠。

**靠什么：**
- 依据：[render_item](src/reminder/mod.rs#render_item)、[sync](src/reminder/engine.rs#sync)、[fold_restore](src/reminder/engine.rs#fold_restore)、[view_from_spine](src/reminder/engine.rs#view_from_spine)、[Reminder.text](src/reminder/kinds.rs#Reminder.text)、[Reminder.components](src/reminder/kinds.rs#Reminder.components)、[tests.restore_fires_once_after_compaction](src/reminder/engine.rs#tests.restore_fires_once_after_compaction)、[tasks](src/reminder/sources/tasks.rs#tasks)
- 上层：[session-context](knowledge/domains/session-context.md)
- 相关：[session-model](knowledge/contracts/session-context/session-model.md)、[context-compact](knowledge/contracts/session-context/context-compact.md)
