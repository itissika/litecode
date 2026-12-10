# LiteCode MCP-First 架构重构交接文档（WIP / 未完成）

> **当前分支**：`Cloud_Gemini`
> **状态**：Phase 1（4 个独立 crate）✅ 完成并黑盒验证｜Gate 1（vs Serena v2.1.1 REPL）✅ 首轮 2 题双胜｜Phase 2（LiteCode 内核劈改 + Web/Desktop）✅ 编译与单测全绿｜**Phase 3（产品可用性套件）与 Phase 4（Panel12 Eval + 知识契约收口）待完成**。

---

## 1. 背景与核心判断

* **评测实证（`eval/panel12-v4.1-flash-report.md`、`eval/panel12-friction-heatmap.md`）**：
  * 旧版 LiteCode 在 `panel12` 上已 12/12 全过且总 token 胜 `codex`（`0.87×`），但大盘失血集中在两道退化成单发 `exec_command` 的大仓题：`featurebench-metaflow-stub`（8.10M / 18.1× LAG）与 `swebench-sklearn-25102`（6.88M / 1.78× LAG），`exec_degradation` 与成本倍数相关性 `r = 0.603`（log `r = 0.545`）。
  * `src/ptc/`（`run_code` QuickJS 编排容器）本身极其干净、零工具业务耦合；沉重且僵化的是外围 30+ 耦合宿主的内置 `src/tools/*`、3,859 行逐工具特判 `render.rs`、25KB 静态 `sdk/src/api.d.ts` + Node 代码生成链，以及停留在 2024-11-05 单向子集的二等公民 `src/mcp/`。
* **战略结论（零妥协）**：
  * 保留 `run_code` 作为纯粹、极薄的内核编排容器，Loop 原语（`subagent.*`、`bot.*`）留在内核；
  * 把内核工具基座彻底扶正为 **标准双向 MCP 协议（2025-06-18+）一等公民**；
  * 其余能力能砍则砍、能外置则全部按标准 MCP 迁出为独立二进制/共享引擎 crate，彻底消除反向依赖。

---

## 2. 北极星目标与不可破坏的边界不变量

### 目标骨架
* **LiteCode 内核仅保留**：`LLM Loop + Context/Session`、`src/ptc/`（`run_code`）、**一等双向 MCP Client**（全双工 `id` 多路复用、`notifications/cancelled`、`outputSchema` → 自动生成 TS 类型、`annotations` 并发/通用门闸、`elicitation/create` → `AskRegistry`、`roots/list`、`resources/subscribe` + `notifications/resources/updated`）、极薄通用形状渲染 + 20KB 视图预算/50-50 落盘、以及 Loop 原语（`subagent.*`、`bot.*`）。
* **4 个零反向依赖独立 crate（`crates/`）**：
  1. `crates/coding-mcp`：独立二进制，任何标准 MCP Harness 开箱爽用（`read`/`write`/`apply_edits`/`glob`/`grep`/`exec`/`stop` + 7 个 LSP 工具 + 写后自动 Error 诊断 + 可选 `code_search`）。
  2. `crates/litecode-lsp`：独立共享 LSP 引擎（Attach-or-Embed 本地 loopback NDJSON-RPC 2.0，桌面端与前端编辑器共享同区单实例，独立运行时进程内按需懒启）。
  3. `crates/litecode-retrieval`：独立共享检索引擎（彻底切断与 `session_search` 反向耦合；4 档 Cargo feature：`ipc-client` 默认零重依赖、`lexical`、`semantic`、`ort-cuda`）。
  4. `crates/mind-mcp`：独立二进制，外置 `knowledge_*`/`plan_*`/`todo_write`/`memory_*`/`ask_user`/`session_search`（12 个工具），通过标准 MCP `elicitation/create` 与 `resources/subscribe` + `notifications/resources/updated` 自主向 Loop/UI 反推状态，严禁倒挂进内核。
* **已彻底砍掉**：`custom.rs`（自造 stdin/stdout 协议）、`webfetch`/`websearch`/`browser_*`（交由社区 MCP）、`workspace.help/refresh/status`、整个 `sdk/` 目录与 Node 生成链、`bash_safety.rs`、逐工具 `render.rs` 特判、重复的 `src/lsp/**` 与 `src/engines/code_search*`。

### 硬不变量（后续接手必须守死）
1. **零反向依赖**：`crates/{coding-mcp,mind-mcp,litecode-lsp,litecode-retrieval}` 严禁依赖根 `litecode` crate。
2. **绝不退化 `apply_edits`**：保持多文件、多块、串行执行、单块失败跳过不炸整批、`results.len() == edits.len()`、部分失败返回 `isError: false` + `structuredContent.ok == false` + 清晰失败诊断、批后每修改文件触发一次 LSP Error 诊断。
3. **工具极简正交**：不另造 `outline`/`read_symbol`（符号大纲归 LSP `document_symbol`）；`exec` 保持无状态非交互管道（支持 `workdir`/`timeout_ms`/`background` + `stop`，不引入持久 PTY 状态机）；`write`/`apply_edits` 仅在 LSP `Warm + Error` 时附带 `diagnostics`，其余静默。
4. **统一对称命名空间**：所有 MCP server 在 `run_code` 中统一绑定为 `tools.<server_id>.<tool_name>()`（去掉 `mcp_` JS 前缀，如 `tools.coding.read`、`tools.coding.apply_edits`、`tools.mind.memory_upsert`）。
5. **人机同区共享单实例引擎**：Daemon 前端编辑器（`/ws` `lsp/*`、`/api/workspace/retrieval/*`）与 `coding-mcp` 经本地 IPC 共享同一 `LspHub` 与 `CodeSearchEngine`，前端体验零退化。
6. **两大真实 Eval + Tracing 硬验收门禁**：
   * **门禁 #1**：第三方 Harness（如 `pi 1.5.2 --no-builtin-tools` / `codex`）无缝快接 `coding-mcp`，并与 **Serena v2 REPL** 正面对决，看真实过题 + proxy 成本 + trace/friction 信号。
   * **门禁 #2**：劈完内核并接回 `coding-mcp` + `mind-mcp` 的 LiteCode 通过**产品可用性套件（`eval/usability/`）**与 **`panel12` Eval**，确认可用性与零退化。

---

## 3. 已完成进度与实测证据

### Phase 1：四个独立 crate（全部完成 & 黑盒验收通过）
* **`crates/litecode-lsp`**：独立抽离完成，**55/55 测试通过、0 警告**（含 loopback NDJSON-RPC 2.0 Attach-or-Embed IPC + 实测修复 Pyright 1.1.403 未发 `workspace/didChangeConfiguration` 导致挂死的 bug，修复后 `documentSymbol` 0.50s–0.69s 返回）。
* **`crates/litecode-retrieval`**：彻底解耦 `session_search`，**4 档 Cargo feature 全绿、0 警告**（`ipc-client` 7/7 零 ORT/Tantivy、`ipc-client,lexical` 26/26、`lexical` check clean、`semantic` 38/38）。
* **`crates/mind-mcp`**：12 个 `snake_case` 工具 + 4 个 `mind://` 订阅资源 + `elicitation/create` + 只读 SQLite `session_search`，**9/9 Rust 测试** + 外部 Python 黑盒 MCP 2025-06-18 测试 **5/5 全过**。
* **`crates/coding-mcp`（Phase 1A + 1B 全完成）**：已接入 `litecode-lsp` 与轻量 `litecode-retrieval`（`ipc-client`），**14/14 Rust 测试** + 外部 Python 黑盒 MCP 2025-06-18 与 Attach IPC 测试 **11/11 全过**；Windows **Pi 1.6.1** `codemode`/`direct` 双模首次直连通过；Linux GLIBC-2.35 交叉编译 0 警告。

### Gate 1（阶段性实测）：`pi 1.5.2 --no-builtin-tools` 上 `coding-mcp` vs `Serena v2.1.1 REPL`
在 WSL 离线 Docker 容器内（模型 `openai/deepseek/deepseek-v4.1-flash`，100% egress proxy 计费，报告位于 WSL `/home/sika/eval/jobs/gate1-g1py/report/gate1-report.md`）已跑完两道最痛历史失血题（本轮 `coding-codemode` 用 `--lsp off` 7 核心工具，对抗 Serena v2.1.1 REPL + Pyright LSP）：

| 题目 | Arm | 结果 | 请求数 | Total Tokens | Proxy 成本 | 耗时(s) | `exec_deg` | 对比旧 LiteCode |
|---|---|:---:|---:|---:|---:|---:|---:|---|
| `featurebench-metaflow-stub` | **`coding-codemode`** | **PASS** | **19** | **386,604** | \$0.0082 | **89.9** | **0.0** | **比旧版 8.10M 省 95.2%（21.0×）**，胜 Codex (448K) / Pi (657K)，比 Serena 少 17% 请求、快 26% |
| `featurebench-metaflow-stub` | `serena-repl` | PASS | 23 | 385,685 | \$0.0074 | 120.8 | 0.0 | — |
| `swebench-sklearn-25102` | **`coding-codemode`** | **PASS** | **145** | **9,192,838** | \$0.1785 | **1335.5** | **0.0** | **比 Serena 少 18% 请求、少 12.5% tokens、快 23%** |
| `swebench-sklearn-25102` | `serena-repl` | PASS | 177 | 10,511,169 | \$0.1516 | 1737.2 | 0.0 | — |

> 注：本轮 `coding-codemode` 的 `swebench-sklearn-25102` 是在 Pyright 修复合并前以 `--lsp off` 跑的；Pyright 修复（`crates/litecode-lsp` 0.5s 响应）已落地，后续可按需补测 `--lsp auto` 及剩余 2 题（`swebenchpro-flipt-15b76`、`cancel-async-tasks`）。

### Phase 2：LiteCode 内核先红再绿劈改 + Web/Desktop 对齐（全部编译与单测全绿）
* **内核 MCP 2025-06-18+ 一等化**：`src/mcp/{mod,client,http,pool,host_bridge,builtin_servers}.rs` 升级为全双工 `id` 多路复用、`CancelOnDrop` + `notifications/cancelled`、`outputSchema` + `annotations`、`roots/list` + `elicitation/create` 接 `PermissionSink`/`AskRegistry`、`resources/subscribe` 接 `McpResourceStateProvider`。
* **内核清理与共享引擎接线**：删除 24 个旧内置工具文件/目录、整个 `sdk/`、`src/lsp/**`、`src/engines/code_search*`、`src/workspace/filter/**`、`src/optional/exa_mcp.rs`、`/websearch` 与 `/custom-tools` 路由；根 `Cargo.toml` 改为 path 依赖 `crates/litecode-lsp` 与 `crates/litecode-retrieval`；`src/serve/engine_ipc.rs` 在 Daemon 启动共享 `LspIpcServer` + `RetrievalIpcServer` 并自动挂载 `coding-mcp` 与 `mind-mcp`；`src/tools/code/render.rs` 去工具特判化；`eval/profile.toml` 已更新为 `mcp_coding`/`mcp_mind`。
* **前端与桌面端**：`web/` 移除 `custom_tools`/`websearch` 设置页与 API、对齐 `BotDialog`/`ToolIcon`/`toolGroups`；`desktop/` 增加 `coding-mcp`/`mind-mcp` 兄弟二进制定位与打包脚本（`desktop/scripts/stage-mcp-sidecars.mjs`）。
* **已通过的构建/单测门禁**：
  * `cargo check --all-targets`：**PASS（0 errors）**
  * `cargo test --lib`：**912 passed, 0 failed**
  * `cargo test --test architecture_layers`：**10/10 passed**
  * `cargo test --test mcp_integration`：**6/6 passed**（真跑 `coding-mcp` 14 工具 + `mind-mcp` 12 工具 + 第三方 `mock.echo` 共存）
  * `web/`：`npx tsc -b` **PASS**、`npm test` **234 files / 1,832 tests passed**
  * `desktop/`：`npm run build` **PASS**、`npm test` **198/198 passed**

---

## 4. 尚未完成 & 接下来按顺序做什么

### 下一步 1：对齐 `eval/` 评测与产品题脚手架（Step 3 前置，约 0.5 天）
`eval/profile.toml` 已更新，但以下评测脚本仍引用旧内置工具名或已删 `sdk/src/api.d.ts`（需按清单更新）：
1. **`eval/usability/profile.toml`**：对齐为 `mcp_coding` / `mcp_mind` / `subagent.*`（去掉已删 `browser_*`、`webfetch`、`websearch`、`workspace.*`、`exec_command`/`stop_command` 旧名）。
2. **`eval/usability/tasks.py`**：
   * 退役 4 道已删特性用例：`t04_workspace_governance`、`t05a_custom_tools_contract`、`t09a_browser_and_webfetch`、`t09b_websearch`。
   * 重写 `t05b_multimodal_return`：改为验证 `coding.read` 读 PNG 返回标准 MCP `image` content block。
   * 对齐工具名断言与状态校验：`t01`/`t12`/`t02`/`t03`/`t10`/`t11a`/`t11b`/`t13`/`t14` 接受 `coding.*`/`mind.*` MCP 命名；`t07_todo_plan_memory` 改为校验 `mind-mcp` 外置状态/资源（不再直查内核 SQLite `sessions.todos_json`/`memory_json`）；`t06_mcp_stdio` 扩充验证 `outputSchema` 与并发。
3. **`eval/usability/{run_suite.py,ws_driver.py,test_usability.py}`、`eval/core/gate.py`、`eval/run.py`**：
   * 移除已删 `sdk/src/api.d.ts` 扫描（`load_sdk_tool_catalog`、`_SDK_API_PATH`）与 `MockBrowserBridge`；
   * `ws_driver.py` 的 `default_bot_tools`、`run_suite.py` 的 `forbid_shell_bypass`（`exec_command` → `coding.exec`/`exec`）与 `eval/run.py` 的 `SMOKE_TASKS` 对齐新面；
   * 跑绿 `pytest eval/usability/test_usability.py eval/harbor/test_litecode_agent.py eval/core/test_core.py`。
4. **`eval/harbor/build.sh` & `eval/harbor/litecode_agent.py`**：
   * 去掉 `sdk/generated` staging，改为 stage `crates/` 并一同编译便携 GLIBC-2.35 的 `litecode` + `coding-mcp` + `mind-mcp` 到 `eval/harbor/bin/`；
   * `litecode_agent.py:install()` 上传兄弟 MCP 二进制到容器同目录，使 `RuntimeHandle::builtin_mcp_servers` 自动发现。
5. **Cargo Workspace 收口（可选但推荐）**：确认 `eval/harbor/build.sh` 与 WSL 交叉构建路径后，决定是否把 4 个 `crates/*` 的临时空 `[workspace]` 合并回根 `Cargo.toml` 的 `members`。

### 下一步 2：跑通 Step 3 产品可用性套件（门禁 #2 前半段）
```powershell
# 先构建 litecode + 兄弟 MCP 二进制
cargo build --manifest-path crates/coding-mcp/Cargo.toml
cargo build --manifest-path crates/mind-mcp/Cargo.toml
cargo build

# 跑产品题全集
python eval/run.py product --all --repeat 1 --base none
```
* 重点排查任何真实端到端可用性问题：`coding-mcp` 写后 LSP 诊断、Attach IPC 共享检索、`mind-mcp` `elicitation/create` 弹窗与 `resources/updated` 注入上下文、`subagent`/`bot` 唤醒。全绿后按需 `--update-baseline`。

### 下一步 3：跑通 Step 4 `panel12` Eval + Friction Heatmap（门禁 #2 后半段）
```bash
# WSL 内：编译便携二进制 -> preflight -> 先跑 2 道出血题快验 -> 再跑 12 题全板
LITECODE_EVAL_PORTABLE=1 bash eval/harbor/build.sh
python3 eval/harbor/bench5/start_proxy.py --campaign eval/harbor/bench5/campaigns/panel12-v4.1-flash.yaml
python3 eval/run.py panel --run \
  --campaign eval/harbor/bench5/campaigns/panel12-v4.1-flash.yaml \
  --harness litecode --task featurebench-metaflow-stub --task swebench-sklearn-25102 \
  --litecode-model cline/cline-pass/deepseek-v4.1-flash-1017 --litecode-key ~/eval/cline_key \
  --jobs-root ~/eval/jobs/panel12-mcp-smoke --tag smoke1 --workers 2 --trials 1 \
  --out-prefix ~/eval/panel12-mcp-smoke-report
# 通过后去掉 --task 过滤跑全 12 题，并生成 6 维摩擦热力图对比旧基线 (12/12, 3.67M tok/题, composite 2.238)
```
* 如发现 `panel12` 单题退化或成本异常，先钻 `eval/run.py trace steps` 定位真实根因（例如 `coding-mcp` 工具返回结构、`run_code` 视图预算或 prompt 引导），修完重跑直到有硬证据确认不退化。
* 可选：同步在 `.tmp/gate1-bench/` 用修复 Pyright 后的 `coding-mcp` 补跑 Gate 1 剩余 2 题（`swebenchpro-flipt-15b76`、`cancel-async-tasks`）及 `--lsp auto` 对照。

### 下一步 4：更新 `knowledge/` 契约并收口提交
* 同步更新 `knowledge/domains/tools.md`、`knowledge/contracts/tools/*.md`、`knowledge/contracts/workspace/{lsp-hub-lifecycle,retrieval-contract}.md` 以匹配新的 MCP-First 架构；
* 用 `mind-mcp` 的 `knowledge_check` 校验所有符号锚点零漂移；
* 复查全套门禁（`cargo test`、`npx tsc -b`、`npm run build`、产品题、`panel12` 带 `Eval: <run 目录>`）后正式收口提交。

---

## 5. 本地未入库测试/靶场资产索引（保留在本机 `.tmp/`，未随 git 提交）

* **黑盒 MCP 2025-06-18 一致性套件**：`.tmp/mcp-conformance/run_conformance.py`
  * `python .tmp/mcp-conformance/run_conformance.py --suite coding --bin crates/coding-mcp/target/debug/coding-mcp.exe`
  * `python .tmp/mcp-conformance/run_conformance.py --suite coding1b --bin crates/coding-mcp/target/debug/coding-mcp.exe`
  * `python .tmp/mcp-conformance/run_conformance.py --suite mind --bin crates/mind-mcp/target/debug/mind-mcp.exe`
* **Gate 1 对决靶场（Windows + WSL `~/litecode/.tmp/gate1-bench/`）**：`.tmp/gate1-bench/{adapters.py,run_gate1.py,build_coding_mcp_linux.sh,sync_to_wsl.ps1,smoke_windows_pi.ps1}`；首轮报告在 WSL `/home/sika/eval/jobs/gate1-g1py/report/gate1-report.md`。
