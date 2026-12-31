# 截图模块（v0.3.81）

第七个域 `screenshot`，遵循插件式架构（R1–R9）：`crates/ck-mod-screenshot` + `packages/mod-screenshot`，壳只负责装配路由、注册命令与创建**冻结画面全屏覆盖层** / 钉图浮窗。

## Snipaste 式冻结画面遮罩（核心做法）

业界截图工具（Snipaste / QQ / 微信 / PixPin）的「透明遮罩」并不是在活桌面上盖一层透明窗口，而是：

1. **触发即冻结**：先把屏幕捕获成一帧位图（冻结帧）；之后桌面上的窗口再变化也与你无关，选区与标注都在这一帧上完成，不会抖动/闪烁；
2. **全屏覆盖窗直接铺冻结帧**：目标显示器上创建一个铺满整屏的无边框置顶窗，窗口里 1:1 显示这帧截图——用户看到的就是「桌面被定格」；
3. **暗化遮罩 + 选区镂空**：在冻结帧之上盖半透明黑遮罩（默认 ~38%）；选区用 `box-shadow` 镂空（选区内透出冻结帧原亮度，选区外保持压暗）。进入标注后选区外进一步压暗，工具条贴在选区旁；
4. **不依赖 OS 窗口透明合成**：覆盖窗本身是不透明的（背景就是冻结帧），因此不会出现 macOS 透明窗需私有 API、Windows 高 DPI 下窗口缩放/错位、白边圆角等「弹窗感」问题。

## 操作流程

`触发截图 → 框选区域 → 确定区域 → 原地标注 → 完成截图`

1. **触发**：全局快捷键 `⌥S`（macOS）/ `Ctrl+Alt+S`（Windows）或页内「新建截图」→ 隐藏主窗（避免截进自身，仅等 90ms DWM 合成）→ `shell_capture_start` 在 **async 工作线程**里调用 `screenshot__prepare_frame` 抓目标显示器冻结帧并枚举可见窗口（**不入库**），直接写临时 PNG 并加入 asset scope（不走 base64/JSON 大 payload）；随后按目标显示器物理几何创建一次性全屏覆盖层 `shot_overlay_<hex>`，页面用 Tauri asset 协议流式读图；
2. **框选区域**（`select` 阶段）：
   - 在冻结画面上直接拖拽框选；选区可拖动、8 个控制点缩放；十字准星辅助；
   - **自定义尺寸**：点击左下角尺寸显示（或选区角标）输入「宽 × 高」像素，回车应用；以原选区左上角为原点，超出屏幕时自动左移/上移容纳；
   - **自动识别窗口**：悬停自动高亮指针下最内层可见窗口并显示标题，单击整窗选中（可开关）；
   - **智能识别内容**：降采样后按外圈背景色差 + 行列投影自动框出中央内容区；
   - 「全屏」一键选整屏；`Esc` **任意阶段直接退出截图模式**；
3. **确定区域**：按 `Enter` / 双击选区 / 点选区旁「确定并标注 ✓」→ 进入标注阶段（选区原地保留，不回主窗、不弹编辑器）；
4. **绘制标注**（`annotate` 阶段）：

   | 工具 | 快捷键 | 操作 |
   | --- | --- | --- |
   | 选择 | V | 点选已有标注后拖动 / 缩放 / 换色 / `Del` 删除 |
   | 重选 | C | 退回选区阶段重新框选 |
   | 文字 | T | 点击放置并直接输入（支持中文 IME），回车确认，Esc 先取消输入 |
   | 序号 | N | 点击放置圆形数字序号 1、2、3…，可设起始值 |
   | 箭头 | A | 拖拽画指示箭头 |
   | 框选 | R | 拖拽画高亮矩形框 |
   | 马赛克 | M | 拖拽涂抹打码区域 |
   | 画笔 | B | 自由手绘 |

   - **移动 / 缩放（仅选择工具）**：切到「选择」工具后点击已有标注才会选中，按住拖动移动、拖控制点缩放；在已有标注（如方框）内部再画新标注请切回对应绘制工具，绘制工具下不会触发选中/移动，避免事件冲突；选中后出现控制点，箭头可拖双端点，矩形/马赛克/画笔可拖 8 个包围点，序号可拖圆周四正点改半径，文字可拖右下角改字号；手柄相对选中框左上角定位（见 `framePointInBoxCss`），不叠加绝对坐标造成偏移；
   - 换色：8 色板 + 自定义颜色；标注粗细 / 字号 / 马赛克块按 DPI 缩放，Retina 与 Windows 高缩放下视觉一致；
   - 撤销 / 重做：`Ctrl/⌘+Z`、`Ctrl/⌘+Shift+Z`，最多 60 步；
   - 「重选区域」退回选区阶段；
5. **完成截图**：`Enter` / 「完成 ✓」保存；「复制」先写剪贴板再入库；「钉图」入库并弹出置顶浮窗。前端用 `exportAnnotated` 合成裁剪后的标注 PNG，以 `annotatedDataUrl` 调 `screenshot__commit` **一次入库**（只留一条历史）；随后关闭覆盖层，主窗恢复并刷新历史。

**Esc 语义**：`select` / `annotate` 任意阶段按 `Esc` 都退出截图模式并丢弃未保存内容；若正在编辑文字或选区尺寸，第一次 `Esc` 只取消输入，第二次 `Esc` 退出（Windows 低级键盘钩子通过 `shell_text_editing` 放行编辑态的 Esc）。

## 窗口与坐标系（关键修复）

| 项 | 做法 |
| --- | --- |
| 窗口内容 | 不透明全屏窗：Windows **直接可见创建**（深色底防白闪），绕开隐藏 WebView2 节流与 `Show` 竞争；macOS `.visible(false)` 隐藏创建，等页面铺好冻结帧后由 `shell_overlay_ready` 显示。冻结帧写临时 PNG 并加入 asset scope，覆盖层用 `convertFileSrc` 流式读取（不用自定义协议：Windows WebView2 跨源 `WebResourceRequested` 拦截易失败导致黑底；同源 CORS 头 + `crossorigin="anonymous"` 保证 Canvas 不被污染） |
| Windows 几何 | `xcap` 的 `dmPosition/dmPelsWidth` 是**物理像素**；builder 按 DPI 换算给逻辑初值，build 后再用 `PhysicalPosition/PhysicalSize(frameW, frameH)` 精确铺满该显示器。CSS 视口 = 物理像素 / DPI 缩放（125% → 1.25） |
| macOS 几何 | `xcap` 的 `CGDisplayBounds` 是**逻辑点**；窗口用 `LogicalPosition/LogicalSize(monitorW, monitorH)` 铺设；页面 CSS 视口 = 冻结帧像素 / 2（Retina） |
| 页面内映射 | 覆盖层根节点 `fixed inset:0`，冻结帧 `width/height:100%` 铺满；鼠标 CSS 坐标按 `cssToFrame` 换算到冻结帧物理像素，选区框按 `frameToCssRect` 反向映射（`region.ts`，含 Windows 150% / Retina 可逆性单测） |
| 焦点与 Esc | Windows 显示后用 `AttachThreadInput` 绕过前台锁强制 `SetForegroundWindow`，再 `set_focus()` + `Webview::set_focus()`；macOS 用 `objc2` 抬升到 `NSScreenSaverWindowLevel(1000)` 并激活应用。**关键**：主窗刚隐藏时 Windows 前台锁会让普通 `SetForegroundWindow` 静默失败，覆盖层虽置顶却非活动窗口、WebView2 不渲染也不收键盘；且 **Esc 由 Rust 级全局快捷键在覆盖层存在期间接管**，直接 `cancel_active_overlay` 发取消事件、关覆盖层并恢复主窗，完全不依赖 WebView2 焦点，覆盖层销毁时立即注销以免干扰其他应用。`shell_overlay_finish` 在通知主窗后由 Rust 侧兜底 `close()` 并恢复主窗 |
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

## Windows 覆盖层黑屏 / Esc 失效根治（v0.3.76）

1. **异步建窗，避开 WebView2 重入**：`shell_capture_start` / `shell_pin_show` 改为 `async fn`（跑在 tokio 工作线程）。同步命令跑在 WebView2 的 `WebMessageReceived` 回调栈里，在其中 `WebviewWindowBuilder::build()` 会触发 WebView2 创建重入——窗口能建出来，但新 WebView2 控制器不初始化，留下整屏深色空窗（黑屏遮罩）。改 async 后 `build()` 从工作线程向主事件循环投递 `CreateWindow`，主线程空闲时处理，WebView2 正常初始化。
2. **冻结帧不再走 IPC**：几 MB 的 base64 通过 `runCallback` eval 注入在 Windows 上不可靠；改为写 `%TEMP%/consolekit-shots/<sessionId>.png` → `asset_protocol_scope().allow_file()` 单文件放行 → 覆盖层 `convertFileSrc` 加载（`crossorigin="anonymous"`，asset 协议带 `Access-Control-Allow-Origin`，Canvas 不被污染）。`<img v-if="dataUrl">` 等 load 完成再 ready。
3. **Esc 走 Windows 低级键盘钩子**：`WH_KEYBOARD_LL` 常驻专用线程泵消息循环，仅当存在 `shot_overlay_*` 窗口时拦截 `VK_ESCAPE` → 后台线程 `cancel_active_overlay`，不依赖 WebView2 焦点，也不依赖可能被占用/静默失败的 `RegisterHotKey("Escape")`；macOS 保留全局快捷键。
4. **辅助窗口不再闪启动页**：`main.ts` 识别 `#/screenshot/overlay` 与 `#/screenshot/pin`，直接移除 `#ck-splash` 且不调用 `revealWindow()`（覆盖层仍由 `shell_overlay_ready` 统一显示与聚焦）。
5. **主窗兜底不误关自己**：`shell_overlay_finish` 从主窗调用时只查找并关闭覆盖层，主窗自身永不被兜底关闭。
6. **诊断日志**：`%TEMP%/consolekit-shots/debug.log` 记录 capture_start / allow_file / overlay_ready / overlay_finish / watchdog / 钩子安装结果；覆盖层销毁时删除对应临时 PNG。

## 进入截图后一段时间自动退出（v0.3.76）

- **根因**：主窗 `startCapture` 曾用固定 9~12s 的「总兜底」定时器，超时后无论用户是否还在框选/标注都调用 `shell_overlay_finish` 关掉覆盖层并恢复主窗——覆盖层能正常进入后，这个定时器必然在到点时把截图误关。
- **修复**：删除会话级总超时，只对「启动阶段」（`windowHide` → `shellCaptureStart` 抓冻结帧 + 建窗）做 15s `Promise.race` 超时；进入覆盖层后由用户完成/取消触发 `done`，异常退出由 Rust 看门狗（仅未 ready 时）和 Destroyed 补发 `done` 兜底。
- **覆盖层就绪时机**：`shellOverlayGet` 一拿到几何就调用 `shell_overlay_ready`（解除壳层 8s 看门狗），再异步等 `<img>` 解码；解码失败或 4s 未完成只提示，不再拖垮/误关覆盖层。

## 选区自定义尺寸 / 标注二次编辑 / 文字输入修复（v0.3.77）

- **左下角自定义尺寸**：`select` 阶段底部尺寸显示与选区角标可点击，弹出「宽 × 高」输入框，回车应用（自动夹在屏幕内），`Esc` 只关闭编辑；
- **标注可移动与缩放**：`annotation.ts` 新增 `annHandles / hitTestAnnHandle / resizeAnnotation` 纯函数并加单测；覆盖层用 DOM 选框与手柄实现拖动移动、端点/包围框缩放（箭头双端点、矩形/马赛克/画笔 8 点、序号圆周四点改半径、文字右下改字号）、`Del` 删除；选中框不进入导出 PNG；
- **文字输入框修复**：文字工具不再对画布 `setPointerCapture`（原实现把 WebView2 焦点留在画布导致输入框打不了字），改为 `nextTick` + 40ms 二次聚焦，输入框显式 `user-select: text`；`onKey` 对中文 IME 合成放行；`shell_text_editing` 让 Windows 低级 `Esc` 钩子与 macOS 全局快捷键在编辑期间放行，使 `Esc` 只取消文字输入。

## 标注锚点定位修复（v0.3.78）

v0.3.77 中 `.ann-selection` 已用绝对 CSS 坐标定位，而内部 `.ann-handle` 又套用了同一套绝对坐标，导致手柄被二次偏移「选中框左上角」的距离，箭头端点与序号周围表现最明显。v0.3.78 改为 `framePointInBoxCss` 计算相对选中框的偏移量并补单测；序号手柄同步改为圆周上/右/下/左四点，贴合圆形边界。

## 启动与交互性能优化（v0.3.79 – v0.3.81）

- **去掉冻结帧 base64 往返**：`ck-mod-screenshot` 新增壳层专用 `prepare_frame`，直接写 `%TEMP%/consolekit-shots/<sessionId>.png`，省掉 PNG→base64→JSON→base64 解码→写盘；`encode_png` 用 `CompressionType::Fast + FilterType::Adaptive` 直接写 raw 像素，不 clone 整张图，同时避免 `NoFilter` 让真实桌面截图体积暴涨、WebView2 解码/上传 GPU 纹理变慢。
- **缩短主窗隐藏等待**：260ms → 90ms。
- **覆盖层窗口生命周期（v0.3.80 修正）**：v0.3.79 曾尝试 1×1 常驻窗口预热复用（截图时改几何再 show），在 Windows 上隐藏窗口改几何不会同步 WebView2 内容视口，导致覆盖层缩成极小框，同时 Esc 兜底由实际窗口检测改为状态标志、状态不同步时失效。v0.3.80 恢复「按会话创建全屏覆盖层 / 结束即销毁」的稳定路径，Esc 低级钩子直接以实际存在的 `shot_overlay_*` 窗口为准。
- **覆盖层交互流畅度（v0.3.81）**：
  - 选区镂空从 `box-shadow: 0 0 0 9999px` 改为上/下/左/右四块遮罩矩形，拖拽选区时不再触发全屏巨幅阴影重绘；
  - 标注画布预览只画标注（`drawBase: false`），底层已有冻结帧 `<img>`，省去每次指针移动重绘整张 4K 底图；导出仍走完整 `exportAnnotated`；
  - 指针高频移动的画布重绘用 `requestAnimationFrame` 合并到每帧一次；马赛克取样的未标注底图按 `<img>` 弱引用缓存，避免拖动马赛克时反复复制 4K 图。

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

壳级命令：`shell_capture_start / shell_overlay_ready / shell_overlay_get / shell_overlay_finish / shell_text_editing`、`shell_pin_show / shell_pin_get / shell_pin_release / shell_save_png`；窗口显隐走 `@ck/kernel` 的 `windowHide / windowShow / windowClose`。

## 权限与限制

- macOS 首次截屏需在「系统设置 → 隐私与安全性 → 屏幕录制」给 ConsoleKit 授权；xcap 0.10 在 macOS 走 CoreGraphics `CGWindowListCreateImage`。
- 交互式截图默认抓取**整个虚拟桌面**（所有显示器拼成一张冻结帧）并创建一个铺满虚拟桌面联合区域的覆盖层，支持跨副屏框选与标注；`display=N` 仍可只抓指定单屏（兼容旧调用）。
- 远程桌面 / 无头会话中 `CGGetActiveDisplayList` 可能返回 0 个显示器，此时报错并提示改用「导入图片」。
- 真机截屏自检：`cargo test -p ck-mod-screenshot -- --ignored`（需要有显示器与录屏权限）。


## Windows 抓屏改用 WGC（v0.3.94）

- **现象**：Windows 11 截图时，资源管理器 / 文件夹窗口在冻结帧里变成半透明或透明，能透出桌面。
- **根因**：`xcap 0.10.1` 默认未启用 `wgc` 特性，Windows 抓屏走 `gdi.rs` 的
  `BitBlt(GetWindowDC(GetDesktopWindow()), ..., SRCCOPY)` —— **没有带 `CAPTUREBLT`**，
  且是 GDI 视角抓屏：分层窗口（`WS_EX_LAYERED`）与 DWM 合成 / 亚克力 / DirectComposition
  的内容（Win11 资源管理器等）不会进入位图，被当成透明区域，冻结帧里就出现「窗口变透明」。
- **修复**：
  - Windows 目标为 `xcap` 启用 `wgc` 特性，改为 Windows Graphics Capture 直接抓 DWM 合成后的画面，
    资源管理器、终端、浏览器等窗口与真实桌面一致；
  - WGC 不可用时（老系统 / 远程会话 / 驱动异常）回退到自带 `gdi_capture_rect()`：
    `BitBlt` 带上 `SRCCOPY | CAPTUREBLT`，仍能包含分层窗口；
  - 抓帧后统一把 alpha 压成 255，避免合成帧 alpha 为 0 时 PNG 出现透明洞。
- 新增 `windows`（`Win32_Graphics_Gdi`）作为 Windows 目标的直接依赖，仅用于 GDI 回退。


## 工具栏图标化与跨副屏截图（v0.4.6）

- **截图工具栏全部改为图标**：覆盖层标注条 / 选区操作条 / 选区确认条，以及历史编辑 `ShotEditor` 顶栏与底栏，
  全部用内联 SVG 图标（`packages/mod-screenshot/src/icons.ts`），语义保留在 `title` / `aria-label` 中；
  覆盖层标注条合并为单行（工具、撤销重做、色板、序号起始、重选、放弃、复制、钉图、完成），窄窗口才自动换行。
- **跨副屏**：`ck-mod-screenshot` 新增 `grab_desktop()`，把 `xcap::Monitor::all()` 的所有显示器截图按虚拟桌面坐标拼成一张冻结帧：
  - Windows/Linux 按物理像素 1:1 拼接（支持负坐标副屏 / 非矩形排布，空隙填深色底）；
  - macOS 以主屏 backing scale 为基准统一像素密度后拼接，覆盖层仍按逻辑点几何铺设；
  - `capture_frame(display=0)` 走虚拟桌面拼接，`display=N` 保留单屏抓取；`desktop.bounds` 与窗口几何均改为联合包围盒，
    窗口枚举换算同步使用联合原点与缩放；壳层先落位再设物理尺寸，避免跨 DPI 显示器时 `WM_DPICHANGED` 改回单屏大小。

## 编辑器浮层与工具栏优化（v0.4.16）

- **历史截图编辑器全屏遮罩**：`ShotEditor.vue` 由内联渲染改为 `<Teleport to="body">`，`z-index` 提到 9999，
  彻底脱离 `.app-root` 的 `isolation: isolate` 与壳层布局上下文；关闭编辑前完整遮住工作台、侧栏导航、
  TopDock 与截图列表搜索框，解决工具栏与搜索框重叠、按钮点不动、画布上移遮挡模块按钮的问题。
- **颜色选项改下拉**：覆盖层标注条与历史编辑器顶栏不再平铺 8 个色块，统一改用
  `components/PickerDropdown.vue`（色块圆点 + 下拉箭头，展开 4×2 色板与自定义颜色输入；
  自动按视口空间决定向上/向下展开，点击外部或 Esc 关闭）。
- **去掉重复的重选图标**：`ann-bar` 过滤掉 `TOOLS` 中的 `crop`，只保留独立的「重选区域」按钮，
  消除两个一模一样的裁剪图标；`ShotEditor` 的裁剪工具保持不变。
- **方框荧光笔效果**：`RectAnn` 增加 `style?: 'outline' | 'highlighter'`（默认兼容旧标注的描边），
  `drawAnnotations` 对 `highlighter` 以 0.34 透明度填充 + 淡描边渲染；
  方框工具激活或选中已有矩形标注时，工具栏显示「描边方框 / 荧光笔高亮」下拉，
  切换可作用于新标注与当前选中标注（支持撤销）。
