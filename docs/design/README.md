# RoveTerm · 界面

## 样板与布局

- **桌面与平板（`>= 768px`）**：采用卡片式工作区布局——左侧主机侧栏（`HostSidebar`）、中央多编辑组与分屏树（`EditorGroups` + `GroupTabBar` + `PaneView`）、右侧单一辅助面板（`RightPanel`：状态 / AI / 快捷指令 / 下载中心）配最右侧 `ActivityRail`、底部可折叠文件面板（`BottomPanel`）及 26px 底部状态栏（`StatusBar`）。主页与运维总管以标签页呈现。
- **手机紧凑布局（`< 768px`）**：采用「主机 / 工具 / 设置」三标签底部导航（`MobileNavBar`），终端、运维总管、文件浏览器与编辑器全屏呈现并复用已挂载会话；终端底部配备 `MobileTerminalDock`、固定 2×7 触控快捷键网格（`TerminalKeyBar`）与工具抽屉（`TerminalToolsSheet`）；表单、设置详情、密钥库、AI 历史与 Tailscale 设备使用全屏 `Dialog`（`presentation="page"`）并接入统一返回栈 `backStack`。

前端模块结构与各页面交互细节见 [ui 子系统](../subsystems/ui.md)。

## 主题来源

- 设计令牌统一维护在 [tokens.css](../../ui/src/styles/tokens.css)（表面材质、细线、阴影、强调色派生、状态色、4px 间距网格、圆角、字号、字体栈、动效及 `--m-*` 移动端令牌），不在组件里硬编码主题色值。
- 共享控件样式维护在 [controls.css](../../ui/src/styles/controls.css)（`button.primary` / `secondary` / `plain`、输入框、滚动条、`.section-label`、`.form-group` / `.form-row`、`.segmented`、`.skeleton`），使用 `:where()` 保持低优先级。
- 内置符号字体定义在 [fonts.css](../../ui/src/styles/fonts.css)，图标统一经 [icons.ts](../../ui/src/lib/ui/icons.ts)（Lucide 1.61.0）注册，文案统一经 `ui/src/lib/i18n/` 字典读取，应用快捷键只在 `ui/src/lib/actions.ts` 登记。

## 组件选择

| 用途 | 统一入口 | 页面传入 | 组件负责 |
| --- | --- | --- | --- |
| 模态弹窗 / 移动端全屏页 | [Dialog.svelte](../../ui/src/lib/ui/Dialog.svelte) | `title`、`width`、`presentation`、`actions`、`onclose` | 居中/全屏容器、聚焦与 Esc/`backStack` 关闭 |
| 危险或破坏性操作确认 | [confirm.svelte.ts](../../ui/src/lib/ui/confirm.svelte.ts)（`ask()`） | 标题、说明、确认文案、`danger` | 主题化确认框，禁用浏览器原生 `confirm()` |
| 非阻塞通知提示 | [toast.svelte.ts](../../ui/src/lib/ui/toast.svelte.ts)（`notify()`） | 文案、`kind`（`info`/`success`/`error`） | 右上角悬浮队列、悬停保活、重复提示反馈 |
| 图标与图标按钮 | [Icon.svelte](../../ui/src/lib/ui/Icon.svelte) / [IconButton.svelte](../../ui/src/lib/ui/IconButton.svelte) | `name`/`icon`、`size`、`label`、`onclick` | 统一尺寸、触控热区、无障碍标签与悬停态 |
| 下拉选择器与开关 | [Select.svelte](../../ui/src/lib/ui/Select.svelte) / [Switch.svelte](../../ui/src/lib/ui/Switch.svelte) | `value`/`checked`、`options`、`onchange` | 主题外观、键盘操作与禁用态 |
| 右键菜单与命令面板 | [ContextMenu.svelte](../../ui/src/lib/ui/ContextMenu.svelte) / [CommandPalette.svelte](../../ui/src/lib/ui/CommandPalette.svelte) | 坐标与条目 / `actions` 表 | 视口边界避让、键盘导航与返回栈关闭 |
| AI 代理 Markdown 回复 | [Markdown.svelte](../../ui/src/lib/ai/Markdown.svelte) | `text`、`oninsert` | 纯元素安全渲染（禁用原始 HTML）、代码复制与终端插入 |

## 增加页面

先找同用途样板。同用途控件优先复用现有实现：首次出现时允许在当前页面实现，第二次出现相同交互与视觉结构时，必须复用已有组件或提取共同实现，差异通过参数、插槽或变体表达；新增独立实现前说明现有组件无法满足的具体需求。以页签与分段控件为例，页面传选项、当前值和回调，样式与选中态由 `.segmented` 或组件变体处理，页面不覆盖内部尺寸、字重和选中样式。改变视觉方向或导航结构时先让用户决定。样式变动沿用[验证取舍](../engineering/testing.md)，不为每次修改安排截图、点击或多尺寸巡检。
