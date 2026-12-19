```node
node : serve
status : enabled
summary : 唯一对外服务门设计要求：多端共用统一入口与强制安全边界，服务端单一真源派生强类型契约，实时同步幂等可恢复且断连不中断后台执行。
domain : serve
```

**背景：** 如果不同客户端各自连私口、绕过鉴权、手写平行接口定义或在端侧维护第二套状态，不仅会导致协议漂移和断连丢数据，还会让非本地部署失去安全底线。

**目标一句话：** 所有客户端共用唯一对外服务门——入口与安全边界清晰，跨端契约强类型单一真源，实时同步幂等可恢复且服务端永远是唯一事实源。

**必须做到：**
- **唯一服务门与强制鉴权底线**：所有客户端（桌面、浏览器、远程与未来移动端）经同一服务门接入；只要监听范围超出本机回环，必须强制启用鉴权，常规接口绝不通过明文查询参数传递凭据。
- **单一真源强类型契约**：跨端接口数据结构由服务端单一真源单向生成，并经自动化门禁锁死路由可达性与编解码一致性，杜绝前后端手写漂移。
- **服务端唯一真源与幂等实时投影**：实时通道按有序事实流推送，支持断线重连后幂等追平与历史回退；客户端断连或关闭窗口绝不取消正在进行的后台回合。
- **非阻塞交互询问转发**：需要人类确认的授权与提问由任务侧等待、连接层只做异步路由转发，不阻塞实时通道；无人应答与显式拒绝语义严格区分。

**绝对不做：**
- 允许非本机暴露的服务在无鉴权状态下裸奔，或为不同客户端维护多套私有并行接口。
- 绕过强类型契约拼装无约束响应，或让客户端反向成为状态真源。
- 在连接主循环里同步阻塞等待人类审批，或把断连、取消误记为用户拒绝。

**靠什么：**
- 依据：[run.rs](src/serve/run.rs)、[auth.rs](src/serve/auth.rs)、[router.rs](src/serve/router.rs)、[protocol.rs](src/client_protocol/protocol.rs)、[connection.rs](src/client_protocol/connection.rs)
- 上层：[product-brief](knowledge/product-brief.md)
- 下层：[serve-bind-auth](knowledge/contracts/serve/serve-bind-auth.md)、[api-contract-boundary](knowledge/contracts/serve/api-contract-boundary.md)、[client-projection](knowledge/contracts/serve/client-projection.md)、[connection-ask-registry](knowledge/contracts/serve/connection-ask-registry.md)
- 相关：[client-ux](knowledge/domains/client-ux.md)、[workspace](knowledge/domains/workspace.md)、[session-context](knowledge/domains/session-context.md)
