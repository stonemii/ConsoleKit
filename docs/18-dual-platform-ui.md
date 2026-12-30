# ConsoleKit 双端 UI/UX 设计规范（Windows Fluent 2 × macOS HIG）

> 版本：v0.3.84（已落地侧栏 + 圆角收敛 + 密度统一）｜方法来源：`impeccable` + `ui-ux-pro-max` + 既有 `.impeccable.md`
> 核心主张：**一套品牌，两种母语**。信息架构、配色语义、交互模型、快捷键语义完全一致；
> 窗口语法（标题栏、圆角、焦点、阴影、密度、滚动条、修饰键显示）按平台原生习惯分化。

---

## 1. 设计上下文（沿用并扩展 `.impeccable.md`）

| 项 | 内容 |
|---|---|
| 用户 | 开发者 / 效率工具重度用户；桌面常驻，键盘优先、低延迟、信息密度可调 |
| 情绪目标 | 掌控感与可信——安静、精确、不喧宾夺主 |
| 品牌人格 | **精确 · 沉静 · 专业**，一个壳，不是拼盘 |
| 品牌色 | `--ck-accent: #4A5BD4`（用户可在设置内改，运行时单一来源） |
| 主题 | 亮 / 暗 / 跟随系统，两套都要精修；终端区恒深 |
| 明确避免 | 紫蓝渐变堆砌、玻璃拟态滥用、霓虹发光、万物皆卡片、游戏化 |

### 方法论校准（可审计）

`ui-ux-pro-max` 的 BM25 在初始自然语言描述下把产品误判为 `Mobile App (Consumer)`，
推导出红色调与手机落地页结构；按该技能「产品类型规则为策展种子集、品牌色需人工校正」
两条边界条款，人工校正为 **Fluent（Windows）+ Apple Human Interface（mac）+ Corporate/Enterprise**
三风格融合，并以 `.impeccable.md` 的品牌色与反模式清单为准。引擎的 P0 无障碍门禁
（UX-001～005）保留为验收清单。

---

## 2. 现状诊断（基于 v0.3.83 代码实证）

| # | 问题 | 证据位置 | 影响 |
|---|---|---|---|
| D1 | 平台判定只有同步 UA，无 DOM 平台标记 | `packages/kernel/src/platform.ts`、`App.vue` | CSS 无法按平台分化，双端只能共用一套视觉 |
| D2 | Windows 标题栏 40px、窗口按钮 46×40、左侧无功能菜单 | `WindowChrome.vue:12`、`:123-186` | 高于 Fluent 2 的 32px 标准，专业工具观感偏松 |
| D3 | 圆角全端统一消费级尺度 14/18/28（**v0.3.84 已收敛为 4/6/8/12/16**） | `packages/ui/src/tokens.css:58-63` | Windows 上过于圆润，偏离 Fluent 的矩形精度 |
| D4 | 快捷键文案多处硬编码 | `SkillEditor.vue:946`「保存 ⌘S」、`OverlayPage.vue:1067`「Ctrl+Z」、`ModsPage.vue:1814`「Ctrl/Cmd+A」、`WindowChrome.vue:69-70` 三元两边同值 | Windows 显示 ⌘、macOS 显示 Ctrl，或文案含糊 |
| D5 | 焦点环、阴影、滚动条未平台分化 | `tokens.css:65-71,129-133` | Windows 高可见焦点与 macOS 柔和焦点混用 |
| D6 | Windows 暗色沿用紫调底妆 | `tokens.css:92-134` | 与 Fluent Mica 的中性蓝灰有落差，略偏「粉」 |
| D7 | Hub 卡片固定 352px 宽且 `display:flex` 不换行（**v0.3.84 已改自适应网格**） | `App.vue:147-150`、`HubPage.vue:143-146` | 900px 最小窗宽下横向溢出风险 |
| D8 | 无常驻侧栏，7 个域只能先回首页再从卡片进入（**v0.3.84 已补 SideRail**） | `App.vue` 壳布局 | 域间切换多一次中转，不符合桌面常驻工具习惯 |

---

## 3. 双端平台矩阵

### 3.1 统一层（两端一致，禁止分叉）

- **信息架构**：顶栏（窗口 chrome + 命令面板入口）→ 侧栏（56px 图标轨道 / 220px 可展开）+ 主工作区 → 全局浮层（命令面板 / 帮助 / 确认框）。
- **品牌色与语义色**：`--ck-accent` 单一来源；危险色仅用于删除 / 停止 / 失败。
- **交互契约**：Esc 逐层栈（`escStack`）、⌘/Ctrl+K 命令面板、双击拖拽最大化、整块拖拽区。
- **浮层不透明**：弹窗 / 菜单 / 抽屉一律使用不透明 panel，避免透明穿透。
- **对比度**：正文 ≥ 4.5:1，placeholder 不例外；不只靠颜色传达状态。

### 3.2 平台原生层（`[data-platform='win' | 'mac']`）

| 维度 | Windows · Fluent 2 | macOS · HIG |
|---|---|---|
| 标题栏 | **32px**；左 `☰` + 应用名，中搜索，右 **46×32** 三键；关闭 hover 标准红 `#C42B1C` | **44px**；左交通灯 12px / 间距 8px，hover 显示符号，右搜索 |
| 字体栈 | `Segoe UI Variable Text`, `Segoe UI`, `Microsoft YaHei UI` | `SF Pro Text`, `-apple-system`, `PingFang SC` |
| 底板质感 | 柔光收敛 30%，亮底偏中性蓝灰；暗底 `#16161d`，贴近 Mica | 保留三层紫调柔光与 Vibrancy；暗底 `#15131f` |
| 圆角 | 令牌 `3/6/8/10/14`（矩形精度） | 令牌 `4/8/8/12/16`（比旧版 14/18/28 收敛） |
| 焦点环 | `2px` 实线 accent + `1px` 外描边（高可见） | `3px` 30% accent 柔和环 |
| 阴影 | 更紧更实：`0 2px 8px` / `0 8px 24px` | 更柔更散：`0 8px 28px` / `0 16px 40px` |
| 行密度 | 列表行高 30px，工具按钮 28px（信息密度优先） | 列表行高 32px，工具按钮 30px（呼吸感） |
| 滚动条 | 8px 细竖条，hover 加深 | 悬浮圆角条，仅滚动时显现 |
| 修饰键 | `Ctrl` / `Alt` / `Win`；`Ctrl+K`、`Ctrl+Alt+S`、`Ctrl+Z` | `⌘` / `⌥` / `⇧`；`⌘K`、`⌥S`、`⌘Z` |
| 动效时长 | 110ms / 160ms，收尾干脆 | 160ms / 220ms，略柔 |
| 文件操作 | 「在资源管理器中显示」 | 「在访达中显示」 |

> 平台差异只通过令牌与平台组件（WindowChrome）表达，**不为两端复制页面组件**。

---

## 4. 令牌改造（单一来源，增量覆盖）

在 `packages/ui/src/tokens.css` 末尾追加平台覆盖层，保留全部既有 token 名与默认回退：
（既有 `.impeccable.md` 原则 1「布局零位移」仍适用于主题切换；平台层只调整圆角/焦点/阴影/底妆色调，
标题栏高度由 `platform.ts` 的 `chromeHeight` 单独驱动。）

```css
[data-platform='win'] {
  --ck-radius-xs: 3px; --ck-radius-s: 6px; --ck-radius-m: 8px;
  --ck-radius-l: 10px; --ck-radius-xl: 14px;
  --ck-focus-ring: 0 0 0 2px var(--ck-accent), 0 0 0 3px var(--ck-panel);
  --ck-shadow-e1: 0 1px 2px rgba(16, 20, 32, .06);
  --ck-shadow-e2: 0 2px 8px rgba(16, 20, 32, .09);
  --ck-shadow-e3: 0 8px 24px rgba(16, 20, 32, .14);
  --ck-glow-a: radial-gradient(58% 52% at 8% 2%, rgba(196, 168, 255, .36) 0%, transparent 100%);
  --ck-glow-b: radial-gradient(52% 48% at 96% 96%, rgba(150, 205, 255, .30) 0%, transparent 100%);
  --ck-glow-c: none;
}
[data-platform='win'][data-theme='dark'] {
  --ck-surface: #16161d; --ck-panel: #202028;
  --ck-panel-sunken: rgba(255, 255, 255, .05);
  --ck-on-surface: #f2f1f7; --ck-on-surface-2: #b6b4c4; --ck-on-surface-3: #8f8da0;
  --ck-line: rgba(190, 190, 220, .16);
  --ck-glow-a: radial-gradient(60% 50% at 10% 0%, rgba(100, 110, 180, .18) 0%, transparent 100%);
  --ck-glow-b: none; --ck-glow-c: none;
}
[data-platform='mac'] {
  /* 圆角与全局统一收敛为 4/8/8/12/16，保留柔光与焦点差异 */
  --ck-radius-xs: 4px; --ck-radius-s: 8px; --ck-radius-m: 8px;
  --ck-radius-l: 12px; --ck-radius-xl: 16px;
}
```

平台标记由 `App.vue` 挂载时写入 `document.documentElement.dataset.platform`；
`platform.ts` 除 UA 外优先读取 Tauri `@tauri-apps/api/os.platform()`，并新增：

```ts
export function formatKeys(keys: string[]): string   // 'Mod+K' → '⌘K' / 'Ctrl+K'
export function shortcut(kind: 'palette' | 'capture' | 'save' | 'undo' | 'redo' | 'selectAll'): string
```

所有页面快捷键文案统一走 `shortcut()`，消灭 D4 中的硬编码。

---

## 5. 组件规范

### 5.1 WindowChrome

- **Windows**：32px 高，按钮 46×32；图标用 1.25px 细线；关闭 hover `#C42B1C` 白叉；其余 hover 为 `--ck-panel-hover`。
  `☰` 按钮应绑定实际菜单（命令面板 / 设置 / 帮助），不做空占位。
- **macOS**：44px 高，交通灯 12px，hover 时显示关闭/最小化/最大化符号；搜索胶囊右对齐，宽度随窗口 `clamp(180px, 24vw, 248px)`。
- **搜索入口**：统一文案「搜索或运行命令」，热键徽标由 `shortcut('palette')` 生成。

### 5.2 常驻侧栏（SideRail，v0.3.84 新增）

参考 x-hub 的图标轨道布局，但去掉其「扩展固定区 / 溢出菜单」等依赖运行期插件的部分：

- **默认收起**：56px 宽、40×40 圆形图标、hover 名称气泡（纯 CSS `data-tip::after`，无滚动裁切问题）。
- **可展开**：220px 宽、36px 高圆角条、图标 + 13px 文字；右缘 4px 拖拽手柄可把宽度调到 160–280px，拖拽期间禁过渡防跟手滞后，偏好持久化在 `config('sidebar')`。
- **三段结构**：主导航（工作台 + `registry.all()` 7 域，域间一键直达）／底部固定（设置、快捷键帮助、收起）。
- **视觉**：侧栏全透明，与 `app-root` 柔光底妆构成连续平面；当前项同时用背景、字重、图标着色表达，不只靠颜色，`aria-current="page"`。
- **接入**：顶栏保持全宽，`App.vue` 下挂 `.app-body` 两栏 Flex，`SideRail` 与 `.app-content` 并排。

### 5.3 工作台首页（Hub）

- 问候头保持单行，正文 13px；`last-visit` 按钮在窄窗下省略副文案。
- 域入口卡网格改为 `display: grid; grid-template-columns: repeat(auto-fill, minmax(230px, 1fr))`，
  彻底解决 D7 的窄窗溢出；侧栏加入后首页卡职责从「导航入口」降级为「概览 + 快速启动」。
- 卡片视觉：Windows 用 1px 发丝线 + 轻阴影，macOS 用半透明玻璃 + 柔阴影；均不套卡片套卡片。

### 5.4 命令面板 / 浮层

- 宽度 `min(560px, calc(100vw - 48px))`，顶部圆角按平台令牌；条目行高 30/32px。
- 高亮条目左侧 2px accent 竖条 + soft 背景，**不只靠颜色**；右侧快捷键徽标用平台修饰键。
- 浮层背景一律不透明 `--ck-panel`（原则 3）。

### 5.5 焦点与键盘

- 所有可聚焦元素 `:focus-visible` 使用平台焦点环；不移除 outline。
- Windows 优先高可见焦点；macOS 柔和但不丢失。
- 保留 `escStack` 逐层退出与 `prefers-reduced-motion`。

---

## 6. 落地阶段与验收

| 阶段 | 内容 | 风险 | 状态 |
|---|---|---|---|
| P0 | `platform.ts` 增强 + `App.vue` 注入 `data-platform` + `tokens.css` 平台层 + `WindowChrome.vue` 双端精修 | 低，视觉层 | v0.3.84 ✅ |
| P1 | `shortcut()` 统一 5 处硬编码快捷键文案 | 低，文案层 | v0.3.84 ✅ |
| P2 | `controls.css` / 浮层 / Hub 网格换行适配 | 中，涉及布局 | v0.3.84 ✅ |
| P2.5 | `SideRail` 常驻侧栏 + 圆角收敛 4/6/8/12/16 + 13px 正文密度 | 中，涉及壳布局 | v0.3.84 ✅ |
| P3 | 列表密度、滚动条、系统菜单、无障碍实测；伪毛玻璃下沉与透明外框圆角 | 中，逐模块 | 待后续 |

### P0 交付门禁（对齐引擎 P0 指南）

- [ ] UX-001 所有交互元素有可访问名称（含交通灯、窗口三键、搜索入口）
- [ ] UX-002 正文对比 ≥ 4.5:1（亮/暗 × 双端四组合），placeholder 不例外
- [ ] UX-003 状态不只靠颜色（激活态加竖条/图标/字重）
- [ ] UX-004 功能均可键盘到达；`⌘/Ctrl+K`、Esc 栈无回归
- [ ] UX-005 每个可聚焦元素有可见平台焦点环
- [ ] UX-008 尊重 `prefers-reduced-motion`
- [ ] Windows 32px 标题栏双击最大化与 Esc 截图链路无回归（Tauri 内置拖拽脚本不重复挂载）
- [ ] 主题切换不产生布局位移（`chromeHeight` 仅按平台变化，不随主题变化）


---

## 7. 启动器式布局改版（v0.3.91，取代 5.2 常驻侧栏）

用户提供游戏加速器式参考后，整体信息架构从「左侧栏 + 工具页」改为「顶部模块 Dock + 身份栏 + Bento 卡片」，并保持模块业务代码不动（只做壳层与主题令牌改造）：

### 7.1 顶部 Dock（`shell/TopDock.vue`，替代 `SideRail.vue`）

- 第一排语义：品牌标（白底 C 标）+「工作台 / 模块」文字标签（类似参考图 游戏/商店）
- 模块图标条：工作台 + `registry.all()` 各模块（圆角图标瓦片，激活态用模块强调色填充 + 底部发光色条）
  + `+` 入口打开命令面板；右侧显示 `MM/DD 周X HH:mm`
- 右侧工具轨（`App.vue`，≤1340px 隐藏）：模块头像、命令面板、快捷键帮助、设置

### 7.2 首页 Bento（`shell/HubPage.vue`）

- 左侧身份栏：Logo、「我的工作台」、英文小标、描述、在线模块数、上次停留；底部「打开命令面板」主按钮 + 设置齿轮
- 右侧 4 列 Bento 网格：
  - **日历与时间大卡（2×2）**：实时时钟（时:分 + 秒）、问候、公历日期/星期、农历（`Intl zh-CN-u-ca-chinese`）、年内第几天；
    月历 6×7（周一起始）、上/下月、`今天`、今天描边 + 选中白底；每秒刷新
  - 7 个模块彩卡：图标瓦片、模块名、体量数字 + 单位、英文小标、描述；`MOD 管理` 占 2 列并带水印；
    卡片底色按模块强调色做径向高光；骨架用 `Skeleton`
  - 模块自报 `hubSections`（快速启动 / 运行中）排在网格下方，跨全宽
- 网格区域独立滚动（`overflow-y:auto`），身份栏固定

### 7.3 模块页统一骨架（`App.vue` + `shell/ModuleIdentity.vue`）

- `App.vue` 按路由第一段计算 `data-module`，把 `moduleThemes.ts` 的模块级 `bg` / `accent` 以内联样式铺到 `.app-root`
- 左栏身份：78px 图标瓦片（模块渐变 + 图标墨色）、模块名、英文小标、描述、体量统计；底部白色「返回工作台」+ 设置齿轮
- 内容区只保留各模块自己的操作条：全局规则隐藏 `PageHeader` 左侧（标题/返回）与 ModsPage 自定义 `.mods-head .mh-left`，
  页面标题由左栏承担；GalleryPage 头部整体隐藏；设置页头部隐藏
- 右栏内容沿用原模块页面，只通过壳级令牌重绑（`--ck-*` → 深色半透明卡片 + 模块强调色）获得统一暗色玻璃质感

### 7.4 模块专属底色（`shell/moduleThemes.ts`）

每个模块一份 `ModuleSkin`：`accent / accent2 / bg（三层渐变）/ tile / tileInk / en / desc / unit`。

| 模块 | 底色 | 强调色 |
|---|---|---|
| 工作台 | 蓝灰板岩 | `#a5c8ff` |
| 应用 | 靛蓝 | `#94adff` |
| 技能 | 紫罗兰 | `#d6a5ff` |
| 命令 | 青碧 | `#62e3cf` |
| 书签 | 琥珀棕 | `#ffc27a` |
| 剪藏 | 苔绿 | `#82e3a8` |
| MOD 管理 | 夜之城橄榄金 | `#ffd75e` |
| 截图 | 玫红 | `#ff95bd` |
| 设置 | 石墨灰 | `#b9c8de` |

- 弹窗 / 确认框（Teleport 到 body）在 `App.vue` 里单独重绑暗色令牌，避免浅色主题下弹窗与页面割裂
- 设置页「外观」改为展示模块底色清单（原亮/暗主题与强调色选择器不再影响新壳，已移除）
- 设计样张：`design/launcher-home-preview.html`、`design/launcher-module-preview.html`


---

## 8. 可隐藏左侧栏与 MOD 主题统一（v0.3.92）

### 8.1 左侧栏改为边缘触发的抽屉（`shell/LeftSidebar.vue`）

- 原先固定占位的 `ModuleIdentity` / 首页 `.home-id` 移除，内容区全宽展示；
- 左边缘 14px 热区：鼠标移入才出现竖向「侧栏」展开按钮（`›`），移出即隐藏；
- 点击后以悬浮抽屉展开（宽 236px、暗色玻璃 + 模块强调色柔光、右侧圆角与投影）：
  - 首页 → 工作台身份（Logo、描述、在线模块数、上次停留、命令面板按钮、设置）；
  - 模块页 → `ModuleIdentity`（图标瓦片、模块名、英文小标、描述、体量统计、返回工作台、设置）；
  - 设置页 → `skinOf('settings')` 的身份内容；
- 关闭方式：点遮罩、点抽屉右上角「‹」、按 Esc、切换路由均自动收起；抽屉不挤压内容区
- 首页 Bento 网格现在占满内容区

### 8.2 MOD 工作区配色与模块主题统一

- `.mods-page` 不再固定青/粉霓虹，改为跟随模块强调色：`--m-gold: var(--m-accent, #ffd75e)`（当前 `moduleThemes.mods` = 夜之城橄榄金 `#ffd75e`），
  辅助强调色 `--m-flare: #ff9f43`（暖橙），成功/警告/危险仍保留语义色；
- 背景、面板、描边、文字、滚动条、遮罩网格、弹窗与下载列表颜色一并从冷蓝黑改为暖黑 + 金色调；
- 全局 `--ck-*` 令牌在 `.mods-page` 内重绑为 `--ck-accent: var(--m-gold)`，所有沿用通用令牌的按钮、输入、树、标签自动跟随；
- 如果以后在 `moduleThemes.ts` 改 MOD 管理的 `accent`，工作区主色会跟着变，无需改 `ModsPage.vue`。

### 8.3 游戏切换入口与画廊页

- MOD 页头部操作区新增「当前游戏 · 切换」按钮（`.game-switch`，金色描边），点击跳转 `/mods?stay=1` 回到游戏画廊；
- 画廊页（`GalleryPage.vue`）移除被壳隐藏的通用 `PageHeader`，改为自有页头：`◆ MOD LIBRARY // GAME SELECT`、标题「切换游戏」、
  游戏数量徽标与「返回当前游戏」按钮；卡片与底色统一为暖黑 + 橄榄金，与 MOD 工作区同风格。


---

## 9. 侧栏圆钮与 MOD 页操作入口整理（v0.3.93）

- 左侧栏边缘触发按钮改为 34px 圆形按钮（`border-radius: 50%`，仅 `›` 图标，无文字），仍只在鼠标进入左边缘热区时出现；
- MOD 页头部「更多」菜单拆解并移除：
  - **安装 MOD ▾** 变为下拉菜单：`从本地文件安装…（zip / 7z）`、`N 网下载…`、`下载列表`；
  - **设置** 成为独立按钮（齿轮图标 + 文案），直接打开 MOD 设置弹窗；
  - **多选** 移入列表工具栏快捷操作（`多选 / 退出多选` 胶囊按钮，开启时金色高亮），紧邻全部启用 / 全部停用 / 扫描磁盘；
- 侧栏抽屉本身、MOD 金色主题与切换游戏入口保持不变。


---

## 10. 安装器图标修复（v0.3.94）

- `ConsoleKit.exe` / 托盘 / 窗口图标来自 `bundle.icon` 里的 `icons/icon.ico`（C 环），本身已正确嵌入；
- 但 NSIS 安装器（`ConsoleKit_*_x64-setup.exe`）默认使用 **NSIS 自带的下载地球图标**（不是 Tauri 默认图标），
  因为之前没有配置 `bundle.windows.nsis.installerIcon`；
- 现已在 `tauri.conf.json` 增加 `bundle.windows.nsis.installerIcon / uninstallerIcon = "icons/icon.ico"`，
  安装器与卸载器也显示 C 图标；若本机桌面 / 任务栏仍显示旧图标，属于 Windows 图标缓存或旧快捷方式，
  取消固定后重新固定 / 重建快捷方式（或清理 iconcache）即可。


---

## 11. 工作台卡片自由排列（v0.4.18）

v0.4.17 曾把模块卡改成 Win10 方块磁贴；v0.4.18 按反馈**回到原先的 Bento 卡片样式**，并把「小 / 中 / 大」定义为**只改卡片长度（跨列数）**，同时把工作台内的全部元素纳入可手动排列范围：

- **视觉沿用 Bento**：圆角 14px 半透明渐变卡片、彩色模块卡（`skin.accent` 径向 + 线性渐变、图标瓦片、数量、英文小标、说明、宽卡水印），时钟日历卡与模块自报区块保持原样，不使用纯色方块磁贴。
- **三档宽度（只改长度）**：小 = 1 列、中 = 2 列、大 = 整行（4 列）；卡片样式与内容结构不变，宽/整行时沿用 `wide` 的正文 62% 与水印处理，整行时钟卡限制月历最大宽 480px。
  默认宽度还原旧版主次：模块卡小号、MOD 管理中号（对应旧版宽卡）、时钟卡中号、模块自报区块大号（整行）。
- **全部元素可排列**：统一模型 `order: string[] + sizes: Record<string, CardSize>`，键为 `clock`（日期与时间）、模块 ID、`section:N`（模块自报区块：快速启动 / 运行中）；
  时钟卡、模块卡、区块卡都可按住拖动（阈值 7px），跟随指针显示卡片幽灵，按目标元素**四边就近**显示插入指示线（左右竖线 / 上下横线），松手插入并抑制误触跳转；
  拖动后的顺序与宽度写入 `localStorage['ck.hub.layout.v1']`，刷新后恢复；失效条目忽略、新模块 / 新区块按默认位置补齐。
- **调整宽度**：悬停 / 聚焦任意卡片时右上角按钮出现（模块卡替换原来的 `↗`，时钟卡替换「实时」徽标，区块卡出现在空白角落），或直接右键卡片；
  弹出 Teleport 到 body 的宽度菜单（小 / 中 / 大 + 横向长度示意条），点外部或 Esc 关闭，`z-index` 在滚动容器之上。
- **恢复默认**：存在自定义布局时顶部出现轻量工具条（提示 + 「恢复默认」按钮），一键清空顺序与宽度；默认状态下不显示，保持原界面干净。
- **响应式**：≤980px 切换为 2 列，中 / 大均收敛为整行 2 列、小仍 1 列；窄屏下保留均匀的卡片间距与区块内边距。
- **卡片高度自适应**：网格不设固定高度（`.home` 用 `min-height: 100%`，滚动交给外层 `.app-content`），自动行按内容撑开；
  快速启动等区块在收窄 / 图标换行时卡片自动长高，不会超出边框；卡片用 flex 撑满槽位高度，同一行卡片仍保持等高。
- **快速启动自适应列数与 3 行滚动（v0.4.20）**：tile 改为 `flex: 1 1 104px` 并限制单格最大 168px、行内居中——
  中号宽度由 3 列 + 右侧大片留白变为铺满整行的 4 列，整行宽度按可用宽度自动分配列数，图标少时居中不再左偏；
  tile 区域最多显示 3 行（`max-height: calc(96px * 3 + 10px * 2)`），超出的收藏应用在卡片内部纵向滚动（细滚动条 + 滚动链隔离），
  小号 / 中号宽度下不再把卡片拉得很长。
