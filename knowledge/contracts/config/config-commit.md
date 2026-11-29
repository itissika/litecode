```node
node : config-commit
status : enabled
domain : model-config
summary : 配置提交：全局与工作区双写域分面；双 generation 推进；Turn 前同步、Turn 中快照不可变。
x : 510
y : 700
w : 416
h : 432
```

**主张：** 配置保存表达人的意图；保存成功不等于所有消费者已经应用；全局配置与各工作区异步 Turn 生命周期严格解耦。

- 唯一写门、双写域：UI / CLI / API 共用同一写门，但明确拆分为 **Global 写域**（`global_db`，推进 `global_revision`）与 **Workspace 写域**（`<ws>/.litecode/*.json`，推进 `ws_revision`）；`generation` 均为单调提交世代，不是乐观锁。
- 闸门按域隔离：Global 写域**不受任何工作区活动 Turn 阻塞**（修改 API Key / 模型等随时可写）；Workspace 写域仅受**本工作区** `TurnGuard` 门控，绝不牵连其他工作区。
- Turn 边界同步状态机：进行中的 Turn 只读启动时冻结的不可变快照（零污染）；新全局/工作区提交只标脏，在每次 Turn 启动前（S1）按变更文档一次性追平双游标，Turn 收尾期不热改运行态。
- 按文档应用：消费者按真实提交的文档集合决定重载范围，不盲传全量；引擎 reconcile 仅由含引擎文档的提交触发。
- 按域提交、全局扇出：工作区提交只重载该区运行时（推进 `ws_revision`）；全局提交写 `global_db` 后经 `SettingsWriter` 扇出到**所有已挂载运行时**，后挂载的工作区在挂载时按全局快照追平——全局写从不只对当前工作区生效。[SettingsWriter.reload_all_global](src/config/settings_writer.rs#SettingsWriter.reload_all_global)
- 分阶段与锁序：保存成功与应用成功是两件事；跨域混合提交固定锁序（`global -> ws`）并显式双推进，不伪造单一跨介质事务。
- 目录是构建事实：provider / model 目录随构建内嵌，不是可写设置文档。

上层：[config](knowledge/framework/config.md)。
依据：[SettingsWriter.commit_partial](src/config/settings_writer.rs#SettingsWriter.commit_partial)、[SettingsWriter.commit_mixed](src/config/settings_writer.rs#SettingsWriter.commit_mixed)、[TurnGuard.is_turn_in_progress](src/config/turn_guard.rs#TurnGuard.is_turn_in_progress)、[mod.rs](src/config/gate/mod.rs)、[provider-catalog](knowledge/framework/provider-catalog.md)。
