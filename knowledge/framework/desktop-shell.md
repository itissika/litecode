```node
node : desktop-shell
status : enabled
summary : Electron 唯一聚合主窗口 + 系统托盘常驻，托管本地单 Daemon 与远程接入；壳不发明产品真源。
x : 1728
y : 360
w : 480
h : 383
domain : release-desktop
```

**准入：** A3。真源在本地单 Daemon（`litecode.exe`，单管多工作区）、远程 serve 与各工作区目录；前端有且仅有一个聚合多工作区的主窗口（唯一目标），关闭主窗口隐藏至系统托盘以防打断后台活跃 Session；跨工作区 Popout 子窗独立存活、切区不强制关闭。桌面壳只负责进程寿命、系统托盘、IPC、Open Remote、组件落盘到 `%LOCALAPPDATA%/litecode/bundles`，不持第二份会话/模型权威。

依据：[sidecar.ts](desktop/src/sidecar.ts)、[main.ts](desktop/src/main.ts)、[litecodeBundlesDir](desktop/src/bundle-paths.ts#litecodeBundlesDir)。
上层：[release-design](knowledge/design/release-design.md)。
契约展开：[slim-packaging](knowledge/contracts/release/slim-packaging.md)、[component-distribution](knowledge/contracts/release/component-distribution.md)、[bundle-resolve](knowledge/contracts/release/bundle-resolve.md)。
