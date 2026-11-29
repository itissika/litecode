```node
node : tool-implementation-contract
status : enabled
summary : 单工具实现契约：按规范声明身份、schema 与资源，专注业务实现并按共同结果契约返回。
x : 1224
y : 810
w : 344
h : 382
domain : tools-permission
```

**主张：** 工具内部实现可以各异，但接入公共管线时必须遵守同一套契约。

- **身份与 schema：** `name` 唯一标识工具；内置工具输入 schema 源自 [sdk/src/api.d.ts](sdk/src/api.d.ts) 生成的 [code_contract](src/tool/code_contract.rs#builtin_input_schema)，Custom / MCP 通过 [dynamic_code_spec](src/tool/trait_.rs#Tool.dynamic_code_spec) 声明，统一决定校验与 SDK 呈现。
- **专注业务：** 只负责操作本身与语义校验，不独自裁决授权，也不绕过公共管线。
- **资源声明：** 通过 [Tool.effects](src/tool/trait_.rs#Tool.effects) 声明读/写资源键，供调度器判断是否可并行及加锁。
- **结果契约：** 返回结构化 `ToolCallResult`，不在正文手写信号前缀，不私造超限落盘。
- **统一接入：** 内置、Custom、MCP 只是适配方式不同，不构成绕过契约的理由，详见 [tool-adapters](knowledge/contracts/tools/tool-adapters.md)。

上层：[tools](knowledge/framework/tools.md)。相关：[tool-call-contract](knowledge/contracts/tools/tool-call-contract.md)、[tool-identity](knowledge/contracts/tools/tool-identity.md)。
契约展开：[webfetch-ssrf](knowledge/contracts/tools/webfetch-ssrf.md)、[websearch](knowledge/contracts/tools/websearch.md)。
