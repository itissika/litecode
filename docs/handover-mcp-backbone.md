# LiteCode MCP-First 深度重构交接文档（WIP / 未完成）

> **当前分支**：`Cloud_Gemini`
> **工作区**：WSL `/home/sika/litecode`（后续 eval 统一收敛到 WSL，除明确 Windows 环境特化题外）
> **状态总览**：Phase 1（4 独立 crate）✅｜Gate 1 首轮 vs Serena ✅｜Phase 2（内核初劈）✅｜**Phase 2.5（破坏性深清理 + 架构纠偏）生产代码已完成且 `cargo check --workspace --bins` 全绿，测试目标尚未收绿（先红态）**｜Phase 3（消双份引擎）待开始｜Phase 4（WSL 扩题产品 Eval + Tracing 深挖）待开始｜Phase 5（Harbor 打包 + `panel12` 横评 + `knowledge/` 收口）待开始。

---

## 1. 背景

* **评测实证（`~/eval/panel12-v4.1-flash-report.md`、`~/eval/panel12-friction-heatmap.md`）**：
  * 旧版 LiteCode 在 `panel12` 上虽 12/12 全过且总 token 胜 `codex`（`0.87×`），但大盘失血集中在两道退化成单发 `exec_command` 的大仓题：`featurebench-metaflow-stub`（8.10M / 18.1× LAG）与 `swebench-sklearn-25102`（6.88M / 1.78× LAG），`exec_degradation` 与成本倍数相关性 `r = 0.603`。
  * `src/ptc/`（`run_code` QuickJS 编排容器）本身极其干净、零业务耦合；臃肿僵化的是外围 30+ 耦合宿主的内置 `src/tools/*`、自造 `custom_tools` 协议、静态 `sdk/` Node 生成链、二等公民 `src/mcp/`，以及内核里为旧内置工具堆积的锁队列、声明式规则引擎、后台命令托管器与双份状态表。
* **Gate 1 实证（`pi 1.5.2 --no-builtin-tools` 上 `coding-mcp` vs `Serena v2.1.1 REPL`，报告在 `/home/sika/eval/jobs/gate1-g1py/report/gate1-report.md`）**：
  * `featurebench-metaflow-stub`：`coding-codemode` 386K tok / 19 req / 89.9s PASS（比旧 LiteCode 8.10M 省 **95.2% / 21.0×**，胜 Codex 448K / Pi 657K，比 Serena 少 17% req、快 26%）；
  * `swebench-sklearn-25102`：`coding-codemode` 9.19M tok / 145 req / 1335.5s PASS（比 Serena 10.51M / 177 req / 1737.2s 少 18% req、少 12.5% tok、快 23%）。
* **为何做 Phase 2.5（破坏性深清理）**：
  * `9c488338` 虽然删了旧内置工具文件并让编译/单测先绿，但复查发现内核仍残留 **~1.9 万行**僵尸基建与架构断层：6 个内置 Agent Prompt 全是旧工具名、`McpConnectionPool` 多会话/父子 Agent 并发会互杀 MCP 进程、`HostBridge` 单槽位弹窗会串会话、`plan` 模式写锁因旧名失效、`Safe` 下 `coding.exec` 双层审批打架并误杀 `explore` 只读命令、Web 前端的 Todo/Plan/Memory 与后台 Bash 监控面板与外置 MCP 断联成空壳。
  * **用户明确要求**：内核彻底删干净，破坏性无妥协重构为正确形态，**宁可先红炸编译也不接受历史遗留双路旁路和注释噪音**；前端体验必须 100% 无损（通过标准 MCP 资源订阅/读取实现）；后续产品题必须扩题并用真实运行把并发互杀、越权、弹窗、投影等隐患真正炸出来验证。

---

## 2. 目标（北极星架构）

* **LiteCode 内核只保留**：
  1. `LLM Loop + Session/Context`（`ContextSpineView` + `ContextBox` 业务无关上下文投递，不存业务状态副本）；
  2. `src/ptc/`（纯粹、极薄的 `run_code` QuickJS 编排容器 + 通用形状渲染 + 20KB 视图预算/50-50 落盘）；
  3. **一等双向 MCP 2025-06-18+ Client/Pool/Bridge**：全双工 `id` 多路复用、`notifications/cancelled`、`outputSchema` → 纯 Rust 生成 TS 类型、`annotations` 通用并发/权限门闸、`_meta.session_id` 多会话隔离、`roots/list`、`elicitation/create` → 按会话路由 `AskRegistry`、`resources/subscribe` + `notifications/resources/updated` → 前端 WS 实时投影 + 上下文注入 + 空闲唤醒；
  4. Loop 原语（`subagent.*`、`bot.*`）与 IDE 桌面端服务（交互式人类 PTY、文件树/监听、Apps、Daemon 多工作区）。
* **单一 Cargo Workspace + 零反向依赖共享引擎/独立 MCP crate**：
  * `crates/litecode-lsp`：Attach-or-Embed 共享 LSP 引擎（Daemon 与 `coding-mcp` 同区单实例共享）。
  * `crates/litecode-retrieval`：Attach-or-Embed 共享代码检索引擎（`ipc-client` 默认零重依赖 / `lexical` / `semantic` / `ort-cuda`）。
  * `crates/coding-mcp`：独立跨 Harness MCP 服务器（7 核心工具 + 7 LSP + 可选 `code_search` + `--writable-dir` 写白名单 + `coding://jobs` & `coding://jobs/{job_id}` 标准 MCP 资源订阅）。
  * `crates/mind-mcp`：工作区级常驻多会话单实例 MCP 服务器（12 工具 + `mind://sessions/{sid}/{todo,plan,memory}` 与 `mind://knowledge/index` 资源模板/通配订阅 + `elicitation/create`）。
  * **（待完成）共享 Knowledge & Session Search**：彻底消灭 `src/knowledge/` 与 `crates/mind-mcp/src/knowledge/`、`src/engines/session_search/` 与 `crates/mind-mcp/src/session_search/` 的双份平行实现，做到与 LSP/Retrieval 同构的人机共享单真源。

---

## 3. 关键不变量（铁律）

### 必须做到的（Must-Do）
1. **零反向依赖**：`crates/*` 严禁依赖根 `litecode` crate。
2. **前端体验 100% 无损**：Web/Desktop 的 Todo 面板、Plan 面板、Memory 面板、后台命令监控（`bash/jobs`、`bash/tail`、`bash/kill`）、后台完成自动唤醒、Knowledge 面板、全局搜会话（`SearchPanel`）、LSP 编辑器集成、交互式终端 PTY 全部保持无损可用；Agent 侧数据一律通过标准 MCP `resources/subscribe` + `resources/read` + `tools/call` 投影，绝不在内核造第二份存储。
3. **统一对称命名空间**：`run_code` 内所有 MCP 工具统一为 `tools.<server_id>.<tool_name>()`（无 `mcp_` 前缀），如 `tools.coding.read`、`tools.coding.apply_edits`、`tools.mind.todo_write`、`tools.mock.echo`。
4. **绝不退化 `apply_edits`**：多文件、多块、串行执行、单块失败跳过不炸整批、`results.len() == edits.len()`、部分失败返回 `isError: false` + `structuredContent.ok == false` + 清晰诊断、批后每修改文件触发一次 LSP Error 诊断。
5. **并发安全与隔离**：
   * 同工作区多会话并发、主 Agent（`all`）与 `explore`（`safe`）或 `plan` 并发时，绝不互相杀掉/重启彼此的 MCP 子进程（`builtin:mind` 单实例按 `_meta.session_id` 隔离；`builtin:coding:{all,safe,plan}` 按策略隔离）。
   * 并发多 turn 的 `elicitation/create` 必须按 `session_id` 精准路由到发起会话的 `PermissionSink`，严禁互相覆盖或误清。
6. **单一权限边界**：
   * `plan` 模式通过内核 + `coding-mcp --writable-dir .litecode/plan` 双重锁死写权限仅限 `.litecode/plan/`；
   * `coding.exec` 在 `Safe` 下由 `coding-mcp --policy safe` 做细粒度只读分类与 `elicitation/create` 审批，内核不对其做粗粒度 `annotations` 二次拦截（避免重复弹窗与误杀 `explore` 只读命令）。
7. **硬门禁验收顺序不变**：**必须先过扩题后的产品题 Eval 并深挖 Tracing 确认零摩擦/零隐藏问题 → 再打 `panel12` 横评 Eval + 6 维摩擦热力图对比旧基线 → 最后同步 `knowledge/` 契约并收口提交**。

### 绝对不做的（Never-Do）
1. **绝对不留双路旁路、兼容化石与注释噪音**：删掉的功能（`custom_tools`、`websearch`、`browser_*`、`webfetch`、`workspace.help/refresh/status`、内核文件锁队列、旧声明式 `ToolPolicy`、内核 `agent_jobs`、内核 SQLite `todos_json`/`memory_json`/`active_plan_slug` 写入双真源）不留空壳函数、不留死字段、不留误导注释。
2. **绝对不把 `mind` 业务写死回内核**：内核不解析业务状态，只做通用 MCP 资源订阅投影与 `ContextBox` 投递。
3. **绝对不为过测试而放宽断言或造假数据**：遇到失败或摩擦，必须通过真实运行和 Tracing 定位根因后修复。
4. **绝对不在 `coding-mcp` 中引入持久 PTY 状态机或另造 `outline`/`read_symbol`**：`exec` 保持无状态非交互管道，符号大纲归 LSP `document_symbol`。

---

## 4. 阶段总览

| 阶段 | 内容 | 状态 |
|---|---|---|
| **Phase 1** | 4 个独立 crate（`coding-mcp`/`mind-mcp`/`litecode-lsp`/`litecode-retrieval`）+ 黑盒一致性 + Pyright 修复 | ✅ 完成 |
| **Gate 1** | `pi 1.5.2 --no-builtin-tools` 上 `coding-mcp` vs `Serena v2.1.1 REPL` 首轮 2 题实测 | ✅ 双胜完成 |
| **Phase 2** | 内核升级双向 MCP 2025-06-18+、初删旧内置工具与 `sdk/`、接通 Daemon 共享 IPC、对齐 Web/Desktop | ✅ 完成 |
| **Phase 2.5** | **破坏性深清理 + 架构纠偏**（死亡清单 1–8 物理清除 + 改造清单 1–4 & 6） | 🟡 **进行中（生产代码全绿，测试待收绿）** |
| **Phase 3** | **消灭双份引擎**（Knowledge 与 Session Search 收口为共享单真源，删掉内核/mind 重复实现） | ⬜ 待开始 |
| **Phase 4** | **门禁 #2 前半段**：在 WSL 构建扩题产品可用性套件 `eval/usability/` + 真跑 Eval + Tracing 摩擦深挖 | ⬜ 待开始 |
| **Phase 5** | **门禁 #2 后半段 + 终局收口**：Harbor 便携三件套打包 + `panel12` Eval + 6 维摩擦热力图 + `knowledge/` 契约同步 | ⬜ 待开始 |

---

## 5. 现阶段精确状态（Phase 2.5 当前切片）

### 5.1 本次 WIP 提交已完成（114 文件，+1,408 / -19,278 行）
1. **统一 Cargo Workspace**：根 `Cargo.toml` 合并 5 个成员（`.` + `crates/{litecode-lsp,litecode-retrieval,coding-mcp,mind-mcp}`），删除 4 个子 crate 的独立 `[workspace]` 和 4 份重复 `Cargo.lock`；`src/mcp/builtin_servers.rs` 简化二进制定位。
2. **物理删除 18 个历史遗留文件**：
   * 工具管线僵尸锁与助手：`src/tool/{resource_gate,write_lock,run_scope,clamp,coords,file_identity,result_projection}.rs`、`src/tools/file_path.rs`；
   * 空转声明式权限引擎：`src/permission/{policy,evaluate,matchers}.rs`；
   * 僵尸后台命令托管器：`src/terminal/{agent_jobs,ansi,decode,tee}.rs`（`src/terminal/mod.rs` 收敛为纯人类交互 PTY + `kill_process_tree` + 薄 DTO）；
   * `custom_tools` 残余：`src/config/suite_bindings.rs`、`src/config/guides/custom_tools.md`。
3. **`custom_tools` / `websearch` / 旧指南全栈清零**：清理 `src/config/{schema,gate/mod,manager,resolved,workspace,global_db/schema.sql,global_db/mod,settings_writer,guides}.rs`、`src/config/guides/*.md`、`src/serve/{settings,router}.rs`、`src/cli/cli.rs`。
4. **6 个内置 Agent Prompt + 观测对齐**：
   * `src/config/global_db/prompts/{default,explore,general,plan,verification}/work.md` & `harness/code_runtime.md` 全量改为 `tools.coding.*` / `tools.mind.*` / `tools.subagent.*`；
   * `src/tool/executor.rs`、`src/runtime/friction.rs`、`src/session/transcript_file.rs` 对齐 `<server>.<tool>` 与 `coding.read` 的 `offset`/字符串 `lines` 格式。
5. **权限与策略单一边界**：
   * `src/permission/{action,presets,floor,messages,engine,mod}.rs` 重写：修 `plan` 写锁匹配 `coding.write`/`coding.apply_edits`；`coding.exec` 委托 `coding-mcp --policy safe` 审批不二次弹窗；`src/tool/authorize.rs` 修复摘要提取；
   * `crates/coding-mcp` 增加 `--writable-dir`（`plan` 模式锁死 `.litecode/plan`）。
6. **并发隔离 + 标准 MCP 前端投影桥**：
   * `crates/coding-mcp` 实现标准 MCP `resources/{list,templates/list,read,subscribe,unsubscribe}`（`coding://jobs`、`coding://jobs/{job_id}`）+ `_meta.session_id` 归属与 `elicitation/create` 回传；
   * `crates/mind-mcp` 升级为工作区级多会话单实例（按 `_meta.session_id` 隔离状态，暴露 `mind://sessions/{sid}/{todo,plan,memory}` 与通配订阅 `mind://sessions/*/{todo,plan,memory}`）；
   * `src/mcp/{mod,client,http,pool,host_bridge,builtin_servers}.rs` + `src/tools/mcp_tool.rs` + `src/tool/registry.rs` + `src/runtime/mod.rs` 接通 `_meta.session_id` 透传、按策略隔离 `builtin:coding:{all,safe,plan}`、常驻 `builtin:mind`、以及 `RuntimeMcpHostBridge` 按 `session_id` 映射 `PermissionSink`；
   * 新建 `src/serve/mcp_projection.rs`：订阅 `mind://` 与 `coding://jobs` 资源推送，驱动前端 `TodoProgress`/`PlanChanged`/`MemoryUpdated`/`BashJobs`/`bash/tail`/`bash/kill`、`SessionSnapshot` 水合，以及后台任务自然退出投递 `ContextBox`（`WakeIfWatched`）；移除 `AgentDeps`/`AgentRuntime` 旧 `emit_todo_progress`/`emit_plan_changed`。

### 5.2 当前编译与测试真相（实测）
* ✅ **`cargo check --workspace --bins`**：**PASS（0 errors）**（`litecode`、`coding-mcp`、`mind-mcp`、`litecode-lsp`、`litecode-retrieval` 全绿）
* ✅ **`cargo test -p coding-mcp`**：**14/14 PASS**
* ✅ **`cargo test -p mind-mcp`**：**9/9 PASS**
* 🔴 **`cargo check --tests` / `cargo test --lib`**：**未绿（处于“先红态”）**，原因集中且清晰：
  1. `litecode` lib 单元测试（20 errors）：`src/config/settings_writer.rs` 尾部测试仍残留已删 `write_workspace_custom_tool`/`custom_def` 等引用（少量清理即可）；
  2. `tests/` 集成测试与共享夹具：
     * `tests/common/fake_deps.rs` 仍实现已删 `AgentDeps::emit_todo_progress`/`emit_plan_changed`；
     * `tests/common/{mod,seed,workspace_fixture}.rs` 及部分集成测试（`turn_prefix_stability`、`stage_a_ctx_consistency`、`session_new_first_snapshot`、`compact_failure_calibers`、`workspace_process_contract`、`eval_profile`、`settings_api` 等）仍引用已删 `CustomToolDefinition`、`workspace_custom_tools`/`workspace_custom_suites`、`WorkspaceWriteLock`、`CodeToolHost::new` 旧 7 参签名、`run_tool` 旧 13 参签名；
     * `tests/subscribe_bash_hydration.rs` 仍直接操作已删 `TerminalHub.jobs` / `TerminalHub::kill`（需改写为测 `mcp_projection` + 真实 `coding-mcp` 的 `coding://jobs` 订阅与水合）。

### 5.3 Phase 2.5 尚未收尾的一小块内核残留
* **内核 SQLite `sessions` 表的旧 Todo/Plan/Memory 读写路径**（`src/session/{manager,data/writer,data/sqlite/session,service/support}.rs` 中的 `todos_json`/`memory_json`/`active_plan_slug`/`note_plan_tool_touch` 等）：前端与上下文均已不再消费，需把死写入方法、死命令和死单测彻底清掉（仅保留 `TodoItem`/`TodoStatus`/`MemoryEntry` wire DTO 或老库读兼容如确有必要，避免双真源噪音）。
* **`src/terminal/pty.rs` 死字段/方法警告**：`output`/`output_path`/`take_output` 已无 agent PTY 写入方，可顺手清理零警告。
* **补齐新能力 Rust 集成测试**：为 `coding-mcp` 新增 `--writable-dir` 拒绝越界写入、`coding://jobs` 订阅/读 tail/停任务测试；为 `mind-mcp` 新增双会话并发 `_meta.session_id` 隔离测试；在 `tests/mcp_integration.rs` 新增**主从 Agent（`all` vs `safe`/`plan`）并发不互杀进程 + 双会话并发 `HostBridge` 弹窗路由不串台 + `mcp_projection` 实时推送与水合**集成测试。

---

## 6. 接下来的工作（严格按顺序推进）

### Step 1：收绿 Phase 2.5（约 0.5 天）
1. 清理 `src/config/settings_writer.rs` 残余测试与 `tests/common/*` + `tests/*.rs` 的旧签名/已删类型引用；
2. 清理 `src/session/` 内残留的死 SQLite Todo/Plan/Memory 写入路径（保留纯 wire DTO），并消除 `src/terminal/pty.rs` 等新增死代码警告；
3. 重写 `tests/subscribe_bash_hydration.rs` 并补齐上述多会话并发隔离、`plan` 写锁、`mcp_projection` 的 Rust 集成测试；
4. 门禁全绿：`cargo test --workspace` + `web/`（`npx tsc -b && npm test`）+ `desktop/`（`npm run build && npm test`）。

### Step 2：Phase 3 — 消灭 Knowledge & Session Search 双份平行实现
1. **Knowledge 收口**：
   * 抽共享零反向依赖 crate `crates/litecode-knowledge`（合并 `src/knowledge/` 与 `crates/mind-mcp/src/knowledge/` 的语料、文档解析、symbol/fsref 校验、enclosing scope）；
   * 根 `litecode` 保留文件监听常驻索引与前端 `/api/workspace/knowledge` + `/symbol-refs` + WS `knowledge/changed` 推送；`mind-mcp` 直接复用 `litecode-knowledge`（或按需通过轻量 IPC 附着 Daemon 共享索引，避免大仓重复扫描）。
2. **Session Search 收口**：
   * 核查 `src/engines/session_search/`（16 文件 / ~8,900 行）被前端 `SearchPanel.tsx`（`POST /api/workspace/search` 的 `session_page`）实际使用的核心路径；
   * 把 Session Search 检索核心抽为共享模块/crate（零反向依赖根 crate，或放入 `crates/litecode-retrieval` / 新建 `crates/litecode-session-search`），彻底删除 `crates/mind-mcp/src/session_search/` 与内核的重复拷贝，让人机搜会话排序与过滤 100% 同源。
3. 门禁：`cargo test --workspace` + `tests/architecture_layers`（增加“crates/* 零反向依赖”与“无双份实现”守卫）。

### Step 3：Phase 4 — WSL 扩题产品可用性 Eval + Tracing 深挖（门禁 #2 前半段，必须先过）
> **现状提示**：`eval/*` 被 `.gitignore` 忽略（仅 `eval/profile.toml` 入库），WSL `/home/sika/litecode/eval/` 已有 `run.py`、`core/`、`harbor/`、`proxy/`，**没有 `eval/usability/`**，需在 WSL 内直接基于现有 `eval/run.py` + `eval/core/` 基建构建并统一收敛到 WSL。
> **可用模型凭据**：WSL `~/eval/cline_key` 已实测可用（模型 `cline/cline-pass/deepseek-v4.1-flash-1017`，CLI 隔离 `HOME` 实跑 2.6s 通）；注意本机默认 `~/.local/share/litecode/litecode.db` 里的 `deepseek` key 已 401 且混有外部 `github` MCP，**产品题必须使用隔离 `HOME` + 专用 `eval/usability/profile.toml`**。

1. **对齐现有脚本**：
   * `eval/core/gate.py`、`eval/core/report.py`、`eval/run.py`：移除已删 `sdk/src/api.d.ts` 扫描，切换为 MCP-First 动态工具目录覆盖统计；更新 `SMOKE_TASKS`；确保 `eval/run.py product` 编译三件套（`cargo build --bin litecode --bin coding-mcp --bin mind-mcp`）。
   * `eval/harbor/test_litecode_agent.py`：修复 1 个断言旧 `web = "on"`/`webfetch`/`websearch` 的失败用例，恢复 18/18 PASS。
2. **构建扩题后的 `eval/usability/`（纯 Python stdlib + 轻量 WS 驱动，零额外 pip 依赖）**：
   * `profile.toml`：启用 `mcp_coding`（`all`）+ `mcp_mind` + `subagent.*` + `run_code`；
   * **必须覆盖且能真炸出隐患的扩题清单**（在原有基础场景上，专门加入本次架构改造对应的对抗实测题）：
     1. `t01_read_glob_grep`（smoke）：`coding.read` / `glob` / `grep` 批量编排；
     2. `t02_write_and_apply_edits`（smoke）：多文件多块串行编辑 + 故意含一块失败验证“跳过不炸整批”与 `structuredContent.ok == false`；
     3. `t03_exec_background_stop_and_ws_jobs`（smoke）：WS 模式跑后台命令，验证 `coding://jobs` → 前端 `bash/jobs` 实时推送、`bash/tail` 读日志、`bash/kill` 停任务、自然退出触发空闲唤醒；
     4. `t04_multimodal_read_image`：`coding.read` 读 PNG 返回标准 MCP `image` content block 且模型正确识别图内容；
     5. `t05_third_party_mcp_stdio`：挂载 `tests/fixtures/mock_mcp_server.py`，验证 `tools.mock.echo` 对称命名、`outputSchema` 与并发；
     6. `t06_mind_todo_plan_memory_ws_sync`：WS 模式下调 `mind.todo_write`/`plan_create`/`plan_finish`/`memory_*`，真测前端收到 `TodoProgress`/`PlanChanged`/`MemoryUpdated` 且重连 `session/snapshot` 水合无损；
     7. `t07_mind_knowledge_and_session_search`：`mind.knowledge_*` + `mind.session_search`（跨会话检索且过滤自身回声）；
     8. `t08_lsp_navigation_and_post_write_diag`：`coding.document_symbol`/`go_to_definition`/`find_references`/`hover`/`diagnostics` + 写入语法错误触发写后 Error 诊断；
     9. `t09_elicitation_ask_user_and_safe_exec_ws`：WS 模式真测 `mind.ask_user` 弹窗闭环 + `Safe` 模式下 `coding.exec` 只读命令零弹窗、非只读命令**仅弹一次**（确认无双层审批打架）；
     10. `t10_plan_mode_write_lock`：`plan` Agent 尝试写 `.litecode/plan/<slug>.md`（成功）与写仓库源码文件 `src/...`（被硬拦截），确认目录写锁不可绕过；
     11. `t11_concurrent_mcp_no_kill_race`：**核心压力题**——同一 Daemon 工作区并发开两个会话（分别操作 `mind` + `coding`），同时主会话（`default`/`all`）拉起 `explore` 子 Agent（`safe`）并发执行读与只读命令，验证 **MCP 子进程零互杀、PID 不漂移、两会话的 `mind` 状态与 `elicitation` 弹窗互不串台**；
     12. `t12_subagent_and_bot`：`subagent.launch`/`wait`/`send`/`list`/`stop` + Daemon `bot` 唤醒。
3. **运行与 Tracing 摩擦深挖**：
   * 先跑离线单测 `python3 -m unittest eval/core/test_core.py eval/usability/test_usability.py eval/harbor/test_litecode_agent.py`；
   * 跑 `python3 eval/run.py product --all --repeat 1 --base none`；
   * 用 `eval/run.py trace steps` + `tool-audit.jsonl` + `.litecode/friction/events.jsonl` 逐题深挖：凡有重试、工具名错调、无效参数、重复读、弹窗异常、状态丢失，全部修根因重跑，直到全绿且零真实摩擦，再 `--update-baseline`。

### Step 4：Phase 5 — Harbor 便携三件套打包 + `panel12` 横评 + 契约收口（门禁 #2 后半段）
1. **改造 `eval/harbor/build.sh` 与 `eval/harbor/litecode_agent.py`**：
   * `build.sh`：移除已删 `sdk/generated` staging，改为 stage 整个统一 Workspace（根 `Cargo.toml` + `Cargo.lock` + `src/` + `crates/`），在 Debian 12 容器内一次编译便携 GLIBC-2.35 三件套 `litecode` + `coding-mcp` + `mind-mcp` 到 `eval/harbor/bin/`；
   * `litecode_agent.py:install()`：将 `coding-mcp` 与 `mind-mcp` 一同上传至 `/usr/local/bin/`（与 `litecode` 同目录），移除旧 `EXA_API_KEY` / `--websearch-key-file` 逻辑。
2. **先跑 2 道出血题 smoke，再跑 12 题全板**：
   ```bash
   LITECODE_EVAL_PORTABLE=1 bash eval/harbor/build.sh
   python3 eval/harbor/bench5/start_proxy.py --campaign eval/harbor/bench5/campaigns/panel12-v4.1-flash.yaml
   python3 eval/run.py panel --run \
     --campaign eval/harbor/bench5/campaigns/panel12-v4.1-flash.yaml \
     --harness litecode --task featurebench-metaflow-stub --task swebench-sklearn-25102 \
     --litecode-model cline/cline-pass/deepseek-v4.1-flash-1017 --litecode-key ~/eval/cline_key \
     --jobs-root ~/eval/jobs/panel12-mcp-smoke --tag smoke1 --workers 2 --trials 1 \
     --out-prefix ~/eval/panel12-mcp-smoke-report
   ```
   * 通过后去 `--task` 跑满 12 题并生成 6 维摩擦热力图，对比旧基线（12/12，3.67M tok/题，composite 2.238）；如有单题退化或异常摩擦，用 `eval/run.py trace steps` 查清根因修复重跑。
3. **契约与最终提交**：
   * 同步更新 `knowledge/domains/tools.md`、`knowledge/contracts/tools/*.md`、`knowledge/contracts/workspace/*.md`；
   * 用 `mind-mcp` 的 `knowledge_check` 校验符号锚点零漂移；
   * 全套构建/单测/产品题/`panel12` 全绿后正式收口提交（trailer 附 `Eval:` 证据路径）。
