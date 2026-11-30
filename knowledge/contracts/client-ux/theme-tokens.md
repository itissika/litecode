```node
node : theme-tokens
status : enabled
summary : 主题、磨砂材质与通用面板 Chrome 只定义一处，业务组件统一消费 `--_dk-*` token，不散落硬编码颜色。
domain : client-ux
x : 990
y : 810
w : 480
h : 383
```

**背景：** 如果各个业务面板与浮层各自硬编码色值、边框与顶栏样式，工作台会迅速视觉分裂，也无法通过单一主题定义完成整体明暗与材质调整。

**目标一句话：** 颜色、磨砂材质与通用面板 Chrome 只在主题层单源定义，业务组件统一消费 `--_dk-*` token 与公共基础控件。

**必须做到：**
- **颜色与层级单源定义**：颜色、边框与表面层级统一定义在 `tokens.css` 与 `tokens.ts` 的 `--_dk-*` token 中，磨砂玻璃卡片统一复用 `composerCard` 的 `glassFill`。
- **克制使用语义色**：主体以灰阶表达明暗与层次，局部用色仅用于传达语义状态（进行中、警告、危险），不堆砌高饱和装饰色。
- **公共基础件统一复用**：布尔开关统一使用公共 `Switch` 组件，面板顶栏统一复用 `.panel-head` Chrome 样式。

**绝对不做：**
- 在业务组件中硬编码十六进制色值或散落临时 Tailwind 颜色类，绕过 `--_dk-*` 主题 token。
- 为 agent 卡片、权限卡片或引擎下载卡片各自发明私有背景、边框或顶栏结构。

**靠什么：**
- 依据：[tokens.ts](web/src/theme/tokens.ts)、[tokens.css](web/src/theme/tokens.css)、[composerCard.ts](web/src/components/composerCard.ts)、[composerCard.ts](web/src/components/composerCard.ts)、[Switch](web/src/components/ui/Switch.tsx#Switch)、[panel.css](web/src/theme/components/panel.css)
- 上层：[client-ux](knowledge/domains/client-ux.md)
