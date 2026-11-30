```node
node : release
status : enabled
summary : 桌面端为唯一聚合主窗 Electron 壳 + 系统托盘、不持产品真源；发布为 Windows 瘦 NSIS，大体积组件只从本仓 GitHub Releases 按需拉取。
domain : release
x : 1930
y : 188
w : 440
h : 440
```

**背景：** 如果桌面壳里私存业务状态、每个工作区开一套独立主窗口，或把大模型与跨平台运行包全塞进默认安装包，既会导致状态分裂又会让安装包体积失控。

**目标一句话：** Electron 桌面壳只做进程托管与系统集成、不持任何产品真源；发版坚持 Windows 瘦 NSIS，大体积组件统一从本仓 GitHub Releases 按需拉取。

**必须做到：**
- **唯一聚合主窗 + 独立 Popout**：桌面端有且仅有一个聚合多工作区的主窗口；跨工作区 Popout 子窗独立存活，主窗切区不强制关闭子窗；桌面壳只管进程托管、系统托盘、IPC、远程接入与组件落盘。
- **有条件的关闭缩入托盘**：关闭主窗口仅在 `trayReady && closeToTray` 同时满足时隐藏到托盘以保护后台活跃会话，否则正常退出。
- **默认瘦包 + 唯一分发源**：Windows 唯一瘦 NSIS 安装包只含桌面壳与核心二进制，模型文件与 Linux 远程运行包外置并只从本仓 GitHub Releases 按需下载。
- **跨平台统一落盘路径**：组件包路径由 `litecodeBundlesDir` 统一解析（Windows 落 `%LOCALAPPDATA%/litecode/bundles`，非 Windows 落 `$XDG_DATA_HOME/litecode/bundles` 或 `~/.local/share/litecode/bundles`）。

**绝对不做：**
- 在桌面壳进程里另存第二份会话、模型或工作区真源状态。
- 为每个工作区另开独立主窗口，或在托盘不可用时吞掉关闭事件导致进程无法退出。
- 把大模型或跨平台运行包塞进默认安装包，或引入第二套 CDN / 第三方不可信更新源。

**靠什么：**
- 依据：[sidecar.ts](desktop/src/sidecar.ts)、[main.ts](desktop/src/main.ts)、[litecodeBundlesDir](desktop/src/bundle-paths.ts#litecodeBundlesDir)、[package_win.ps1](scripts/package_win.ps1)、[package.json](desktop/package.json)
- 上层：[product-brief](knowledge/product-brief.md)
- 下层：[slim-packaging](knowledge/contracts/release/slim-packaging.md)、[component-distribution](knowledge/contracts/release/component-distribution.md)、[bundle-resolve](knowledge/contracts/release/bundle-resolve.md)
- 相关：[workspace](knowledge/domains/workspace.md)、[client-ux](knowledge/domains/client-ux.md)
