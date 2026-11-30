```node
node : bundle-resolve
status : enabled
summary : 组件按 env → bundles → sidecar → repo 顺序查找，打包后的应用严禁回落到源码树路径。
domain : release
x : 5094
y : 1278
```

**背景：** 开发期需要直接复用源码树里的模型与构建产物，但如果打包后的桌面应用仍能回落到开发机源码树，会导致构建机上永远命中本地仓库资产、跳过真实按需下载路径而掩盖发版缺陷。

**目标一句话：** 桌面端与组件解析统一按 `env → bundles → sidecar → repo` 优先级查找资产，且打包后的应用必须彻底切断源码树回退路径。

**必须做到：**
- **固定查找优先级**：Embedding 模型与 Linux 运行包依次检查显式环境变量（`LITECODE_MODEL_DIR` / `LITECODE_BUNDLE_ROOT`）、跨平台统一用户目录（`litecodeBundlesDir`）、sidecar 随包目录，最后仅在开发态回退到源码仓库目录。
- **打包态零源码树回退**：当 `isPackaged` 为真时，`devRepoRoot` 与 `devLinuxBundleTar` 必须返回空，确保打包后的应用绝不读取任何源码树路径。
- **跨平台统一落盘目录**：默认组件目录由 `litecodeBundlesDir` 唯一解析（Windows 落 `%LOCALAPPDATA%/litecode/bundles`，非 Windows 落 `$XDG_DATA_HOME/litecode/bundles` 或 `~/.local/share/litecode/bundles`），与 Rust sidecar 共享同一约定。

**绝对不做：**
- 在 `isPackaged` 为真时回退到源码目录或把开发机绝对路径烘焙进发布二进制。
- 在业务代码里绕过 `resolveBundledModelDir` / `litecodeBundlesDir` 自行拼接或猜测组件路径。

**靠什么：**
- 依据：[litecodeBundlesDir](desktop/src/bundle-paths.ts#litecodeBundlesDir)、[resolveBundledModelDir](desktop/src/bundle-paths.ts#resolveBundledModelDir)、[devRepoRoot](desktop/src/bundle-paths.ts#devRepoRoot)、[devLinuxBundleTar](desktop/src/bundle-paths.ts#devLinuxBundleTar)、[resolveComponentSource](desktop/src/components.ts#resolveComponentSource)
- 上层：[release](knowledge/domains/release.md)
- 相关：[component-distribution](knowledge/contracts/release/component-distribution.md)、[slim-packaging](knowledge/contracts/release/slim-packaging.md)
