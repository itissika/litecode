```node
node : component-distribution
status : enabled
summary : 外置组件经 litecode-components.json 声明，仅允许本仓 GitHub Releases 源，流式下载并校验 sha256 后落盘。
domain : release
x : 5364
y : 1278
```

**背景：** 瘦安装包把大模型与 Linux 远程运行包外置后，如果没有统一的清单契约、可信来源白名单与完整性校验，客户端可能下载到被篡改的产物，或因单次下载失败拖垮无关功能。

**目标一句话：** 所有外置组件必须经 `litecode-components.json` 声明，默认仅从本仓 GitHub Releases 拉取，流式下载并完成大小与 `sha256` 校验后才允许落盘生效。

**必须做到：**
- **清单强结构校验**：`build_components.mjs` 生成的 `litecode-components.json` 声明组件身份、版本范围、目标平台、文件大小与 `sha256`，客户端经 `parseManifest` 校验通过后才允许消费。
- **唯一默认可信源**：正式下载 URL 必须以 `https://github.com/itissika/litecode/releases/download/` 为前缀；仅在显式设置 `LITECODE_COMPONENTS_BASE` 时允许指向本地目录或替代镜像供离线开发。
- **流式落盘与失败隔离**：`ComponentManager` 采用临时文件流式下载、支持重试与取消，大小或 `sha256` 校验不通过绝不落盘到正式目录，且下载失败不阻塞应用其他功能。

**绝对不做：**
- 跳过清单结构校验或 `sha256` 完整性校验直接把下载内容写入组件目录。
- 在默认发布路径引入第三方 CDN 或非本仓 GitHub Releases 的下载源。

**靠什么：**
- 依据：[ComponentManager](desktop/src/components.ts#ComponentManager)、[parseManifest](desktop/src/components.ts#parseManifest)、[releaseDownloadPrefix](desktop/src/components.ts#releaseDownloadPrefix)、[resolveComponentSource](desktop/src/components.ts#resolveComponentSource)、[build_components.mjs](scripts/build_components.mjs)
- 上层：[release](knowledge/domains/release.md)
- 相关：[slim-packaging](knowledge/contracts/release/slim-packaging.md)、[bundle-resolve](knowledge/contracts/release/bundle-resolve.md)
