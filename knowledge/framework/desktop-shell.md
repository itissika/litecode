```node
node : desktop-shell
status : enabled
summary : 桌面端只有一个聚合多工作区的 Electron 主窗口加系统托盘，托管本地单 Daemon 与远程接入，本身不持任何产品真源。
x : 1728
y : 360
w : 480
h : 383
domain : release-desktop
```

**一句话**：Electron 桌面壳只做进程托管、系统托盘、IPC、远程接入与组件落盘；产品真源全在本地单 Daemon（单管多工作区）、远程 serve 与各工作区目录里。

**必须做到**：
- **唯一主窗口 + 独立 Popout**：前端有且仅有一个聚合多工作区的主窗口；跨工作区 Popout 子窗独立存活，切换主窗口工作区时不强制关闭子窗。
- **有条件的关闭缩入托盘**：关闭主窗口时，仅在 `trayReady && closeToTray` 同时满足时隐藏到系统托盘，避免打断后台活跃会话；否则正常退出。
- **跨平台组件落盘路径**：组件包路径由 `litecodeBundlesDir` 统一解析——Windows 落盘到 `%LOCALAPPDATA%/litecode/bundles`，非 Windows 落盘到 `$XDG_DATA_HOME/litecode/bundles`（未设则回退到 `~/.local/share/litecode/bundles`）。

**绝对不允许**：
- 在桌面壳进程里另存第二份会话、模型或工作区真源状态。
- 为每个工作区另开一套独立主窗口，或在托盘不可用时吞掉关闭事件导致进程无法退出。

依据：[sidecar.ts](desktop/src/sidecar.ts)、[main.ts](desktop/src/main.ts)、[litecodeBundlesDir](desktop/src/bundle-paths.ts#litecodeBundlesDir)。
上层：[release-design](knowledge/design/release-design.md)。
契约展开：[slim-packaging](knowledge/contracts/release/slim-packaging.md)、[component-distribution](knowledge/contracts/release/component-distribution.md)、[bundle-resolve](knowledge/contracts/release/bundle-resolve.md)。
