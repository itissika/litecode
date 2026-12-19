```node
node : release
status : enabled
summary : 桌面宿主与交付分发设计要求：桌面壳只做轻量宿主不持产品真源；默认瘦安装包，大体积组件只从唯一官方源按需获取并统一落盘。
x : 1930
y : 188
w : 440
h : 440
domain : release
```

**背景：** 如果桌面壳里私存业务状态、窗口生命周期失控，或者把大模型与跨平台运行包全塞进默认安装包，既会导致多端状态分裂，也会让安装包体积和分发链路失控。

**目标一句话：** 桌面壳只做进程托管与系统集成、绝不持有产品真源；交付坚持默认瘦安装包，大体积组件统一从官方唯一可信源按需拉取与落盘。

**必须做到：**
- **桌面壳无状态化与窗口秩序**：桌面端只承担本地进程托管、系统托盘、窗口宿主与远程接入，不私存任何业务真源；本地多工作区收口在主窗口内，远程工作区与跨区独立子窗互不干扰；仅在托盘真正就绪且用户允许时才在关窗时退入托盘保护后台会话，否则正常退出。
- **默认瘦包、大组件按需获取**：默认安装包只包含桌面壳与核心运行程序，体积保持克制；推理模型与跨平台远程运行包一律外置，使用时按需拉取。
- **唯一可信分发源与跨平台统一落盘**：所有按需组件只从项目官方唯一发布源下载，并按各操作系统标准用户数据目录规则统一解析落盘路径，确保可预期、可清理。

**绝对不做：**
- 在桌面壳进程里另存第二份会话、模型或工作区真源状态。
- 在系统托盘不可用时吞掉关闭事件导致进程无法退出，或为本地工作区无序派生重复主窗口。
- 把大模型或跨平台运行包塞进默认安装包，或引入不可信的第三方分发源。

**靠什么：**
- 依据：[sidecar.ts](desktop/src/sidecar.ts)、[main.ts](desktop/src/main.ts)、[litecodeBundlesDir](desktop/src/bundle-paths.ts#litecodeBundlesDir)、[package_win.ps1](scripts/package_win.ps1)、[package.json](desktop/package.json)
- 上层：[product-brief](knowledge/product-brief.md)
- 下层：[slim-packaging](knowledge/contracts/release/slim-packaging.md)、[component-distribution](knowledge/contracts/release/component-distribution.md)、[bundle-resolve](knowledge/contracts/release/bundle-resolve.md)
- 相关：[workspace](knowledge/domains/workspace.md)、[client-ux](knowledge/domains/client-ux.md)
