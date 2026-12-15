```node
node : context-budget
status : enabled
summary : 上下文计量以供应商真实账单为准、仅本地估算新增后缀，按三道门槛平滑触发压缩与拒发。
x : 5094
y : 720
domain : session-context
```

**背景：** 全量靠本地拍脑袋估算会在阈值附近剧烈抖动，既可能过早打断对话，也可能在临近上限时突发超限拒发。

**目标一句话：** 上下文计量以供应商真实用量为前缀基准、仅本地估算新增后缀，并在单点统一判定三道压缩与拒发门槛。

**必须做到：**
- **真账优先、增量估算**：已发送前缀直接沿用上一轮供应商返回的真实账单，只对之后新增后缀做本地估算；仅在无历史账单时对整段估算。
- **如实采用窗口上限**：有效发送上限 `hard_limit` 取模型上下文窗口与输入上限的较小值，如实取自供应商能力声明，不虚报不私改。
- **单点判定三道门槛**：80% 准备线触发后台压缩且不打断当前对话；等待线 `hard_limit - max(2%, 4096)` 暂停发请求直至后台压缩落库；100% 硬拒发线绝不发送请求。
- **历史改短即废基线**：压缩、回退或历史媒体剥离使已计费前缀变短后，立即作废旧账单基线并按新内容重算，防止旧价格给新前缀定价引发抖动。
- **统一媒体发前计量与硬门禁**：图片（28×28 patch / 512px tile）、PDF（按页）、视频（按时长 300 tok/s）、音频（按时长 32 tok/s）在统一归一化时探测元数据并在 `build_view` 发前执行单次请求 Token 与 Base64 字节上限校验，先过门禁再展开 Base64，绝不带爆窗或超限媒体发往上游。

**绝对不做：**
- 忽略已有真实账单对全量历史重复拍脑袋估算，或在历史改短后继续沿用失效旧基线。
- 突破 100% 硬拒发线强行发送模型请求。
- 在业务侧各自维护第二套上下文阈值判定逻辑。

**靠什么：**
- 依据：[ContextMeter.measure](src/context_pipeline/context_meter.rs#ContextMeter.measure)、[ContextMeter.should_compact](src/context_pipeline/context_meter.rs#ContextMeter.should_compact)、[ContextMeter.hard_limit](src/context_pipeline/context_meter.rs#ContextMeter.hard_limit)、[ContextMeter.is_at_wait_line](src/context_pipeline/context_meter.rs#ContextMeter.is_at_wait_line)、[compact_wait_margin](src/context_pipeline/limits.rs#compact_wait_margin)、[ProviderPromptBaseline.invalidate](src/context_pipeline/budget.rs#ProviderPromptBaseline.invalidate)、[check_request_media_budget](src/context_pipeline/media_budget.rs#check_request_media_budget)、[input_content_media_tokens](src/context_pipeline/media/tokens.rs#input_content_media_tokens)、[tests.provider_bill_covers_its_prefix_and_estimates_only_the_suffix](src/context_pipeline/budget.rs#tests.provider_bill_covers_its_prefix_and_estimates_only_the_suffix)
- 上层：[session-context](knowledge/domains/session-context.md)
- 相关：[context-view](knowledge/contracts/session-context/context-view.md)、[context-compact](knowledge/contracts/session-context/context-compact.md)
