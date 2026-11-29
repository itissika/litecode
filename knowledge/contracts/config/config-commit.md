```node
node : config-commit
status : enabled
domain : model-config
summary : 配置拆分为全局库与工作区 JSON 双写域，各自推进版本号，回合内快照不可变、回合前一次性追平。
x : 510
y : 700
w : 416
h : 432
```

**一句话：** 配置保存表达的是用户的修改意图，落盘成功不等于所有运行中的消费者已经切换；全局配置与各工作区的回合执行彼此解耦。

**必须做到：**

- 所有入口（UI / CLI / API）统一走 `SettingsWriter` 写门，明确拆成两个写域：全局写域落入全局数据库并推进 `global_revision`，工作区写域落入 `<ws>/.litecode/*.json` 并推进 `ws_revision`；两个版本号都是单调提交世代，不是乐观锁。
- 门控按域隔离：全局配置（如 API Key、模型）随时可写，不受任何工作区活动回合阻塞；工作区配置只受本工作区 `TurnGuard` 门控，不牵连其他工作区。
- 回合边界同步：进行中的回合只读启动时冻结的不可变配置快照；新提交只标脏，在下一轮启动前按变更文档一次性追平双游标，回合收尾期不热改运行态。
- 按变更范围精确重载：消费者只根据实际提交的文档集合决定重载内容；只有包含引擎文档的提交才触发引擎 reconcile。
- 按域生效、全局扇出：工作区提交只重载本区运行时；全局提交写入后由 `SettingsWriter` 扇出到所有已挂载工作区，后挂载的工作区在启动时按全局快照追平。[SettingsWriter.reload_all_global](src/config/settings_writer.rs#SettingsWriter.reload_all_global)
- 跨域混合提交固定锁序为 `global -> ws` 并显式推进两个版本号；provider / model 目录随构建内嵌，不属于可写设置文档。

**绝对不允许：**

- 用单个工作区的活动 `TurnGuard` 阻塞全局配置的保存。
- 在回合运行中途热改它的配置快照，或把「保存成功」等同于「运行态已全部切换」。
- 把全局配置的生效范围局限在当前激活工作区，漏掉其他已挂载工作区。
- 伪造跨数据库与 JSON 文件的单一跨介质事务，或把内嵌模型目录当可写配置。

上层：[config](knowledge/framework/config.md)。
依据：[SettingsWriter.commit_partial](src/config/settings_writer.rs#SettingsWriter.commit_partial)、[SettingsWriter.commit_mixed](src/config/settings_writer.rs#SettingsWriter.commit_mixed)、[TurnGuard.is_turn_in_progress](src/config/turn_guard.rs#TurnGuard.is_turn_in_progress)、[mod.rs](src/config/gate/mod.rs)、[provider-catalog](knowledge/framework/provider-catalog.md)。
