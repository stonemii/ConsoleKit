# 截图模块（v0.3.72）

第七个域 `screenshot`，遵循插件式架构（R1–R9）：`crates/ck-mod-screenshot` + `packages/mod-screenshot`，壳只负责装配路由、注册命令与创建**冻结画面全屏覆盖层** / 钉图浮窗。

## Snipaste 式冻结画面遮罩（核心做法）

业界截图工具（Snipaste / QQ / 微信 / PixPin）的「透明遮罩」并不是在活桌面上盖一层透明窗口，而是：

1. **触发即冻结**：先把屏幕捕获成一帧位图（冻结帧）；之后桌面上的窗口再变化也与你无关，选区与标注都在这一帧上完成，不会抖动/闪烁；
2. **全屏覆盖窗直接铺冻结帧**：目标显示器上创建一个铺满整屏的无边框置顶窗，窗口里 1:1 显示这帧截图——用户看到的就是「桌面被定格」；
3. **暗化遮罩 + 选区镂空**：在冻结帧之上盖半透明黑遮罩（默认 ~38%）；选区用 `box-shadow` 镂空（选区内透出冻结帧原亮度，选区外保持压暗）。进入标注后选区外进一步压暗，工具条贴在选区旁；
4. **不依赖 OS 窗口透明合成**：覆盖窗本身是不透明的（背景就是冻结帧），因此不会出现 macOS 透明窗需私有 API、Windows 高 DPI 下窗口缩放/错位、白边圆角等「弹窗感」问题。

## 操作流程

`触发截图 → 框选区域 → 确定区域 → 原地标注 → 完成截图`

1. **触发**：全局快捷键 `⌥S`（macOS）/ `Ctrl+Alt+S`（Windows）或页内「新建截图」→ 隐藏主窗（避免截进自身）→ `shell_capture_start` 在 Rust 进程内调用 `screenshot__prepare` 抓目标显示器冻结帧并枚举当前可见窗口（**不入库**），PNG 字节留在内存、由 `ck-shot` 自定义协议直供覆盖层 `<img>`，不跨 IPC 传 base64；
2. **框选区域**（`select` 阶段）：
   - 在冻结画面上直接拖拽框选；选区可拖动、8 个控制点缩放；十字准星辅助；
   - **自动识别窗口**：悬停自动高亮指针下最内层可见窗口并显示标题，单击整窗选中（可开关）；
   - **智能识别内容**：降采样后按外圈背景色差 + 行列投影自动框出中央内容区；
   - 「全屏」一键选整屏；`Esc` **任意阶段直接退出截图模式**；
3. **确定区域**：按 `Enter` / 双击选区 / 点选区旁「确定并标注 ✓」→ 进入标注阶段（选区原地保留，不回主窗、不弹编辑器）；
4. **绘制标注**（`annotate` 阶段）：

   | 工具 | 快捷键 | 操作 |
   | --- | --- | --- |
   | 选择 | V | 点选已有标注，选中后点色块可即时换色 |
   | 文字 | T | 点击后输入文字，回车确认（Esc 先取消输入） |
   | 序号 | N | 点击放置圆形数字序号 1、2、3…，可设起始值 |
   | 箭头 | A | 拖拽画指示箭头 |
   | 框选 | R | 拖拽画高亮矩形框 |
   | 马赛克 | M | 拖拽涂抹打码区域 |
   | 画笔 | B | 自由手绘 |

   - 换色：8 色板 + 自定义颜色；标注粗细 / 字号 / 马赛克块按 DPI 缩放，Retina 与 Windows 高缩放下视觉一致；
   - 撤销 / 重做：`Ctrl/⌘+Z`、`Ctrl/⌘+Shift+Z`，最多 60 步；
   - 「重选区域」退回选区阶段；
5. **完成截图**：`Enter` / 「完成 ✓」保存；「复制」先写剪贴板再入库；「钉图」入库并弹出置顶浮窗。前端用 `exportAnnotated` 合成裁剪后的标注 PNG，以 `annotatedDataUrl` 调 `screenshot__commit` **一次入库**（只留一条历史）；随后关闭覆盖层，主窗恢复并刷新历史。

**Esc 语义**：`select` / `annotate` 任意阶段按 `Esc` 都退出截图模式并丢弃未保存内容；若正在编辑文字，第一次 `Esc` 只取消输入，第二次 `Esc` 退出。

## 窗口与坐标系（关键修复）

| 项 | 做法 |
| --- | --- |
| 窗口内容 | 不透明全屏窗：Windows **直接可见创建**（深色底防白闪），绕开隐藏 WebView2 节流与 `Show` 竞争；macOS `.visible(false)` 隐藏创建，等页面铺好冻结帧后由 `shell_overlay_ready` 显示。冻结帧由 `ck-shot` 自定义协议从 Rust 内存直供 `<img crossorigin="anonymous">`（几 MB 图片不跨 IPC，Canvas 导出不污染） |
| Windows 几何 | `xcap` 的 `dmPosition/dmPelsWidth` 是**物理像素**；builder 按 DPI 换算给逻辑初值，build 后再用 `PhysicalPosition/PhysicalSize(frameW, frameH)` 精确铺满该显示器。CSS 视口 = 物理像素 / DPI 缩放（125% → 1.25） |
| macOS 几何 | `xcap` 的 `CGDisplayBounds` 是**逻辑点**；窗口用 `LogicalPosition/LogicalSize(monitorW, monitorH)` 铺设；页面 CSS 视口 = 冻结帧像素 / 2（Retina） |
| 页面内映射 | 覆盖层根节点 `fixed inset:0`，冻结帧 `width/height:100%` 铺满；鼠标 CSS 坐标按 `cssToFrame` 换算到冻结帧物理像素，选区框按 `frameToCssRect` 反向映射（`region.ts`，含 Windows 150% / Retina 可逆性单测） |
| 焦点与 Esc | Windows 显示后立即 `set_focus()` + `Webview::set_focus()`（含 `shell_overlay_ready` 与 `Focused(true)` 重聚焦）；macOS 用 `objc2` 把窗口层级抬到 `NSScreenSaverWindowLevel(1000)` 覆盖菜单栏/Dock，并 `activateIgnoringOtherApps` + `makeKeyAndOrderFront`。**关键**：`WebviewWindow::set_focus` 只聚焦顶层窗口，wry 对 `visible(false)` 创建的窗口不会把 WKWebView 设为第一响应者（Windows 也不会 `MoveFocus`），必须再调 `Webview::set_focus` 把焦点下沉到 webview。`shell_overlay_finish` 在通知主窗后由 Rust 侧兜底 `close()` 覆盖窗并恢复主窗，即使页面侧 `windowClose` 失败，Esc / 完成也一定退出 |
| 兜底 | 壳层不再依赖隐藏主窗中的 JS Promise 恢复界面：`shell_overlay_finish` / `Destroyed` / 超时 / 创建失败均调用 `restore_main_window`。覆盖层 3 秒未 ready 由 Rust 强制显示并聚焦，再 5 秒仍无 ready 才关闭并补发取消；前端结果监听提前到隐藏主窗之前，另有 9 秒本地兜底。截图进行中重复按全局热键被忽略 |

覆盖层窗口 label 前缀 `shot_overlay_*`，`capabilities` 已放行窗口操作；`App.vue` 在该路由下只渲染 `<router-view>`（无顶栏/底妆/快捷键），并忽略覆盖层窗口内的全局热键事件，避免路由被冲掉。

## 其它能力

- **历史页标注编辑器**：对已存历史截图或导入图片仍可在主窗内打开 `ShotEditor`（含裁剪、另存为新图、导出 PNG 等），与覆盖层共用 `annotation.ts` 绘制内核。保存时同步持久化矢量标注底稿，重新打开可继续编辑已放置的文字/序号/箭头/框选/马赛克/画笔，而非只能重画。
- **导入**：本机 PNG/JPG/WebP/BMP（Rust 统一重编码为 PNG 入库）。
- **按日期管理**：左侧「全部 / 今天 / 已钉图 / 具体日期」筛选 + 关键词搜索；历史按 `YYYY-MM-DD` 分组，缩略图分批懒加载，支持标注、钉图、重命名、打开所在位置、删除。
- **钉图**：壳层创建 `always_on_top` 无边框可拖拽浮窗（可同时钉多张），悬浮工具条提供缩放、透明度、关闭；关闭或窗口销毁时释放内存中的 PNG。

## 落位

```text
<data_dir>/
  consolekit.db                 # shot_items 表（元数据 + 矢量标注底稿）
  screenshots/
    2026-12-18/<id>.png         # 按日期归档的最终 PNG（历史/钉图使用）
    2026-12-18/<id>.base.png    # 不可变底图（二次编辑时还原，非破坏性）
```

表前缀 `shot_`，迁移 v1：`shot_items(id, name, day, width, height, rel_path, bytes, created_at, updated_at, pinned, source)`，索引 `(day, created_at DESC)`；迁移 v2 追加 `base_rel_path / anns_json / crop_json` 三列，保存矢量标注与裁剪框（对齐 Flameshot / ShareX 的矢量项场景做法）。选区会话只在内存中暂存，退出即释放。

## 对齐业界的健壮性修复

| 修复 | 业界对照 | 做法 |
| --- | --- | --- |
| 会话生命周期 | 截图失败不应作废当前帧 | `commit` 仅在入库成功后释放会话，失败可原地重试；`prepare` 只淘汰 10 分钟以上残留会话，不清空并发会话 |
| 非破坏性编辑 | Flameshot `QGraphicsItem` / ShareX `ShapeManager` | 保存不可变 `.base.png` + 矢量 `anns_json` / `crop_json`，`get` 一并返回 `baseDataUrl / annotations / crop`，编辑器恢复场景后可继续修改 |
| 马赛克合成 | Snipaste / ShareX 遮蔽原图像素 | `drawAnnotations` 额外缓存「未标注底图」作为马赛克取源，后加马赛克不会糊掉先画的文字/箭头 |
| 窗口 z 序 | Windows `EnumWindows` 与 macOS `CGWindowList` 顺序相反 | Rust 按平台归一化 `normalize_window_z` 为「值小在上层」，前端 `findWindowAt` 无需分支 |
| 空白截屏判定 | 纯黑壁纸 / 屏保是合法画面 | `is_blank` 同时看 alpha 与 RGB，仅全透明/全零判未授权，不再误报纯黑 |
| 文件与元数据一致性 | 失败不留孤儿文件 | `save` 写临时文件 → DB 成功 → 原子替换；`delete` 先删文件再删 DB；路径只接受本模块生成的 `<day>/<id>.png` / `.base.png` |
| 覆盖层输入 | 原生事件循环接管 Esc / 修饰键 | 根元素处理 `pointercancel`；工具快捷键忽略 `meta/ctrl/alt`，序号起始值切换即时生效；钉图失败降级为「已保存」并提示，不让截图作废 |
| 缓存与统计 | 保存后立即看到新结果 | 编辑器保存后清对应缩略图并重载；工具栏张数与字节均取筛选后集合 |

## IPC 命令

| 命令 | 参数 | 返回 |
| --- | --- | --- |
| `screenshot__prepare` | `display?` | `{ sessionId, dataUrl, width, height, monitor, desktop, geometry, windows }` |
| `screenshot__commit` | `sessionId, rect, annotatedDataUrl?, annotations?, crop?` | `{ item, dataUrl }` |
| `screenshot__cancel` | `sessionId` | `{ ok }` |
| `screenshot__capture` | `display?` | `{ item, dataUrl }`（全屏直抓，兼容/自检用） |
| `screenshot__import` | `dataUrl, name?` | `{ item, dataUrl }` |
| `screenshot__import_file` | `path, name?` | `{ item, dataUrl }` |
| `screenshot__list` | `day?` | `{ items, days, total, bytes }` |
| `screenshot__get` | `id` | `{ item, dataUrl, baseDataUrl, annotations, crop }` |
| `screenshot__save` | `id, dataUrl, name?, annotations?, crop?` | `{ item }` |
| `screenshot__rename` | `id, name` | `{ item }` |
| `screenshot__pin_state` | `id, pinned` | `{ item }` |
| `screenshot__delete` | `id` | `{ id }` |
| `screenshot__dir` | — | `{ dir }` |

壳级命令：`shell_capture_start / shell_overlay_ready / shell_overlay_get / shell_overlay_finish`、`shell_pin_show / shell_pin_get / shell_pin_release / shell_save_png`；窗口显隐走 `@ck/kernel` 的 `windowHide / windowShow / windowClose`。

## 权限与限制

- macOS 首次截屏需在「系统设置 → 隐私与安全性 → 屏幕录制」给 ConsoleKit 授权；xcap 0.10 在 macOS 走 CoreGraphics `CGWindowListCreateImage`。
- 当前交互式截图抓取**主显示器**并铺满该屏（`display=0`）；多显示器下其它屏保持实时，后续可扩展为逐屏覆盖窗。
- 远程桌面 / 无头会话中 `CGGetActiveDisplayList` 可能返回 0 个显示器，此时报错并提示改用「导入图片」。
- 真机截屏自检：`cargo test -p ck-mod-screenshot -- --ignored`（需要有显示器与录屏权限）。
