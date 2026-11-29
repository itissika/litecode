```node
node : tool-input-validation
status : enabled
summary : 参数先按三路 schema 验形状再交工具验语义；多传参数只有被拒或忽略，没有中间态。
x : 2124
y : 810
w : 434
h : 554
domain : tools-permission
```

**一句话：** 模型传入的参数先过 schema 形状校验，再过工具语义校验；任一关不过，调用进不到工具实现。

**校验管线：**

- 进入校验前可经 [prepare_input](src/tool/trait_.rs#Tool.prepare_input) 预处理，再通过 [schema_arguments](src/tool/trait_.rs#Tool.schema_arguments) 取出待校验视图。
- [check_tool_input](src/tool/schema_validate.rs#check_tool_input) 按三条分支取 schema：
  1. `run_code` 等 code 传输入口走 [transport_spec](src/tool/trait_.rs#Tool.transport_spec)；
  2. Custom / MCP 工具走 [dynamic_code_spec](src/tool/trait_.rs#Tool.dynamic_code_spec)；
  3. 内置工具走 [builtin_input_schema](src/tool/code_contract.rs#builtin_input_schema)（源自 [sdk/src/api.d.ts](sdk/src/api.d.ts)）。
- 形状通过后才调用工具自身的 `validate_input` 做业务语义检查。

**多传参数规则：**

- schema 关死（`additionalProperties: false`）直接拒绝，报 `unknown parameter 'x'`；未关死则静默忽略多余键。不存在「带 Warning 继续执行」的中间态。[validate_object](src/tool/schema_validate.rs#validate_object)

**不变量：** 工具实现收到的参数必已通过形状与语义两关。

上游：[tool-call-contract](knowledge/contracts/tools/tool-call-contract.md)。
下游：[tool-authorization](knowledge/contracts/tools/tool-authorization.md)、[tool-call-lifecycle](knowledge/contracts/tools/tool-call-lifecycle.md)。
