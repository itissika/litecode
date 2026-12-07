```node
node : config-commit
status : enabled
summary : 配置拆分为全局库与工作区 JSON 双写域，各自推进版本号，回合内快照不可变、回合前一次性追平。
domain : model-config
x : 510
y : 700
w : 416
h : 432
```

**背景：** 如果全局配置与工作区配置共用写门与锁、或在回合运行中途热改配置快照，一个工作区的活动回合就会卡死全局设置，且不同工作区的运行态会陷入不一致。

**目标一句话：** 所有配置提交经 `SettingsWriter` 按全局/工作区双写域落盘并推进单调版本号，运行中的回合只读不可变快照、下一轮前一次性追平。

**必须做到：**
- **唯一写门与双写域**：UI / CLI / API 统一走 `SettingsWriter`；全局写域落入全局数据库并推进 `global_revision`，工作区写域落入 `<ws>/.litecode/*.json` 并推进 `ws_revision`，两者均为单调提交世代而非乐观锁。
- **门控按域隔离**：全局配置（如 API Key、模型）随时可写，不受任何工作区活动回合阻塞；工作区配置仅受本工作区 `TurnGuard` 门控，不牵连其他工作区。
- **回合边界追平**：进行中的回合只读启动时冻结的不可变配置快照；新提交只标脏，在下一轮启动前按变更文档一次性追平双游标，回合收尾期不热改运行态。
- **精确重载与全局扇出**：消费者按实际提交的文档集合决定重载范围，仅包含引擎文档的提交触发引擎 reconcile；全局提交后经 `SettingsWriter::reload_all_global` 扇出到所有已挂载工作区，后挂载工作区启动时按全局快照追平。
- **混合提交固定锁序**：跨域混合提交固定锁序为 `global -> ws` 并显式推进两个版本号；内嵌模型目录随构建打包，不属于可写设置文档。
- **自定义供应商只追加**：用户自定义供应商（id 固定 `custom-` 前缀、仅 https）是唯一可写的 provider/model 来源，经全局写域以 `DocId::Llm` 提交、回合边界生效、无需重启；内存为真源，每次提交整份覆写全局库旁的 `custom-providers.toml`，库写失败则恢复文件（补偿，不是跨介质事务），文件只在启动时读一次、不合法则只跑种子并在设置页报错。

**绝对不做：**
- 用单个工作区的活动 `TurnGuard` 阻塞全局配置保存。
- 在回合运行中途热改配置快照，或把「保存落盘」等同于「运行态已全部切换」。
- 将全局配置生效范围局限在当前激活工作区，漏掉其他已挂载工作区。
- 伪造跨数据库与 JSON 文件的单一跨介质事务，或把内嵌模型目录当可写配置。
- 让自定义供应商改写或覆盖种子里的供应商与模型，或在运行中回读被手改的 `custom-providers.toml`。

**靠什么：**
- 依据：[SettingsWriter.commit_partial](src/config/settings_writer.rs#SettingsWriter.commit_partial)、[SettingsWriter.commit_mixed](src/config/settings_writer.rs#SettingsWriter.commit_mixed)、[SettingsWriter.reload_all_global](src/config/settings_writer.rs#SettingsWriter.reload_all_global)、[SettingsWriter.add_custom_provider](src/config/settings_writer.rs#SettingsWriter.add_custom_provider)、[SettingsWriter.update_custom_provider](src/config/settings_writer.rs#SettingsWriter.update_custom_provider)、[compose](src/provider_catalog/store.rs#compose)、[TurnGuard.is_turn_in_progress](src/config/turn_guard.rs#TurnGuard.is_turn_in_progress)、[mod.rs](src/config/gate/mod.rs)
- 上层：[model-config](knowledge/domains/model-config.md)
- 相关：[turn-llm-binding](knowledge/contracts/agent/turn-llm-binding.md)、[workspace-hosting](knowledge/contracts/workspace/workspace-hosting.md)
