# 截图模块（v0.3.62）

第七个域 `screenshot`，遵循插件式架构（R1–R9）：`crates/ck-mod-screenshot` + `packages/mod-screenshot`，壳只负责装配路由、注册命令与创建浮窗。

## 截图流程（全屏选区，业界习惯）

1. 全局快捷键 `⌥S`（macOS）/ `Ctrl+Alt+S`（Windows）或页内「新建截图」→ 隐藏主窗（避免截进自身），调 `screenshot__prepare` 抓主显示器冻结帧并枚举当前可见窗口，**此时不入库**；
2. 壳层弹出铺满目标屏幕的透明置顶覆盖层（`shot_overlay_*` / `#/screenshot/overlay`），把冻结帧 1:1 显示，用户直接在屏幕上操作：
   - **自由框选**：拖拽矩形，选区内可拖动、8 个控制点缩放、十字准星辅助；
   - **自动识别窗口**：悬停自动高亮最内层可见窗口并显示标题，单击整窗选中、双击/Enter 直接确认；可用「自动识别窗口 开/关」切换；
   - **智能识别内容**：按外圈背景色差 + 行列投影自动框出中央内容区（适合白底文档、代码窗口等大面积留白场景）；
   - 「全屏」快捷选整屏；`Escape` 取消、`Enter` / 双击确认；
3. 确认走 `screenshot__commit`，Rust 从会话冻结帧按物理像素矩形裁剪 → 落盘 + 入库；取消走 `screenshot__cancel` 释放会话，不产生历史记录；
4. 覆盖层通过 `shell_overlay_finish` 广播 `ck:screenshot:done`，主窗恢复显示并打开标注编辑器。

## 其它能力

- **导入**：本机 PNG/JPG/WebP/BMP（Rust 统一重编码为 PNG 入库），也可在标注编辑器里「另存为新图」。
- **标注编辑器**（Canvas 2D，原图像素坐标）：
  | 工具 | 快捷键 | 操作 |
  | --- | --- | --- |
  | 选择 | V | 点选标注后可换色、Delete 删除 |
  | 裁剪 | C | 拖拽框选保留区域，裁剪区外暗色遮罩，可反复调整 |
  | 文字 | T | 点击后输入，支持多行，带半透明底衬与所选颜色 |
  | 序号 | N | 点击放置圆形数字序号 1、2、3…，可设起始值 |
  | 箭头 | A | 拖拽画指示箭头 |
  | 框选 | R | 拖拽画高亮矩形框 |
  | 马赛克 | M | 拖拽涂抹打码区域，可调像素块大小 |
  | 画笔 | B | 自由手绘 |
  - 换色：8 色色板 + 自定义颜色；选中标注时点颜色即时改色。
  - 撤销 / 重做：`Ctrl/⌘+Z`、`Ctrl/⌘+Shift+Z`，最多 60 步。
  - 输出：保存回历史、另存为新图、复制到剪贴板、导出 PNG（系统保存对话框）、钉图。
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
| `screenshot__prepare` | `display?` | `{ sessionId, dataUrl, width, height, monitor, windows }` |
| `screenshot__commit` | `sessionId, rect` | `{ item, dataUrl }` |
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

- 冻结帧为物理像素（Retina 下是逻辑尺寸的 2 倍），`prepare` 返回的 `windows` 已由 Rust 按 `monitor` 原点与缩放换算到冻结帧坐标系；覆盖层鼠标坐标线性映射到该坐标系，`commit` 按同一坐标裁剪，避免 DPI 错位。
- 覆盖层窗口按主窗 `scale_factor` 把物理尺寸换成 Tauri 逻辑尺寸并设置到目标显示器原点，保证铺满屏幕。
- macOS 首次截屏需在「系统设置 → 隐私与安全性 → 屏幕录制」给 ConsoleKit 授权；xcap 0.10 在 macOS 走 CoreGraphics `CGWindowListCreateImage`。
- 远程桌面 / 无头会话中 `CGGetActiveDisplayList` 可能返回 0 个显示器，此时报错并提示改用「导入图片」。
- 真机截屏自检：`cargo test -p ck-mod-screenshot -- --ignored`（需要有显示器与录屏权限）。
