```node
node : slim-packaging
status : enabled
summary : Windows 发布唯一瘦 NSIS 安装包，不内嵌模型与 Linux 运行包，不产出 portable 形态。
domain : release
x : 5598
y : 1278
```

**背景：** 把大模型权重与 Linux 远程运行包直接打进桌面端默认安装包，会导致安装包体积失控、发布缓慢，也让每次小版本升级都重复分发重型静态资产。

**目标一句话：** Windows 正式发布默认且仅产出瘦 NSIS 安装包，只携带桌面壳、sidecar 核心二进制与前端产物，重型组件一律外置按需拉取。

**必须做到：**
- **默认瘦包组装**：`assemble_product.ps1`、`package_win.ps1` 与 `desktop/package.json` 默认走瘦包路径，只包含 Electron 壳、sidecar（含启动硬依赖 `DirectML.dll`）与前端静态资源。
- **重型组件外置**：Embedding 模型与 Linux 远程运行包不进默认安装包，由客户端在首次使用时按需下载。
- **离线全量构建受限**：`-Full` / `-WithModel` 仅允许用于本地离线构建验证，不作为正式 CI 发布形态。

**绝对不做：**
- 在正式发布 CI 中产出内嵌模型或 Linux tar 的胖安装包。
- 引入 portable 绿色版作为 Windows 正式发布形态。

**靠什么：**
- 依据：[package_win.ps1](scripts/package_win.ps1)、[assemble_product.ps1](scripts/assemble_product.ps1)、[package.json](desktop/package.json)
- 上层：[release](knowledge/domains/release.md)
- 相关：[component-distribution](knowledge/contracts/release/component-distribution.md)、[bundle-resolve](knowledge/contracts/release/bundle-resolve.md)
