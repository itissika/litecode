```node
node : theme-tokens
status : enabled
summary : 主题、磨砂材质与通用面板 Chrome 只定义一处，业务组件统一消费 `--_dk-*` token，不散落硬编码颜色。
x : 990
y : 810
w : 480
h : 383
domain : client-ux
```

**一句话：** 主题颜色、磨砂玻璃与通用交互壳只在一处定义，业务组件只消费 token 和公共基础件，保证全界面安静克制、风格统一。

**必须做到：**

- 颜色、边框与表面层级统一定义在 `tokens.css` / `tokens.ts` 的 `--_dk-*` token 中，磨砂玻璃卡片统一走 `composerCard` 的 `glassFill`。
- 颜色只用来传达语义状态（如进行中、警告、危险），不拿高饱和装饰色抢视线。
- 开关与面板顶栏统一复用公共 `Switch` 组件和 `.panel-head` Chrome 样式，不在各业务面板里各自重写。

**绝对不允许：**

- 在业务组件里硬编码十六进制色值（hex）或散落临时 Tailwind 颜色类，绕过 `--_dk-*` 主题 token。
- 为 agent 卡片、权限卡片、Engines 下载卡片等各自发明一套私有背景、边框或顶栏样式，造成视觉分裂。

依据：[tokens.ts](web/src/theme/tokens.ts)、[tokens.css](web/src/theme/tokens.css)、[composerCard.ts](web/src/components/composerCard.ts)、[Switch](web/src/components/ui/Switch.tsx#Switch)、[panel.css](web/src/theme/components/panel.css)。
上层：[client-ux](knowledge/domains/client-ux.md)。
相关：[client-ux](knowledge/domains/client-ux.md)。
