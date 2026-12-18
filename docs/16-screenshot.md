# 截图模块（v0.3.63）

第七个域 `screenshot`，遵循插件式架构（R1–R9）：`crates/ck-mod-screenshot` + `packages/mod-screenshot`，壳只负责装配路由、注册命令与创建透明覆盖层 / 钉图浮窗。

## 截图流程（全桌面透明遮罩 + 原地标注，业界习惯）

1. 全局快捷键 `⌥S`（macOS）/ `Ctrl+Alt+S`（Windows）或页内「新建截图」→ 隐藏主窗（避免截进自身），调 `screenshot__prepare` 抓主显示器冻结帧并枚举当前可见窗口，**此时不入库**；
2. 壳层创建**铺满整个虚拟桌面（所有显示器联合区域）**的透明置顶无边框窗（`shot_overlay_*` / `#/screenshot/overlay`），`App.vue` 在该路由下只渲染 `<router-view>`，不渲染窗口顶栏、内边距和不透明底妆；冻结帧按目标显示器原点 1:1 对齐，选区外盖半透明黑遮罩，用户直接在桌面上操作：
   - **自由框选**：拖拽矩形，选区内可拖动、8 个控制点缩放、十字准星辅助；
   - **自动识别窗口**：悬停自动高亮最内层可见窗口并显示标题，单击整窗选中、双击/Enter 进入标注；可用「窗口识别 开/关」切换；
   - **智能识别内容**：按外圈背景色差 + 行列投影自动框出中央内容区；
   - 「全屏」快捷选整屏；`Escape` 取消；
3. 按 Enter / 双击 / 选区旁「标注 ✓」后**留在同一覆盖层原地标注**（不回主窗、不弹编辑器）：
   | 工具 | 快捷键 | 操作 |
   | --- | --- | --- |
   | 选择 | V | 点选标注后可换色 |
   | 文字 | T | 点击后输入文字，回车确认 |
   | 序号 | N | 点击放置圆形数字序号 1、2、3…，可设起始值 |
   | 箭头 | A | 拖拽画指示箭头 |
   | 框选 | R | 拖拽画高亮矩形框 |
   | 马赛克 | M | 拖拽涂抹打码区域 |
   | 画笔 | B | 自由手绘 |
   - 换色：8 色板 + 自定义颜色，选中标注点色块即时改色；
   - 撤销 / 重做：`Ctrl/⌘+Z`、`Ctrl/⌘+Shift+Z`，最多 60 步；
   - 「重选区域」退回选区阶段，`Shift+Esc` 放弃整次截图；
4. 「保存 / 复制 / 钉图」：前端用 `exportAnnotated` 合成裁剪后的标注 PNG，以 `annotatedDataUrl` 调 `screenshot__commit` **一次入库**；复制走剪贴板 `ClipboardItem`，钉图由壳层弹置顶浮窗并回写 `pinned`；随后关闭覆盖层，主窗恢复显示并刷新历史，全程不出现主窗内的截图弹窗。取消走 `screenshot__cancel` 释放会话，不产生历史记录。

## 其它能力

- **历史页标注编辑器**：对已存历史截图或导入图片仍可在主窗内打开 `ShotEditor`（含裁剪、另存为新图、导出 PNG 等），与覆盖层共用 `annotation.ts` 绘制内核。
- **导入**：本机 PNG/JPG/WebP/BMP（Rust 统一重编码为 PNG 入库）。
- **按日期管理**：左侧「全部 / 今天 / 已钉图 / 具体日期」筛选 + 关键词搜索；历史按 `YYYY-MM-DD` 分组，缩略图分批懒加载，支持标注、钉图、重命名、打开所在位置、删除。
- **钉图**：壳层创建 `always_on_top` 无边框可拖拽浮窗（可同时钉多张），悬浮工具条提供缩放、透明度、关闭；关闭或窗口销毁时释放内存中的 PNG。

## 落位

```text
<data_dir>/
  consolekit.db                 # shot_items 表（元数据）
  screenshots/
    2026-12-18/<id>.png         # 按日期归档的图片本体
```

表前缀 `shot_`，迁移 v1：`shot_items(id, name, day, width, height, rel_path, bytes, created_at, updated_at, pinned, source)`，索引 `(day, created_at DESC)`。选区会话只在内存中暂存，退出即释放。

## IPC 命令

| 命令 | 参数 | 返回 |
| --- | --- | --- |
| `screenshot__prepare` | `display?` | `{ sessionId, dataUrl, width, height, monitor, desktop, geometry, windows }` |
| `screenshot__commit` | `sessionId, rect, annotatedDataUrl?` | `{ item, dataUrl }` |
| `screenshot__cancel` | `sessionId` | `{ ok }` |
| `screenshot__capture` | `display?` | `{ item, dataUrl }`（全屏直抓，兼容/自检用） |
| `screenshot__import` | `dataUrl, name?` | `{ item, dataUrl }` |
| `screenshot__import_file` | `path, name?` | `{ item, dataUrl }` |
| `screenshot__list` | `day?` | `{ items, days, total, bytes }` |
| `screenshot__get` | `id` | `{ item, dataUrl }` |
| `screenshot__save` | `id, dataUrl, name?` | `{ item }` |
| `screenshot__rename` | `id, name` | `{ item }` |
| `screenshot__pin_state` | `id, pinned` | `{ item }` |
| `screenshot__delete` | `id` | `{ id }` |
| `screenshot__dir` | — | `{ dir }` |

壳级命令：`shell_overlay_show / shell_overlay_get / shell_overlay_finish`、`shell_pin_show / shell_pin_get / shell_pin_release / shell_save_png`；窗口显隐走 `@ck/kernel` 的 `windowHide / windowShow / windowClose`。

## 坐标系与权限

- 冻结帧为物理像素（Retina 下是逻辑尺寸的 2 倍），`prepare` 返回的 `windows` 已由 Rust 按 `monitor` 原点与缩放换算到冻结帧坐标系；`geometry` 同时给出冻结帧物理尺寸与目标屏 / 桌面逻辑边界，覆盖层通过 `region.ts` 中经过单测的 `cssToFrame` / `frameToCssRect` 做可逆映射，避免跨屏 DPI 错位。
- 覆盖层窗口按 `desktop_bounds()`（所有显示器逻辑坐标联合包围盒）设置 `position` 与 `inner_size`，加 `transparent(true)` + `background_color(0,0,0,0)` + `shadow(false)` + `always_on_top(true)`，真正铺满整个桌面且无弹窗边框。
- macOS 首次截屏需在「系统设置 → 隐私与安全性 → 屏幕录制」给 ConsoleKit 授权；xcap 0.10 在 macOS 走 CoreGraphics `CGWindowListCreateImage`。
- 远程桌面 / 无头会话中 `CGGetActiveDisplayList` 可能返回 0 个显示器，此时报错并提示改用「导入图片」。
- 真机截屏自检：`cargo test -p ck-mod-screenshot -- --ignored`（需要有显示器与录屏权限）。
