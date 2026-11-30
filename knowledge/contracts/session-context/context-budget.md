```node
node : context-budget
status : enabled
summary : 上下文计量以供应商真实账单为准、仅本地估算新增后缀，按 80% 准备线、等待线和 100% 硬拒发线三道门槛平滑触发压缩。
x : 5094
y : 720
domain : session-context
```

**一句话：** 上下文预算既不能快满时突然发不出去，也不能还很空时反复打断对话——计量以供应商真实用量为准，按三道清晰的门槛控制压缩与发送。

**必须做到：**

- 计量优先用真账：已发送的前缀直接采用上一轮供应商返回的真实用量，只对之后新增的内容做本地估算；没有历史账单时才对整段估算。
- 窗口上限如实取自供应商给出的上下文容量，LiteCode 不虚报、不私自改数。
- 三道门槛统一在一处判定：
  - **80% 准备线**：达到有效窗口的 80% 时触发后台压缩，不影响当前对话继续。
  - **等待线**：达到 `hard_limit - max(2%, 4096)` 时暂停发请求，等后台压缩落库完成后再继续。
  - **100% 硬拒发线**：达到 `hard_limit` 时绝不发送请求。
- 历史被就地改短（如压缩或回退）后立即作废旧账单基线，按新内容重新计量，防止拿旧价格给新前缀定价导致在阈值附近抖动。

**绝对不允许：**

- 跳过真实账单对全量历史重复拍脑袋估算，或在历史改短后继续沿用失效的旧账单。
- 突破 100% 硬拒发线强行发送请求。
- 在业务侧各自维护第二套阈值判断逻辑。

依据：[ContextMeter.measure](src/context_pipeline/context_meter.rs#ContextMeter.measure)、[ContextMeter.should_compact](src/context_pipeline/context_meter.rs#ContextMeter.should_compact)、[ContextMeter.hard_limit](src/context_pipeline/context_meter.rs#ContextMeter.hard_limit)、[ContextMeter.is_at_wait_line](src/context_pipeline/context_meter.rs#ContextMeter.is_at_wait_line)、[compact_wait_margin](src/context_pipeline/limits.rs#compact_wait_margin)、[ProviderPromptBaseline.invalidate](src/context_pipeline/budget.rs#ProviderPromptBaseline.invalidate)、[tests.provider_bill_covers_its_prefix_and_estimates_only_the_suffix](src/context_pipeline/budget.rs#tests.provider_bill_covers_its_prefix_and_estimates_only_the_suffix)。
父节点：[context-view](knowledge/contracts/session-context/context-view.md)。
