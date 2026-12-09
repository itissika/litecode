# LiteCode 会话数据（目标）

每层只答四件事：**职责、身份、形状、规则**。  
种类只写在 `SessionEvent` 的 `type`（代码字段 `event_type`）。SDK `Item` 只出现在 `item/*` 的 `data`，以及 AgentView 的装配结果。
旧文偶称 SessionLog，与代码类型 `SessionEvent` 同指一行业务日志；以代码为准。

---

## 标识

| 名 | 指什么 |
|---|---|
| `SessionId` | 哪一条会话 |
| `LogSeq` / `seq` | `SessionEvent.seq` 第几行。单调、不改号、不复用 |
| `CallId` | 一次 `item/tool_call` 与 `item/tool_result` 配对（Responses `call_id`） |
| `ItemId` | provider 流式/续传（Responses `id`）。不是 `LogSeq` |
| `TurnId` | Live 里这一轮是否在跑。可回放靠 `turn/end` 行 |

---

## 分层

```text
存   SessionMeta          现在的指针
     SessionEvent         会话流（磁盘为准，内存是热镜像）

算   脊骨 LogSeq[]        SessionEvent 按 surface_op 折出的可见序列

用   GateRow[]            脊骨的可提交形态（进门）
     AgentView            脊骨 → Item[]（给模型）
     HumanView            脊骨 → 卡片（给人）

活   Live                 本轮相位。不是 SessionEvent
```

写 SessionEvent 只有三种：`append`（新 `seq`）· `seal`（同一 `seq` 写终态）· `truncate`（从某条 `item/user` 起含该行删掉其后）。  
`truncate` 只删行、不回拨发号高水位：下一次 `append` 从 `sessions.next_seq` 取号，于是全量日志的 `LogSeq` 严格递增但**可以有空洞**（被删区间不会重现）。这是稳定身份的前提，全量加载不得再把空洞当错误。
AgentView 与 HumanView 都不回写。GateRow 是唯一提交口。能否开下一轮只问 Live。

---

## SessionMeta

| | |
|---|---|
| 职责 | 会话行：身份 + 这一刻的绑定与指针。不是时间线，也不是 SessionEvent |
| 身份 | `SessionId`（`id`） |
| 形状 | 下表全部字段。无隐藏列 |
| 规则 | 创建后不变的只写一次。会变的只表示「现在」。曾经怎样，写 `request/header` / `SessionEvent`。Codex 把 `SessionMeta` 塞进 rollout 第一行；DSH 的 `SessionHeader` 在日志外。LC 跟 DSH：Meta 在 `sessions` 行，不进 SessionEvent |

子会话是独立 Session（自己的 Meta + SessionEvent + Live）。父子只靠本表指针；子在跑 ≠ 父在跑。

### 身份（创建后不变）

对齐 DSH `SessionHeader`：id / cwd / 子会话谱系。不抄 Codex 的 originator、cli_version、analytics `source`、`forked_from`（LC 的 truncate 仍是同一 `id`）。

| 字段 | 类型 | 职责 |
|---|---|---|
| `id` | `SessionId` | 本会话 |
| `created_at` | i64 | 创建时刻 |
| `project` | String | 工作区路径（DSH `cwd`） |
| `parent_session_id` | `Option<SessionId>` | 子会话的父。根会话 `None`。不是 fork 谱系 |
| `parent_call_id` | `Option<CallId>` | 拉起本会话的那次 `item/tool_call`。与父 id 成对；DSH 无此列，LC 要按 call 找回子会话 |
| `subagent_depth` | u32 | 委托深度：根 `0`，子 = 父 + 1。对齐 DSH `delegationDepth`，重启后仍能限递归 |

### 现在绑定（可改指针）

当前选用。换绑定时改这里；该次请求的完整装配另 `append request/header`（DSH `EpochHeader`：config / system / tools）。不抄 Codex `base_instructions`、`dynamic_tools`、capability roots 进 Meta。

| 字段 | 类型 | 职责 |
|---|---|---|
| `agent_id` | String | 当前 agent（DSH `agentPreset` / Codex `agent_role`） |
| `model_id` | `Option<String>` | 当前模型目录 id；`None` = 未选定。不是 `api_model_id`（那是目录投影） |
| `thinking_tier` | String | 当前思考档 |
| `context_mode` | String | 当前上下文档 |
| `updated_at` | i64 | Meta 或预览最后一次改动 |

### 现在窗口指针

不是 `MAX(LogSeq)`。最大 seq 从 SessionEvent 算。对齐 Codex compact 窗口指针的精简版：只留「当前摘要行」和「脊骨从哪起」。

| 字段 | 类型 | 职责 |
|---|---|---|
| `compacted_seq` | `Option<LogSeq>` | 当前有效的 `compacted` 行。从未 compact 则为 `None`（现列 `checkpoint_seq`，`0` 改成 `None`） |
| `spine_from` | `LogSeq` | 脊骨起点。无 compact 时为日志起点。被换掉的行仍在 SessionEvent |
| `next_seq` | `LogSeq` | **发号高水位**：下一条 `append` 取的 `LogSeq`（现列 `sessions.next_seq`，旧库按每会话 `MAX(seq)+1` 回填）。持久化且只增；`truncate` 不回拨，所以被删的 seq 永不复用。与「当前 `MAX(LogSeq)`」——active tail，`truncate` 会下降，用来做 stale-turn/回退并发守卫——是两个独立的游标，实现上不得混用 |

### 现在产品指针

本体可在旁路文件；这里只留「现在用哪份」。

| 字段 | 类型 | 职责 |
|---|---|---|
| `todos` | `[{ content, status }]` | 会话待办整表；compact 不改这一列 |
| `plan_slug` | `Option<String>` | 当前 plan 文件的 slug；正文在旁路 |
| `preview` | String | 会话列表摘要，通常来自最近一条 `item/user` |
| `title` | `Option<String>` | 用户标题覆盖；`NULL` 回退 `preview`。纯展示覆盖层，不进 `SessionEvent` / `AgentView`，不 bump `revision` / `updated_at` |
| `folder_id` | `Option<String>` | 侧边栏文件夹；`NULL` 未分组。FK `ON DELETE SET NULL`；纯展示覆盖层，不进 `SessionEvent` / `AgentView` |

### 不进 SessionMeta

| 落在 | 字段 |
|---|---|
| Live / 线投影 | `TurnId`、相位、是否在跑、compacting、bash jobs、权限、token 统计 |
| 目录投影 | `api_model_id`、`label`、`context_window` |
| SessionEvent | 换过的模型/工具集（`request/header`）、回合起止 |
| 派生 | `max_seq`（active tail）、文件撤回锚点、FTS、meter |
| 不抄 | Codex `WorldState`、Guardian、Realtime、fork 线程 id、`memory_mode` |

---

## SessionEvent

代码类型：`src/session/event.rs` 的 `SessionEvent`。G1 词汇门钉住信封字段名。

| | |
|---|---|
| 职责 | 会话流唯一真源 |
| 身份 | 每行一个 `seq`（`LogSeq`） |
| 形状 | `{ seq, time, type, data, surface_op?, source_seqs?, state, ignorable? }` |
| 规则 | 新能力只加 `type`。未知 type：行保留；无 `surface_op` 则不进脊骨，两 View 跳过 |

- `type`：业务种类字符串（serde 名；代码字段 `event_type`）。`item/*` 的 `data` 是 Responses Item；提醒、compact、控制面各有自己的 `data`。
- `surface_op`：折叠算子（Append / Replace{start,end} 等）。Surface 由 fold 从日志算出，不是第二份存储。控制面行通常不带 `surface_op`，不进模型对话序列。
- `source_seqs`：本行引用/替换所依据的先前 `seq`（例如 compact 摘要）。配对工具调用仍用 `CallId`，不靠 `source_seqs`。
- `state`：行生命周期（流式中 / 终态）；缺失即非法，客户端不得猜「已定稿」。

`data` 的 schema 由 `type` 决定。过大则外置 blob，`seq` 不变。

### type（kind）

#### `item/*` — `body` 即 Responses `Item`

| kind | 脊骨 | HumanView | AgentView | body |
|---|---|---|---|---|
| `item/user` | 追加 | 气泡 | 原样 | `message` + `role=user` |
| `item/assistant` | 追加 | 气泡或思考 | 原样 | assistant `message` 或 `reasoning` |
| `item/tool_call` | 追加 | 按工具名 | 原样 | `function_call`（含 `call_id`） |
| `item/tool_result` | 追加 | 按工具名 | 原样 | `function_call_output`（含 `call_id`） |

权威里 `role=user` 的 `message` 只来自 `item/user`。`truncate` 锚点也只许这个 kind。  
工具卡片：新会话不发出名为 `bash`、`wait_shell`、`kill_shell` 的 function call。旧 Item 仍可回放（`bash` 仍是命令卡片，另外两个走通用行）。edit / write → diff；mcp → MCP；subagent → 子会话；其余 → 通用行。

#### `compacted` — 改脊骨

| kind | 脊骨 | HumanView | AgentView | body |
|---|---|---|---|---|
| `compacted` | 本行替换 `[from, to)`。被换行仍在 SessionEvent | 切痕，不展示摘要 | **不是** durable assistant Item；只有 projector 把 role-free body 投影成 user checkpoint | `CompactedBody { summary, from, to, at?, provider_id? }`（无 role；provider_id 是支付摘要请求的 provider，旧行缺省归 unknown） |

`compacted` 的持久 body 永远保留原始 `summary` 文本和 `from/to`，不写 `role`。`at` 是切点冻结那一刻的尾部 seq，只给 HumanView 定位这一行用（后台压缩时摘要跑在主 loop 之外，行的自称 seq 是提交时刻，会让切痕落到主 loop 之后新增内容的下面）；`at` 不参与 shadow 区间，旧行缺省，读不到就按自身 seq 画。

AgentView/projector 在读取边界把它展开成唯一形状：

```
<system-reminder>
{summary}
</system-reminder>
```

该消息的角色是 `user`，只在投影结果中出现，绝不回写 SessionEvent。旧库 summary 文本若以 `[Conversation summary]` 或 `[Aggressive summary]` 开头，只在 projector 边界剥掉标签；cut、rebase、role 等决策一律使用结构化 checkpoint 身份，绝不解析文本前缀。

摘要验收只检查 provider finish 为 `Completed`、trim 后非空、无 tool call/image、且 `summary_tokens < source_tokens`；失败时以完全相同的请求重试一次，第二次失败是硬失败且不写 checkpoint。不存在质量分、章节、anchor、placeholder 或 prior-summary 验收启发式。

#### `ctx/state` 与 `ctx/event` — 去中心化上下文投递

内核不再持有中心化提醒引擎（原 `src/reminder/` 已物理删除），也不解析任何业务枚举或业务字段。内核只提供两个业务无关的基础能力：

1. **只读活脊骨视图** `ContextSpineView`：记录当前活脊骨上已落盘的 `latest_states: Map<key, version>`、`seen_event_ids: Set<event_id>` 以及 `has_checkpoint: bool`（活脊骨是否以压缩摘要起步）。压缩（`compacted`）或回退（`truncate`）后，旧脊骨上的 `ctx/state` 自动离开 `ContextSpineView`，无需维护专用恢复行。
2. **通用投递箱与原子批次落盘** `ContextBox` + `CommitContextBatch`：外部提供方按自身节奏调用 `SessionService::deliver_context` 投递 `ContextDelivery::State`（活状态，按 `(key, version)` 幂等）或 `ContextDelivery::Event`（一次性事件，按 `event_id` 持久幂等，可带 `replace_key` 合并未落盘事件），并声明可见性（`Visible` / `Hidden`）与空闲唤醒策略（`NoWake` / `WakeIfWatched`）。

单步顺序固定为：**`compact_if_needed` → 单次 `sync_request_seam` → `prepare_view`**（即使发生压缩也只同步一次上下文）。请求缝隙采用 **非破坏性 `peek_all` → 单事务 `CommitContextBatch` → 落盘成功后 `ack`**，落盘失败绝不丢失待投递项，无需回滚胶水。

- **同缝隙隐藏活状态自动合并**：同一批次中来自不同提供方的多个隐藏（`visible: false`）`ctx/state` 更新由内核按业务无关规则合并为**一条** `ctx/state` 行（`entries: [{ key, version }, ...]`、`text` 以 `\n\n` 连接），保持「一行 = 一个 `seq` = 一个 `<system-reminder>` user Item」，避免连续多条 user Item 冲淡模型权重，同时保证已发送前缀的 Prompt Cache 稳定。可见状态与 `ctx/event` 各自独立占行。
- **幂等与去重**：同一缝隙重复 `key` 只保留最新值；活脊骨已存在相同 `(key, version)` 的状态自动跳过；`ctx/event` 通过同事务 `session_operations`（`ctx_event:{event_id}`）实现跨压缩/跨重启持久幂等。
- **统一空闲唤醒**：`runtime/context_wake.rs` 仅询问业务无关的 `has_waking_context(session_id)`，满足有 UI 订阅且会话空闲时以 `TurnInput::Wake` 拉起回合，由首个请求缝隙原子落盘。

| kind | 语义 | HumanView | body |
|---|---|---|---|
| `ctx/state` | 活状态快照（按 `(key, version)` 幂等） | `visible=false` 隐藏（带 `hidden: true`）；`visible=true` 渲染为系统切痕 | `{ entries: [{ key, version }], text, visible, display?: { summary?, target_session_id? } }` |
| `ctx/event` | 一次性异步事件（按 `event_id` 持久幂等） | 同上，优先展示 `display.summary`，带 `target_session_id` 时可点击跳转 | `{ source, event_id, text, visible, display?: { summary?, target_session_id? } }` |

当前外部提供方自治清单：
- **活状态提供方**（`runtime/context_providers.rs`）：
  - `env`（工作目录/系统/日期）：按 `(key, version)` 实时差分投递；
  - `todo`（待办）、`plan`（活动计划，每次缝隙仍无感校验并清理已删计划文件）、`memory`（会话记忆）：彼此完全解耦，且仅在压缩后（`has_checkpoint && state_version(key).is_none()`）恢复投递一次（同缝隙与 `env` 自动合并为单条 `ctx/state`），平时不复读模型自身工具调用结果。
- **一次性事件提供方**：后台 bash 进程退出/用户 Kill（仅汇报退出本身，不夹带运行中列表；已被 `wait` 消费则撤回待投递事件；`WakeIfWatched`）；子会话结束（`settled`，`WakeIfWatched`）、子会话被停止（`stopped`，`NoWake`）、子会话被删除（`deleted`，`NoWake`，无跳转目标）。
- **已移除主动推送**：外部文件变更主动提醒（原 `FileTracker` / `reminder/files_changed`）、`reminder/knowledge_status` 旁路、运行中后台任务活状态推送（原 `reminder/background` 与 `background_job_ids`）、`reminder/restore` 专用行。

#### 历史 `reminder/*` — 只读冻结回放

旧 SQLite 库中已存在的 `reminder/*` 行保持只读可加载（禁止新写）：AgentView 直接按 `data.text` 渲染为 `<system-reminder>\n{text}\n</system-reminder>`；HumanView 按原可见性展示（`reminder/bash_exit`、`reminder/subagent_settled` 可见，其余隐藏）；已退役的 `reminder/model` 与 `reminder/step_budget` 仍降级为 `Unknown(ignorable=true)` 不进脊骨。

#### 系统代发的用户消息 — 不是人键入；body 仍是 user `Item`

| kind | 脊骨 | HumanView | AgentView | body |
|---|---|---|---|---|
| `plan/execute` | 追加 | 切痕「<计划文件> 开始执行」 | 原样 user `Item` | 与 `item/user` 相同的 message JSON |

「执行计划」按钮由前端代发：文本是前端常量，后端以 `plan/execute` 落盘（**不是** `item/user`）。所以它**不**参与 revert 锚点（`SQL_ANCHOR_SEQ` 只数 `item/user`），也不落进提醒切痕。写入成功后回合以 `TurnInput::Wake` 启动，运行时不再补一条 `item/user`。写入失败则退化为普通用户消息。排队中的用户消息同样先落成 `item/user`，再 Wake。

#### 控制面 — 不进脊骨，两 View 都不读

| kind | body |
|---|---|
| `turn/start` | `{ turn }` |
| `turn/end` | `{ turn, reason: completed \| cancelled \| error \| max_steps \| hook_blocked }` |
| `request/header` | `{ provider, model, thinking_tier?, context_mode?, … }` 当时调用绑定（DSH `EpochHeader.config`） |

### 不是 kind

| | 落在哪 |
|---|---|
| `seal` | 写原语：同一 `LogSeq` 上把未终态的 `item/assistant` 或 `item/tool_call` 写成终态。取消本轮用这个 |
| 未配对 call 的补 `Item` | 只出现在 AgentView |
| `step/*`、流式 chunk | Live |
| 网络失败 | Live；`turn/end.reason=error`。不另写 reminder |

---

## Item

| | |
|---|---|
| 职责 | 模型原子 |
| 身份 | 无（`ItemId` / `CallId` 都不是 `LogSeq`） |
| 形状 | SDK `message` / `reasoning` / `function_call` / `function_call_output` |
| 规则 | 人键入的 user `message` 记 `item/user`。上下文投递记 `ctx/state` 或 `ctx/event`（历史只读 `reminder/*` 仍可回放），body 含写入时冻结的 `text`；AgentView 投影成带 `<system-reminder>` 的 user `Item`。新会话不单独发 `bash` / `wait_shell` / `kill_shell`；旧的这类 Item 仍是 `function_call`，可以回放。websearch 仍是 `function_call` |

---

## 脊骨

| | |
|---|---|
| 职责 | 折叠之后，两个 View 和 GateRow 共同看见的 `LogSeq` 序列 |
| 身份 | 无，从 SessionEvent 算出 |
| 形状 | `LogSeq[]` |
| 规则 | 打开全量算一次，之后随 `append` / `seal` / `truncate` / `compacted` 增量改。不是 token 预算，也不是 AgentView |

---

## GateRow

| | |
|---|---|
| 职责 | 把脊骨变成可 `append` / `seal` 的工作集 |
| 身份 | `log_seq: Option<LogSeq>`（`None` = 尚未入账） |
| 形状 | `{ log_seq, kind, body }` |
| 规则 | 一份。只交相对上次的 delta。从脊骨装入时 `log_seq` 皆 `Some`。`seal` 只作用于未终态的 `item/assistant` 与 `item/tool_call` |

---

## AgentView

| | |
|---|---|
| 职责 | 这一步发给 provider 的 `Item[]` |
| 身份 | 无 |
| 形状 | 按脊骨取 `body`；`compacted` 是 role-free `CompactionCheckpoint`，仅由 `working.rs` projector 生成 user `Item` |
| 规则 | 可跳过、裁剪、补未完成 call。不回写 SessionEvent |

---

## HumanView

| | |
|---|---|
| 职责 | 人怎么看见脊骨上的每一行 |
| 身份 | 投影仍挂在那一行的 `LogSeq` |
| 形状 | 由 kind（工具则再加 `name`）决定 |
| 规则 | 不另存一份时间线 |

---

## Live

| | |
|---|---|
| 职责 | 这一轮跑到哪 |
| 身份 | `TurnId` |
| 形状 | 相位、流式、权限、token |
| 规则 | 与 SessionEvent 分权。开不开下一轮只问这里 |

---

## 回合

```text
SessionEvent → 脊骨 → GateRow（已入账行 log_seq 皆 Some）
append  item/user | ctx/state | ctx/event | plan/execute | item/* | compacted | 控制面
seal    未闭合的 item/assistant 或 item/tool_call     → 取消本轮
AgentView = 装配(脊骨)
结束    已入账 LogSeq 不再当新行提交
```

---

## 旁路

meter、FTS、plan 文件正文、配置：派生或邻接，不另立时间线。当前 plan 的 slug 在 SessionMeta。

---

## 物理所有权

| | |
|---|---|
| 职责 | 谁可以碰 `sessions.db` 以及与行生命周期绑定的文件 |
| 身份 | 一个 workspace 一个 `SessionData` 写所有者 |
| 形状 | writer actor（队列 256）+ 只读执行器（不设并发上限）+ BlobStore |
| 规则 | 只有持有 `WorkspaceWriteLease` 才能构造 RW `SessionData`。code-search worker / 只读 CLI 只能拿 `SessionDataReader`。调用方看不到 `Connection`、事务或 DB 路径 |

读写模式：写连接 `WAL` + `foreign_keys=ON` + `synchronous=FULL` + 5s busy timeout。每个命令一个短 `BEGIN IMMEDIATE`。事务内不做文件 I/O、模型调用、广播或进程锁。blob 先原子落盘，事务只登记引用。

取消：入队前可取消；已接纳 mutation 必须提交或明确失败。内存投影、广播、索引 delta 只在 commit 之后按 `CommitReceipt` 更新。

幂等：`(session_id, operation_id)` 重复提交返回原 receipt，不得再 append。同 `expected_revision` 的双写一个成功、一个 `SessionConflict`。

派生：FTS 是同一事务里的 external-content 投影。`session_change_log` 是 semantic 增量水位。index 文件可丢，用 `last_change_id` 追平。
