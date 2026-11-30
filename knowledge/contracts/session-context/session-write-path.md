```node
node : session-write-path
status : enabled
summary : 会话库只允许单入口写入，变更、版本推进与操作回执在同一事务落地，重试幂等且旧版本不得覆盖。
domain : session-context
x : 5094
y : 2844
```

**背景：** 多路径直写数据库或把业务变更与回执拆成多笔事务，会在并发与重试时导致重复落盘、状态撕裂和旧版本覆盖新状态。

**目标一句话：** 会话库只能经单 writer 入口写入，单次变更、版本推进与操作回执在同一事务原子落地，重试幂等且拒绝旧版本覆盖。

**必须做到：**
- **单工作区单写者**：每个工作区只允许一个 writer 写入会话库，读操作可并发，写操作不得另开旁路。
- **单事务原子落地**：业务变更、版本推进与操作回执必须在同一事务提交，缺一不算成功。
- **幂等先于版本校验**：相同 `operation_id` 重试时先查操作回执，已执行则原样返回，绝不重复执行。
- **显式版本冲突拒绝**：期望版本与当前 revision 不一致时必须显式报错，不静默合并也不猜测修复。

**绝对不做：**
- 旁路开库、另起写循环或绕过 writer 直接执行写 SQL。
- 允许变更与操作回执只落地一半。
- 跳过回执检查直接重跑变更导致重复发消息或重复执行工具。
- 拿旧 revision 强行覆写已提交的新状态。

**靠什么：**
- 依据：[WriterHandle.submit_blocking](src/session/data/writer.rs#WriterHandle.submit_blocking)、[execute](src/session/data/writer.rs#execute)、[record_commit](src/session/data/sqlite/ops.rs#record_commit)、[session_data_sql_death_list.rs](tests/session_data_sql_death_list.rs)
- 上层：[session-model](knowledge/contracts/session-context/session-model.md)
- 相关：[session-service](knowledge/contracts/session-context/session-service.md)
