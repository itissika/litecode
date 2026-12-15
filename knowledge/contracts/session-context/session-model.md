```node
node : session-model
status : enabled
summary : 会话以只追加业务日志为唯一真源，全链路统一 Responses Item 权威类型，单写者同事务原子落盘且幂等先于版本校验，Surface 实时折叠派生。
x : 34
y : 556
w : 416
h : 430
domain : session-context
```

**背景：** 如果会话同时维护原始记录与第二份对话存储、在日志与模型之间夹入平行消息方言，或允许多路径直写数据库，顺序、回退、压缩与多端同步会迅速分叉并引发并发覆盖。

**目标一句话：** 会话是一本只追加的 `SessionEvent` 事实日志，全链路只用 `authority` 导出的 Responses `Item` / `StreamEvent`，单写者同事务原子落盘，`Surface` 每次从日志实时折叠计算。

**必须做到：**
- **单调身份与不复用**：每行以 `(session_id, seq)` 定位，`seq` 单调分配且不回退；回退是删尾行，被删掉的 `seq` 永不复用，已封口（`settled`）行正文不可覆写。
- **统一权威类型与实时折叠**：会话存储、视图派生与流式回放全链路直接使用 `authority` 再导出的 Responses `Item` 和 `StreamEvent`，绝不并存第二套消息方言；行身份与折叠语义由 `SessionEvent`（`seq` / `surface_op` / `source_seqs` / `state`）承载，控制面行不进模型序列，`Surface` 经 `fold_surface` 实时算出。
- **单工作区单写者与原子事务**：每个工作区只允许一个 writer 串行写入会话库（读可并发），业务变更、版本推进与操作回执必须在同一事务原子落地，缺一不算成功。
- **幂等先于版本校验**：相同 `operation_id` 重试时先查操作回执，已执行则原样返回绝不重跑；期望版本与当前 revision 不一致时显式报错拒绝，不静默合并。
- **最小事实落库**：新增列或行类型前必须证明需求成立且属于事实而非推导；派生缓存值必须可从真源重算且永不当真源读。

**绝对不做：**
- 另起炉灶定义平行的 `Message`、`ContentBlock` 或自制 `StreamEvent` 方言，或把 `Surface` 持久化为第二份存储。
- 旁路开库、绕过 writer 直接写 SQL，或拿旧 revision 强行覆写已提交的新状态。
- 复用已删除的 `seq`、覆写已封口行正文，或把“提交后收信失败”误判为“未提交”（必须凭操作身份查回）。
- 添加预留字段、备用 JSON 或杂物列，或把推导结果当事实写回日志再当真相读。

**靠什么：**
- 依据：[SessionEvent](src/session/event.rs#SessionEvent)、[fold_surface](src/session/surface.rs#fold_surface)、[SurfaceOp](src/session/surface.rs#SurfaceOp)、[user_message](src/types/transcript.rs#user_message)、[session_seq_g1_envelope_vocab_matches_mental_model](src/types/death_list_gate.rs#session_seq_g1_envelope_vocab_matches_mental_model)、[WriterHandle.submit_blocking](src/session/data/writer.rs#WriterHandle.submit_blocking)、[execute](src/session/data/writer.rs#execute)、[record_commit](src/session/data/sqlite/ops.rs#record_commit)、[session.rs](src/session/data/sqlite/session.rs)、[schema.rs](src/session/data/sqlite/schema.rs)、[DATA.md](src/session/DATA.md)、[session_data_sql_death_list.rs](tests/session_data_sql_death_list.rs)
- 上层：[session-context](knowledge/domains/session-context.md)
- 相关：[session-service](knowledge/contracts/session-context/session-service.md)、[stream-projection](knowledge/contracts/session-context/stream-projection.md)、[context-delivery](knowledge/contracts/session-context/context-delivery.md)、[turn-lifecycle](knowledge/contracts/agent/turn-lifecycle.md)、[client-projection](knowledge/contracts/serve/client-projection.md)
