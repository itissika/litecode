```node
node : session-model
status : enabled
summary : 会话以业务日志为唯一真源，seq 标定身份，Surface 由日志实时折叠派生。
domain : session-context
x : 34
y : 556
w : 416
h : 430
```

**背景：** 如果会话同时维护原始记录与第二份对话存储，顺序、回退、压缩与多端同步会迅速分叉，必须把身份、顺序和正文统一收敛到单条事实日志上。

**目标一句话：** 会话是一本只追加的 `SessionEvent` 事实日志，`seq` 标定唯一身份，对话视图 `Surface` 每次从日志实时折叠计算，绝不存第二份副本。

**必须做到：**
- **单调身份与不复用**：每行以 `(session_id, seq)` 定位，`seq` 单调分配且不回退；回退是删尾行，被删掉的 `seq` 永不复用。
- **统一日志信封与折叠**：行身份与折叠语义由 `SessionEvent`（`seq` / `surface_op` / `source_seqs` / `state`）承载；`item/*` 行装 Responses Item，提醒、压缩与控制面各有业务正文，控制面行不进模型序列；`Surface` 通过 `fold_surface` 按 `seq` 应用追加、替换与压缩屏蔽区间实时算出。
- **最小事实落库**：新增列或行类型前必须证明需求成立、已有数据不足且属于事实而非推导；若缓存计数或摘要等派生值，必须可从真源重算且永不当真源读。
- **唯一写入口**：所有变更经单 writer 同事务落地，遵循幂等先于版本校验的写路径约束。

**绝对不做：**
- 自造平行消息信封或 `Message` / `ContentBlock` 方言，或把 `Surface` 持久化为第二份存储。
- 复用已删除的 `seq`，或覆写已封口（`settled`）行的正文。
- 把“提交后收信失败”误判为“未提交”；COMMIT 可能已落库，必须凭操作身份查回。
- 添加预留字段、备用 JSON 或杂物列，或把推导结果当事实写回日志再当真相读。

**靠什么：**
- 依据：[SessionEvent](src/session/event.rs#SessionEvent)、[fold_surface](src/session/surface.rs#fold_surface)、[SurfaceOp](src/session/surface.rs#SurfaceOp)、[session_seq_g1_envelope_vocab_matches_mental_model](src/types/death_list_gate.rs#session_seq_g1_envelope_vocab_matches_mental_model)、[session.rs](src/session/data/sqlite/session.rs)、[writer.rs](src/session/data/writer.rs)、[schema.rs](src/session/data/sqlite/schema.rs)、[DATA.md](src/session/DATA.md)
- 上层：[session-context](knowledge/domains/session-context.md)
- 下层：[session-write-path](knowledge/contracts/session-context/session-write-path.md)
- 相关：[item-authority](knowledge/contracts/session-context/item-authority.md)、[reminder-log](knowledge/contracts/session-context/reminder-log.md)、[turn-lifecycle](knowledge/contracts/agent/turn-lifecycle.md)、[client-projection](knowledge/contracts/client-ux/client-projection.md)
