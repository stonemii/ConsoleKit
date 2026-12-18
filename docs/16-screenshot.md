# 截图模块（v0.3.61）

第七个域 `screenshot`，遵循插件式架构（R1–R9）：`crates/ck-mod-screenshot` + `packages/mod-screenshot`，壳只负责装配路由、注册命令与创建钉图浮窗。

## 能力

- **截图**：全局快捷键 `⌥S`（macOS）/ `Ctrl+Alt+S`（Windows），或页内「新建截图」；先用 `windowHide()` 隐藏主窗，再调 `xcap::Monitor::capture_image()` 抓主显示器全屏，抓完立刻 `windowShow()`，避免把主窗自身截进去。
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

表前缀 `shot_`，迁移 v1：`shot_items(id, name, day, width, height, rel_path, bytes, created_at, updated_at, pinned, source)`，索引 `(day, created_at DESC)`。

## IPC 命令

| 命令 | 参数 | 返回 |
| --- | --- | --- |
| `screenshot__capture` | `display?` | `{ item, dataUrl }` |
| `screenshot__import` | `dataUrl, name?` | `{ item, dataUrl }` |
| `screenshot__import_file` | `path, name?` | `{ item, dataUrl }` |
| `screenshot__list` | `day?` | `{ items, days, total, bytes }` |
| `screenshot__get` | `id` | `{ item, dataUrl }` |
| `screenshot__save` | `id, dataUrl, name?` | `{ item }` |
| `screenshot__rename` | `id, name` | `{ item }` |
| `screenshot__pin_state` | `id, pinned` | `{ item }` |
| `screenshot__delete` | `id` | `{ id }` |
| `screenshot__dir` | — | `{ dir }` |

壳级命令：`shell_pin_show / shell_pin_get / shell_pin_release / shell_save_png`，窗口显隐走 `@ck/kernel` 的 `windowHide / windowShow / windowClose`。

## 权限与已知限制

- macOS 首次截屏需在「系统设置 → 隐私与安全性 → 屏幕录制」给 ConsoleKit 授权；xcap 0.10 在 macOS 走 CoreGraphics `CGWindowListCreateImage`。
- 远程桌面 / 无头会话中 `CGGetActiveDisplayList` 可能返回 0 个显示器，此时报错并提示改用「导入图片」。
- 截图原始尺寸即显示器像素尺寸（Retina 下为物理像素），裁剪与标注统一按该坐标系；编辑器默认「适应窗口」显示，可放大到 300%。
- 真机截屏自检：`cargo test -p ck-mod-screenshot -- --ignored`（需要有显示器与录屏权限）。
