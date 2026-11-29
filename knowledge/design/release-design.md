```node
node : release-design
status : enabled
summary : 桌面端发布形态：Windows 唯一瘦 NSIS；大体积组件按需从本仓 GitHub Releases 拉取，不引入第二套分发源。
x : 846
y : 180
w : 480
h : 354
domain : release-desktop
```

**一句话：** 桌面端发布形态为 Windows 唯一瘦 NSIS 安装包，默认包体积可控、组件更新来源唯一可信。

**必须做到：**

- **默认安装包保持精简**：只内置桌面壳与核心二进制，模型文件与 Linux 远程运行包等大资源全部外置、按需下载。
- **分发源唯一锁定**：所有按需组件与版本更新只从本仓 GitHub Releases 拉取，保证发版可重复、来源可验证。

**绝对不允许：**

- 把大模型或跨平台运行包打进默认安装包导致体积膨胀失控。
- 引入第二套 CDN、第三方镜像或不可信更新源。

上层：[product-brief](knowledge/product-brief.md)。
框架展开：[desktop-shell](knowledge/framework/desktop-shell.md)。
契约展开：[component-distribution](knowledge/contracts/release/component-distribution.md)。
依据：[package_win.ps1](scripts/package_win.ps1)、[package.json](desktop/package.json)。
