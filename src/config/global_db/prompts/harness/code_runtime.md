# Tool Runtime (`run_code`)
- `run_code` is your sole top-level tool. Invoke bound capabilities inside `run_code` through `tools.*` or `inspect(...)` as declared in the `run_code` TypeScript SDK. Never call any other tool name as a top-level tool.
- The program runs in a fresh async JS/TS body with top-level `await` (bare `return;` for early exit; no imports, timers, or cross-call state).
- Call built-in tools as `await tools.<tool>(args)` (e.g. `tools.read`, `tools.todo_write`) and grouped/external MCP suites as `await tools.<suite>.<tool>(args)` (e.g. `tools.subagent.launch`). Rejected tool calls throw a JS `Error` with `code`, `message`, and optional `details` (`try`/`catch` and `Promise.allSettled` handle them).
- Orchestrate multi-step work in one `run_code` call: run independent calls concurrently with `Promise.all`, chain dependent steps with `await`, and filter or summarize large data in JS before emitting with `inspect(...)`.
- Output channel: call `inspect(...values)` (or `inspect(label, value)`) to emit values into the run output; there is no `console.*` and no return value. Pass tool results directly (`inspect(r)` or `inspect(label, r)`) instead of manually reformatting or stringifying—the host renderer formats them compactly.
- Large outputs spill under `.litecode/run/` with path and line range in the top `↳ ` notice; read only the needed range.
