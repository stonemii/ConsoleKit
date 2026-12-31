//! 截图域：跨平台屏幕捕获 + 按日期归档的标注截图库。
//!
//! 落位（`data_dir/screenshots/`）：
//! ```text
//! screenshots/
//!   2026-12-18/
//!     <id>.png          # 原图或标注后的最终 PNG
//!   2026-12-17/
//!     ...
//! ```
//! SQLite 只存元数据（表前缀 `shot_`，R5），图片本体按日期分目录存放，
//! 用户直接打开数据目录也能按日期翻看。
//!
//! 截图流程（Snipaste 式冻结画面）：
//! 1. 前端隐藏主窗口 → `screenshot__prepare` 调 xcap 抓目标显示器冻结帧，**不入库**，
//!    返回 dataUrl + 当前可见窗口边界（`windows` 供自动识别区域）+ 目标屏几何
//!    （冻结帧物理像素 / 显示器原生尺寸 / DPI 缩放），并把原图暂存在会话表；
//! 2. 壳层在目标显示器上创建**铺满该屏的不透明全屏覆盖窗**，页面直接把冻结帧 1:1
//!    铺满窗口并盖暗化遮罩——视觉效果等同于「桌面被冻结后蒙了一层半透明遮罩」，
//!    不依赖 OS 窗口透明合成，因此不会有边框 / 阴影 / 缩放错位；
//! 3. 用户在冻结画面上框选区域（支持窗口/内容自动识别）→ 确定区域 → 原地标注
//!    （文字/序号/箭头/框选/马赛克/画笔/换色）→ 完成；
//! 4. 「保存 / 复制 / 钉图」以 `annotatedDataUrl` 调 `screenshot__commit` 一次入库；
//!    取消走 `screenshot__cancel` 释放会话，不产生历史记录。
//!
//! 依赖红线（R1）：只依赖 `ck-kernel` 与基础库，不持有 AppHandle，不感知其它模块。

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use base64::engine::general_purpose::STANDARD as B64;
use base64::Engine;
use chrono::Local;
use parking_lot::Mutex;
use ck_kernel::{
    CommandEntry, DomainId, DomainModule, DomainStats, EventBus, KernelDb, KernelError, PaletteItem,
};
use rusqlite::{params, OptionalExtension};
use serde::Serialize;
use serde_json::{json, Value};
use xcap::image::{ImageFormat, RgbaImage};

const MIGRATIONS: &[(i64, &str)] = &[
    (
        1,
        r#"
    CREATE TABLE IF NOT EXISTS shot_items (
        id          TEXT PRIMARY KEY,
        name        TEXT NOT NULL,
        day         TEXT NOT NULL,
        width       INTEGER NOT NULL,
        height      INTEGER NOT NULL,
        bytes       INTEGER NOT NULL DEFAULT 0,
        rel_path    TEXT NOT NULL,
        created_at  INTEGER NOT NULL,
        updated_at  INTEGER NOT NULL,
        pinned      INTEGER NOT NULL DEFAULT 0,
        source      TEXT NOT NULL DEFAULT 'capture'
    );
    CREATE INDEX IF NOT EXISTS idx_shot_items_day ON shot_items(day, created_at DESC);
    "#,
    ),
    // 非破坏性矢量标注底稿：底图 PNG + 矢量标注 JSON + 裁剪框 JSON，
    // 使历史截图可像 Flameshot / ShareX 一样二次编辑，而不是每次把标注烘焙进 PNG。
    (
        2,
        r#"
    ALTER TABLE shot_items ADD COLUMN base_rel_path TEXT;
    ALTER TABLE shot_items ADD COLUMN anns_json TEXT;
    ALTER TABLE shot_items ADD COLUMN crop_json TEXT;
    "#,
    ),
];

/// 前端展示的一条截图记录
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ShotItem {
    pub id: String,
    pub name: String,
    pub day: String,
    pub width: u32,
    pub height: u32,
    pub bytes: u64,
    pub rel_path: String,
    pub path: String,
    pub created_at: i64,
    pub updated_at: i64,
    pub pinned: bool,
    pub source: String,
    pub base_rel_path: Option<String>,
    pub anns_json: Option<String>,
    pub crop_json: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DayGroup {
    pub day: String,
    pub count: u64,
    pub bytes: u64,
}

/// 自动识别到的一个可见窗口（坐标已换算到冻结帧左上角，物理像素）
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DetectedWindow {
    pub title: String,
    pub app_name: String,
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
    pub z: i32,
    pub focused: bool,
}

/// 一次抓屏结果：冻结帧 + 显示器原生几何（mac 为点、Windows 为物理像素）+ DPI 缩放
struct GrabbedMonitor {
    img: RgbaImage,
    x: i32,
    y: i32,
    width: u32,
    height: u32,
    dpi_x: f32,
    dpi_y: f32,
}

/// 一次完整抓帧：图像 + 覆盖层几何 + 自动识别窗口列表
struct PreparedFrame {
    img: RgbaImage,
    w: u32,
    h: u32,
    mon_x: i32,
    mon_y: i32,
    mon_w: u32,
    mon_h: u32,
    dpi_x: f32,
    dpi_y: f32,
    display_w: f64,
    display_h: f64,
    dx: i32,
    dy: i32,
    dw: u32,
    dh: u32,
    windows: Vec<DetectedWindow>,
}

/// 冻结帧 → 显示器局部物理坐标的换算参数
#[derive(Debug, Clone, Copy)]
struct FrameTransform {
    mon_x: i32,
    mon_y: i32,
    sx: f64,
    sy: f64,
    frame_w: u32,
    frame_h: u32,
}

/// 一次选区截图会话：冻结帧仅在内存中暂存，确认时按矩形裁剪
struct OverlaySession {
    img: RgbaImage,
    created_at: i64,
}

/// 新入库截图的构造参数（capture / import / commit 共用）
struct NewShot {
    png: Vec<u8>,
    w: u32,
    h: u32,
    name: Option<String>,
    source: &'static str,
    anns_json: Option<String>,
    crop_json: Option<String>,
}

pub struct ScreenshotModule {
    db: Arc<KernelDb>,
    dir: PathBuf,
    sessions: Arc<Mutex<HashMap<String, OverlaySession>>>,
}

impl ScreenshotModule {
    pub fn new(db: Arc<KernelDb>, _bus: Arc<EventBus>, dir: PathBuf) -> Self {
        Self {
            db,
            dir,
            sessions: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    fn wrap(
        &self,
        name: &'static str,
        f: impl Fn(&Self, Value) -> Result<Value, KernelError> + Send + Sync + 'static,
    ) -> CommandEntry {
        let db = self.db.clone();
        let dir = self.dir.clone();
        let sessions = self.sessions.clone();
        CommandEntry {
            name: name.into(),
            handler: Arc::new(move |args| {
                f(
                    &Self {
                        db: db.clone(),
                        dir: dir.clone(),
                        sessions: sessions.clone(),
                    },
                    args,
                )
            }),
        }
    }

    fn now_ms() -> i64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis() as i64
    }

    fn today() -> String {
        Local::now().format("%Y-%m-%d").to_string()
    }

    fn new_id() -> String {
        // 同一毫秒内连续入库（测试 / 快速另存）也要唯一：时间戳 + 进程内自增序号
        static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let n = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        format!("{:x}{:x}{:x}", Self::now_ms(), std::process::id(), n)
    }

    /// 保存 PNG 到 `dir/<day>/<name>`，返回相对路径与绝对路径
    fn write_png_named(&self, day: &str, filename: &str, png: &[u8]) -> Result<(String, PathBuf), KernelError> {
        let day_dir = self.dir.join(day);
        std::fs::create_dir_all(&day_dir)
            .map_err(|e| KernelError::Module(format!("创建截图目录失败: {e}")))?;
        let rel = format!("{day}/{filename}");
        let abs = day_dir.join(filename);
        std::fs::write(&abs, png)
            .map_err(|e| KernelError::Module(format!("写入截图失败: {e}")))?;
        Ok((rel, abs))
    }

    fn write_png(&self, day: &str, id: &str, png: &[u8]) -> Result<(String, PathBuf), KernelError> {
        self.write_png_named(day, &format!("{id}.png"), png)
    }

    /// 只接受本模块生成的 `<day>/<id>.png` 或 `<day>/<id>.base.png`，防止 DB 被外部篡改后路径穿越
    fn checked_rel(&self, item: &ShotItem, rel: &str) -> Result<PathBuf, KernelError> {
        let valid_day = item.day.len() == 10
            && item.day.as_bytes()[4] == b'-'
            && item.day.as_bytes()[7] == b'-'
            && item.day.bytes().enumerate().all(|(i, b)| i == 4 || i == 7 || b.is_ascii_digit());
        let valid_id = !item.id.is_empty() && item.id.bytes().all(|b| b.is_ascii_hexdigit());
        let is_export = rel == format!("{}/{}.png", item.day, item.id);
        let is_base = rel == format!("{}/{}.base.png", item.day, item.id);
        if !valid_day || !valid_id || !(is_export || is_base) {
            return Err(KernelError::Module("截图记录路径异常，已拒绝访问".into()));
        }
        Ok(self.dir.join(rel))
    }

    fn normalized_path(&self, rel: &str) -> String {
        self.dir.join(rel).to_string_lossy().to_string()
    }

    /// 把 xcap 抓到的 RGBA 图像编码为 PNG 字节。
    /// Fast 压缩 + Adaptive 过滤 + 直接写 raw 像素：既不 clone 整张图，又把冻结帧体积
    /// 控制在合理范围（NoFilter 会让真实桌面截图体积暴涨数倍，WebView2 解码/上传 GPU
    /// 纹理变慢，覆盖层交互明显卡顿）。
    /// 冻结帧临时文件用 JPEG（只给覆盖层显示，不落库）：4K 下编码/写盘/解码都比 PNG 快一个量级
    fn encode_jpeg(img: &RgbaImage) -> Result<Vec<u8>, KernelError> {
        use image::codecs::jpeg::JpegEncoder;
        use image::{DynamicImage, ExtendedColorType};
        let mut buf = Vec::new();
        let rgb = DynamicImage::ImageRgba8(img.clone()).to_rgb8();
        let mut enc = JpegEncoder::new_with_quality(&mut buf, 90);
        enc.encode(
            rgb.as_raw(),
            rgb.width(),
            rgb.height(),
            ExtendedColorType::Rgb8,
        )
        .map_err(|e| KernelError::Module(format!("JPEG 编码失败: {e}")))?;
        Ok(buf)
    }

    fn encode_png(img: &RgbaImage) -> Result<Vec<u8>, KernelError> {
        use xcap::image::codecs::png::{CompressionType, FilterType, PngEncoder};
        use xcap::image::{ImageEncoder, ExtendedColorType};
        let mut buf = std::io::Cursor::new(Vec::new());
        let encoder = PngEncoder::new_with_quality(&mut buf, CompressionType::Fast, FilterType::Adaptive);
        encoder
            .write_image(img.as_raw(), img.width(), img.height(), ExtendedColorType::Rgba8)
            .map_err(|e| KernelError::Module(format!("PNG 编码失败: {e}")))?;
        Ok(buf.into_inner())
    }

    /// 解析前端 dataUrl（支持 data:image/png;base64,... 或纯 base64），统一重编码为合法 PNG 并读出尺寸
    fn decode_png(data_url: &str) -> Result<(Vec<u8>, u32, u32), KernelError> {
        let b64 = match data_url.split_once(',') {
            Some((head, rest)) if head.starts_with("data:image/") => rest,
            Some((_, rest)) if !data_url.starts_with("data:") => rest,
            _ => data_url,
        };
        let raw = B64
            .decode(b64.trim())
            .map_err(|e| KernelError::Module(format!("图片 Base64 解码失败: {e}")))?;
        let decoded = xcap::image::load_from_memory(&raw)
            .map_err(|e| KernelError::Module(format!("图片解析失败（请提供 PNG/JPEG/WebP）: {e}")))?;
        let (w, h) = (decoded.width(), decoded.height());
        let mut buf = std::io::Cursor::new(Vec::new());
        decoded
            .write_to(&mut buf, ImageFormat::Png)
            .map_err(|e| KernelError::Module(format!("PNG 编码失败: {e}")))?;
        Ok((buf.into_inner(), w, h))
    }

    fn row_to_item(row: &rusqlite::Row<'_>) -> rusqlite::Result<ShotItem> {
        let rel: String = row.get(5)?;
        Ok(ShotItem {
            id: row.get(0)?,
            name: row.get(1)?,
            day: row.get(2)?,
            width: row.get(3)?,
            height: row.get(4)?,
            bytes: row.get::<_, i64>(6)? as u64,
            path: rel.clone(),
            rel_path: rel,
            created_at: row.get(7)?,
            updated_at: row.get(8)?,
            pinned: row.get::<_, i64>(9)? != 0,
            source: row.get(10)?,
            base_rel_path: row.get(11)?,
            anns_json: row.get(12)?,
            crop_json: row.get(13)?,
        })
    }

    const SELECT_COLS: &'static str =
        "id, name, day, width, height, rel_path, bytes, created_at, updated_at, pinned, source, base_rel_path, anns_json, crop_json";

    fn get_item(&self, id: &str) -> Result<Option<ShotItem>, KernelError> {
        self.db.with_conn(|conn| {
            let sql = format!("SELECT {} FROM shot_items WHERE id = ?1", Self::SELECT_COLS);
            conn.query_row(&sql, params![id], Self::row_to_item)
                .optional()
                .map_err(|e| KernelError::Db(e.to_string()))
        })
        .map(|opt| {
            opt.map(|mut it| {
                it.path = self.normalized_path(&it.rel_path);
                it
            })
        })
    }

    fn insert_item(&self, item: &ShotItem) -> Result<(), KernelError> {
        self.db.with_conn(|conn| {
            conn.execute(
                "INSERT INTO shot_items
                 (id, name, day, width, height, rel_path, bytes, created_at, updated_at, pinned, source, base_rel_path, anns_json, crop_json)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)",
                params![
                    item.id,
                    item.name,
                    item.day,
                    item.width as i64,
                    item.height as i64,
                    item.rel_path,
                    item.bytes as i64,
                    item.created_at,
                    item.updated_at,
                    if item.pinned { 1 } else { 0 },
                    item.source,
                    item.base_rel_path,
                    item.anns_json,
                    item.crop_json,
                ],
            )
            .map_err(|e| KernelError::Db(e.to_string()))?;
            Ok(())
        })
    }

    /// 前端数据Url → 新记录（capture / import 共用）
    fn create_from_png(&self, input: NewShot) -> Result<Value, KernelError> {
        let NewShot { png, w, h, name, source, anns_json, crop_json } = input;
        let id = Self::new_id();
        let day = Self::today();
        let (rel_path, abs) = self.write_png(&day, &id, &png)?;
        let created = Self::now_ms();
        let default_name = format!("截图 {}", Local::now().format("%H-%M-%S"));
        let item = ShotItem {
            id: id.clone(),
            name: name.unwrap_or(default_name),
            day,
            width: w,
            height: h,
            bytes: png.len() as u64,
            rel_path: rel_path.clone(),
            path: abs.to_string_lossy().to_string(),
            created_at: created,
            updated_at: created,
            pinned: false,
            source: source.into(),
            base_rel_path: Some(rel_path),
            anns_json,
            crop_json,
        };
        self.insert_item(&item)?;
        Ok(json!({ "item": item, "dataUrl": format!("data:image/png;base64,{}", B64.encode(&png)) }))
    }

    /// 将前端传入的矢量标注/裁剪框序列化为 JSON 文本列（null 视为无）
    fn json_col(args: &Value, key: &str) -> Option<String> {
        args.get(key)
            .filter(|v| !v.is_null())
            .and_then(|v| serde_json::to_string(v).ok())
    }

    /// 抓取单个显示器的原始像素：Windows 优先 WGC，失败回退带 CAPTUREBLT 的 GDI；
    /// 统一把 alpha 压成不透明，并拦截全透明/全黑未授权帧。
    fn capture_monitor_image(monitor: &xcap::Monitor) -> Result<RgbaImage, KernelError> {
        let mut img = match monitor.capture_image() {
            Ok(img) => img,
            Err(e) => {
                #[cfg(windows)]
                {
                    let (mx, my, mw, mh) = (
                        monitor.x().unwrap_or(0),
                        monitor.y().unwrap_or(0),
                        monitor.width().unwrap_or(0),
                        monitor.height().unwrap_or(0),
                    );
                    match gdi_capture_rect(mx, my, mw, mh) {
                        Ok(fallback) => {
                            eprintln!("[screenshot] WGC 抓屏失败，已回退 GDI：{e}");
                            fallback
                        }
                        Err(fb_err) => {
                            return Err(KernelError::Module(format!(
                                "截屏失败（WGC: {e}；GDI 回退: {fb_err}）"
                            )));
                        }
                    }
                }
                #[cfg(not(windows))]
                {
                    return Err(KernelError::Module(format!(
                        "截屏失败（macOS 需在「系统设置 → 隐私与安全性 → 屏幕录制」授权）: {e}"
                    )));
                }
            }
        };
        // 部分合成抓帧的 alpha 通道可能为 0：统一压成不透明，避免后续 PNG 出现透明洞。
        for px in img.pixels_mut() {
            px.0[3] = 255;
        }
        // macOS 未授予「屏幕录制」时 CGWindowListCreateImage 常返回全透明/全黑图而不报错：
        // 主动识别并给出明确指引，避免用户以为截到了一张黑图。
        if is_blank(&img) {
            return Err(KernelError::Module(
                "截屏结果为空白：请在「系统设置 → 隐私与安全性 → 屏幕录制」授权 ConsoleKit 后重启应用".into(),
            ));
        }
        Ok(img)
    }

    /// 抓取指定显示器的冻结帧，并一并返回该显示器的原生几何与 DPI 缩放。
    ///
    /// 坐标系差异（重要）：
    /// - macOS：`xcap` 的 x/y/width/height 是点（逻辑像素），capture_image 是像素（×2）；
    /// - Windows：`xcap` 的 x/y/width/height 是物理像素（dmPosition/dmPelsWidth），
    ///   `scale_factor()` 才是 DPI 缩放（125% → 1.25）。
    ///
    /// 因此窗口定位用原生几何，CSS 视口尺寸统一用 `capture 物理像素 / dpi 缩放`。
    fn grab_monitor(want_display: usize) -> Result<GrabbedMonitor, KernelError> {
        let monitors = xcap::Monitor::all()
            .map_err(|e| KernelError::Module(format!("无法枚举显示器（请检查屏幕录制权限）: {e}")))?;
        if monitors.is_empty() {
            return Err(KernelError::Module(
                "未检测到可用显示器（远程会话 / 无头环境无法截屏，可用「导入图片」）".into(),
            ));
        }
        // display=0 时优先主屏；否则按索引取
        let monitor = if want_display == 0 {
            monitors
                .iter()
                .find(|m| m.is_primary().unwrap_or(false))
                .unwrap_or(&monitors[0])
        } else {
            monitors
                .get(want_display.saturating_sub(1))
                .unwrap_or(&monitors[0])
        };
        let img = Self::capture_monitor_image(monitor)?;
        let dpi = monitor.scale_factor().unwrap_or(1.0).max(0.1);
        Ok(GrabbedMonitor {
            img,
            x: monitor.x().unwrap_or(0),
            y: monitor.y().unwrap_or(0),
            width: monitor.width().unwrap_or(0),
            height: monitor.height().unwrap_or(0),
            dpi_x: dpi,
            dpi_y: dpi,
        })
    }

    /// 抓取整个虚拟桌面（所有显示器拼成一张冻结帧），让框选与标注可以跨副屏。
    ///
    /// 坐标与像素密度：
    /// - Windows/Linux：xcap 的显示器坐标/尺寸都是物理像素 → 直接按虚拟桌面坐标 1:1 拼接；
    /// - macOS：xcap 的坐标/尺寸是逻辑点，截图是背板像素（Retina ×2）→ 以主屏 DPI 为基准
    ///   把每块屏缩放到统一像素密度后拼接，覆盖层窗口仍按逻辑点铺满整个桌面。
    fn grab_desktop() -> Result<GrabbedMonitor, KernelError> {
        let monitors = xcap::Monitor::all()
            .map_err(|e| KernelError::Module(format!("无法枚举显示器（请检查屏幕录制权限）: {e}")))?;
        if monitors.is_empty() {
            return Err(KernelError::Module(
                "未检测到可用显示器（远程会话 / 无头环境无法截屏，可用「导入图片」）".into(),
            ));
        }
        if monitors.len() == 1 {
            return Self::grab_monitor(0);
        }
        let primary = monitors
            .iter()
            .find(|m| m.is_primary().unwrap_or(false))
            .unwrap_or(&monitors[0]);
        let base_scale = primary.scale_factor().unwrap_or(1.0).max(0.1);

        let mut shots: Vec<MonitorShot> = Vec::new();
        let mut first_err: Option<KernelError> = None;
        for m in &monitors {
            let (Ok(mx), Ok(my), Ok(mw), Ok(mh)) = (m.x(), m.y(), m.width(), m.height()) else {
                continue;
            };
            if mw == 0 || mh == 0 {
                continue;
            }
            match Self::capture_monitor_image(m) {
                Ok(image) => shots.push(MonitorShot {
                    x: mx,
                    y: my,
                    width: mw,
                    height: mh,
                    image,
                }),
                Err(e) => {
                    if first_err.is_none() {
                        first_err = Some(e);
                    }
                }
            }
        }
        if shots.is_empty() {
            return Err(first_err.unwrap_or_else(|| {
                KernelError::Module("没有可截取的显示器（请检查屏幕录制权限）".into())
            }));
        }
        let min_x = shots.iter().map(|s| s.x).min().unwrap_or(0);
        let min_y = shots.iter().map(|s| s.y).min().unwrap_or(0);
        let max_x = shots
            .iter()
            .map(|s| s.x + s.width as i32)
            .max()
            .unwrap_or(min_x + 1);
        let max_y = shots
            .iter()
            .map(|s| s.y + s.height as i32)
            .max()
            .unwrap_or(min_y + 1);
        // Windows/Linux：物理坐标 1:1；macOS：逻辑点 × 主屏 DPI 得到统一像素密度
        #[cfg(target_os = "macos")]
        let frame_scale = base_scale as f64;
        #[cfg(not(target_os = "macos"))]
        let frame_scale = 1.0f64;
        let img = compose_desktop_frame(&shots, min_x, min_y, frame_scale);
        Ok(GrabbedMonitor {
            img,
            x: min_x,
            y: min_y,
            width: (max_x - min_x).max(1) as u32,
            height: (max_y - min_y).max(1) as u32,
            dpi_x: base_scale,
            dpi_y: base_scale,
        })
    }

    /// 直接抓主显示器全屏入库（兼容旧调用与真机自检；交互式截图走 prepare/commit）
    fn cmd_capture(&self, args: Value) -> Result<Value, KernelError> {
        let want_display = args.get("display").and_then(Value::as_u64).unwrap_or(0) as usize;
        let grabbed = Self::grab_monitor(want_display)?;
        let (w, h) = (grabbed.img.width(), grabbed.img.height());
        let png = Self::encode_png(&grabbed.img)?;
        self.create_from_png(NewShot { png, w, h, name: None, source: "capture", anns_json: None, crop_json: None })
    }

    /// 抓一帧冻结画面并枚举可见窗口（壳层启动覆盖层与旧 prepare 共用）
    fn capture_frame(&self, want_display: usize) -> Result<PreparedFrame, KernelError> {
        // display=0：交互式截图抓「整个虚拟桌面」（含所有副屏，支持跨屏框选）；
        // display=N：只抓第 N 块屏（兼容旧调用/定向抓屏）。
        let grabbed = if want_display == 0 {
            Self::grab_desktop()?
        } else {
            Self::grab_monitor(want_display)?
        };
        let GrabbedMonitor { img, x: mon_x, y: mon_y, width: mon_w, height: mon_h, dpi_x, dpi_y } = grabbed;
        let (w, h) = (img.width(), img.height());
        // 窗口边界 → 冻结帧物理像素：mac 窗口坐标是点（×2），Windows 窗口坐标已是物理像素（×1）
        let sx = if mon_w > 0 { w as f64 / mon_w as f64 } else { 1.0 };
        let sy = if mon_h > 0 { h as f64 / mon_h as f64 } else { 1.0 };
        let tf = FrameTransform { mon_x, mon_y, sx, sy, frame_w: w, frame_h: h };
        // 覆盖层 CSS 视口逻辑尺寸 = 冻结帧物理像素 / DPI 缩放（Win 125% → /1.25；mac Retina → /2）
        let (display_w, display_h) = logical_display_size(w, h, dpi_x, dpi_y);

        // 自动识别区域：枚举当前 on-screen 窗口，换算成冻结帧内的矩形
        let mut windows = Vec::new();
        if let Ok(all) = xcap::Window::all() {
            for win in all {
                if win.is_minimized().unwrap_or(false) {
                    continue;
                }
                let (Ok(wx), Ok(wy), Ok(ww), Ok(wh)) = (
                    win.x(),
                    win.y(),
                    win.width(),
                    win.height(),
                ) else {
                    continue;
                };
                let Some((x, y, cw, ch)) = window_to_frame(&tf, wx, wy, ww, wh) else {
                    continue;
                };
                if (cw as u64) * (ch as u64) < 400 {
                    continue;
                }
                windows.push(DetectedWindow {
                    title: win.title().unwrap_or_default(),
                    app_name: win.app_name().unwrap_or_default(),
                    x,
                    y,
                    width: cw,
                    height: ch,
                    z: normalize_window_z(win.z().unwrap_or(0)),
                    focused: win.is_focused().unwrap_or(false),
                });
            }
        }
        // 归一化为「z 值小的在上层」，前端命中时按面积小的优先
        windows.sort_by_key(|v| v.z);
        let (dx, dy, dw, dh) = (mon_x, mon_y, mon_w, mon_h);
        Ok(PreparedFrame {
            img, w, h, mon_x, mon_y, mon_w, mon_h, dpi_x, dpi_y,
            display_w, display_h, dx, dy, dw, dh, windows,
        })
    }

    fn store_session(&self, session_id: &str, img: RgbaImage) {
        let now = Self::now_ms();
        let mut map = self.sessions.lock();
        // 只淘汰超过 10 分钟的残留会话，不清空可能并发存在的其他会话
        map.retain(|_, s| now.saturating_sub(s.created_at) < 10 * 60 * 1000);
        map.insert(session_id.to_string(), OverlaySession { img, created_at: now });
    }

    fn frame_json(pf: &PreparedFrame, session_id: &str, extra: Option<(&str, Value)>) -> Value {
        let mut obj = json!({
            "sessionId": session_id,
            "width": pf.w,
            "height": pf.h,
            "monitor": { "x": pf.mon_x, "y": pf.mon_y, "width": pf.mon_w, "height": pf.mon_h, "scaleX": pf.dpi_x, "scaleY": pf.dpi_y },
            "desktop": { "x": pf.dx, "y": pf.dy, "width": pf.dw, "height": pf.dh },
            "geometry": {
                "frameWidth": pf.w,
                "frameHeight": pf.h,
                "monitorX": pf.mon_x,
                "monitorY": pf.mon_y,
                "monitorWidth": pf.mon_w,
                "monitorHeight": pf.mon_h,
                "displayWidth": pf.display_w,
                "displayHeight": pf.display_h,
                "scaleX": pf.dpi_x,
                "scaleY": pf.dpi_y,
            },
            "windows": pf.windows,
        });
        if let Some((k, v)) = extra {
            obj[k] = v;
        }
        obj
    }

    /// 第一步：抓冻结帧并枚举可见窗口，暂存会话（不入库），交给全屏覆盖层选区
    fn cmd_prepare(&self, args: Value) -> Result<Value, KernelError> {
        let want_display = args.get("display").and_then(Value::as_u64).unwrap_or(0) as usize;
        let pf = self.capture_frame(want_display)?;
        let session_id = Self::new_id();
        let data_url = format!("data:image/png;base64,{}", B64.encode(&Self::encode_png(&pf.img)?));
        let res = Self::frame_json(&pf, &session_id, Some(("dataUrl", Value::String(data_url))));
        self.store_session(&session_id, pf.img);
        Ok(res)
    }

    /// 壳层专用：抓冻结帧直接写临时 PNG 文件，不走 base64/JSON 大 payload 往返。
    /// 参数 { display?, outDir, sessionId }；返回与 prepare 相同的几何/窗口列表 + imagePath。
    fn cmd_prepare_frame(&self, args: Value) -> Result<Value, KernelError> {
        let want_display = args.get("display").and_then(Value::as_u64).unwrap_or(0) as usize;
        let out_dir = args
            .get("outDir")
            .and_then(Value::as_str)
            .ok_or_else(|| KernelError::Module("缺少 outDir".into()))?;
        let session_id = args
            .get("sessionId")
            .and_then(Value::as_str)
            .ok_or_else(|| KernelError::Module("缺少 sessionId".into()))?;
        if !session_id.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-') {
            return Err(KernelError::Module("非法的 sessionId".into()));
        }
        let t_grab = std::time::Instant::now();
        let pf = self.capture_frame(want_display)?;
        let grab_ms = t_grab.elapsed().as_millis();
        let t_enc = std::time::Instant::now();
        let encoded = Self::encode_jpeg(&pf.img)?;
        let encode_ms = t_enc.elapsed().as_millis();
        let t_write = std::time::Instant::now();
        let image_path = std::path::Path::new(out_dir).join(format!("{session_id}.jpg"));
        std::fs::write(&image_path, &encoded)
            .map_err(|e| KernelError::Module(format!("写入冻结帧失败: {e}")))?;
        let write_ms = t_write.elapsed().as_millis();
        let res = Self::frame_json(&pf, session_id, Some((
            "imagePath",
            Value::String(image_path.to_string_lossy().to_string()),
        )));
        let mut res = res;
        res["timings"] = json!({
            "grabMs": grab_ms,
            "encodeMs": encode_ms,
            "writeMs": write_ms,
            "bytes": encoded.len(),
            "width": pf.w,
            "height": pf.h,
        });
        self.store_session(session_id, pf.img);
        Ok(res)
    }

    /// 第二步：按用户在覆盖层选定的矩形裁剪冻结帧并入库；
    /// 若覆盖层内已完成标注，直接以 annotatedDataUrl 作为最终图入库（只留一条历史）。
    fn cmd_commit(&self, args: Value) -> Result<Value, KernelError> {
        let session_id = args
            .get("sessionId")
            .and_then(Value::as_str)
            .ok_or_else(|| KernelError::Module("缺少 sessionId".into()))?;
        // 仅在整条链路成功后释放会话：失败时用户仍可重试完成，不必重截
        let img = self
            .sessions
            .lock()
            .get(session_id)
            .map(|s| s.img.clone())
            .ok_or_else(|| KernelError::Module("截图会话已过期，请重新截图".into()))?;
        let anns_json = Self::json_col(&args, "annotations");
        let crop_json = Self::json_col(&args, "crop");
        let res = if let Some(data) = args.get("annotatedDataUrl").and_then(Value::as_str) {
            let (png, w, h) = Self::decode_png(data)?;
            self.create_from_png(NewShot { png, w, h, name: None, source: "capture", anns_json, crop_json })?
        } else {
            let rect = args
                .get("rect")
                .ok_or_else(|| KernelError::Module("缺少选区矩形".into()))?;
            let (x, y, w, h) = Self::parse_rect(rect, img.width(), img.height())?;
            let cropped = crop_rect(&img, x, y, w, h)?;
            let png = Self::encode_png(&cropped)?;
            self.create_from_png(NewShot { png, w, h, name: None, source: "capture", anns_json, crop_json })?
        };
        self.sessions.lock().remove(session_id);
        Ok(res)
    }

    /// 取消选区：释放会话，不产生历史记录
    fn cmd_cancel(&self, args: Value) -> Result<Value, KernelError> {
        if let Some(id) = args.get("sessionId").and_then(Value::as_str) {
            self.sessions.lock().remove(id);
        }
        Ok(json!({ "ok": true }))
    }

    fn parse_rect(rect: &Value, max_w: u32, max_h: u32) -> Result<(u32, u32, u32, u32), KernelError> {
        let num = |key: &str| -> f64 {
            rect.get(key)
                .or_else(|| match key {
                    "width" => rect.get("w"),
                    "height" => rect.get("h"),
                    _ => None,
                })
                .and_then(Value::as_f64)
                .unwrap_or(0.0)
        };
        let x = num("x").round() as i64;
        let y = num("y").round() as i64;
        let w = num("width").round() as i64;
        let h = num("height").round() as i64;
        if w <= 0 || h <= 0 {
            return Err(KernelError::Module("选区为空，请拖拽框选要截取的区域".into()));
        }
        let x0 = x.clamp(0, max_w.saturating_sub(1) as i64) as u32;
        let y0 = y.clamp(0, max_h.saturating_sub(1) as i64) as u32;
        let w0 = w.min(max_w as i64 - x0 as i64) as u32;
        let h0 = h.min(max_h as i64 - y0 as i64) as u32;
        if w0 == 0 || h0 == 0 {
            return Err(KernelError::Module("选区超出屏幕范围".into()));
        }
        Ok((x0, y0, w0, h0))
    }

    fn cmd_import(&self, args: Value) -> Result<Value, KernelError> {
        let data = args
            .get("dataUrl")
            .and_then(Value::as_str)
            .ok_or_else(|| KernelError::Module("缺少 dataUrl".into()))?;
        let name = args.get("name").and_then(Value::as_str).map(str::to_string);
        let (png, w, h) = Self::decode_png(data)?;
        self.create_from_png(NewShot { png, w, h, name, source: "import", anns_json: None, crop_json: None })
    }

    /// 从本机图片文件路径导入（系统文件选择器返回路径，统一重编码为 PNG 入库）
    fn cmd_import_file(&self, args: Value) -> Result<Value, KernelError> {
        let path = args
            .get("path")
            .and_then(Value::as_str)
            .ok_or_else(|| KernelError::Module("缺少 path".into()))?;
        let raw = std::fs::read(path)
            .map_err(|e| KernelError::Module(format!("读取图片失败: {e}")))?;
        let decoded = xcap::image::load_from_memory(&raw)
            .map_err(|e| KernelError::Module(format!("不支持的图片格式: {e}")))?;
        let (w, h) = (decoded.width(), decoded.height());
        let mut buf = std::io::Cursor::new(Vec::new());
        decoded
            .write_to(&mut buf, ImageFormat::Png)
            .map_err(|e| KernelError::Module(format!("PNG 编码失败: {e}")))?;
        let name = args
            .get("name")
            .and_then(Value::as_str)
            .map(str::to_string)
            .or_else(|| {
                PathBuf::from(path)
                    .file_stem()
                    .map(|s| s.to_string_lossy().to_string())
            });
        self.create_from_png(NewShot { png: buf.into_inner(), w, h, name, source: "import", anns_json: None, crop_json: None })
    }

    fn cmd_list(&self, args: Value) -> Result<Value, KernelError> {
        let day = args.get("day").and_then(Value::as_str);
        let items = self.db.with_conn(|conn| {
            let sql = format!("SELECT {} FROM shot_items", Self::SELECT_COLS);
            let mut stmt = conn
                .prepare(&sql)
                .map_err(|e| KernelError::Db(e.to_string()))?;
            let rows = stmt
                .query_map([], Self::row_to_item)
                .map_err(|e| KernelError::Db(e.to_string()))?;
            let mut out = Vec::new();
            for r in rows {
                let it = r.map_err(|e| KernelError::Db(e.to_string()))?;
                if day.is_none_or(|d| d == it.day) {
                    out.push(it);
                }
            }
            for it in &mut out {
                it.path = self.normalized_path(&it.rel_path);
            }
            out.sort_by_key(|a| std::cmp::Reverse(a.created_at));
            Ok::<_, KernelError>(out)
        })?;
        let total = items.len() as u64;
        let bytes: u64 = items.iter().map(|i| i.bytes).sum();
        let mut days: Vec<DayGroup> = Vec::new();
        for it in &items {
            if let Some(g) = days.iter_mut().find(|g| g.day == it.day) {
                g.count += 1;
                g.bytes += it.bytes;
            } else {
                days.push(DayGroup {
                    day: it.day.clone(),
                    count: 1,
                    bytes: it.bytes,
                });
            }
        }
        days.sort_by(|a, b| b.day.cmp(&a.day));
        Ok(json!({ "items": items, "days": days, "total": total, "bytes": bytes }))
    }

    fn cmd_get(&self, args: Value) -> Result<Value, KernelError> {
        let id = args
            .get("id")
            .and_then(Value::as_str)
            .ok_or_else(|| KernelError::Module("缺少 id".into()))?;
        let item = self
            .get_item(id)?
            .ok_or_else(|| KernelError::Module(format!("截图不存在: {id}")))?;
        let abs = self.checked_rel(&item, &item.rel_path)?;
        let png = std::fs::read(&abs)
            .map_err(|e| KernelError::Module(format!("读取截图文件失败: {e}")))?;
        let base_rel = item.base_rel_path.as_deref().unwrap_or(&item.rel_path);
        let base_png = if base_rel == item.rel_path {
            png.clone()
        } else {
            let base_abs = self.checked_rel(&item, base_rel)?;
            std::fs::read(&base_abs)
                .map_err(|e| KernelError::Module(format!("读取底图失败: {e}")))?
        };
        let parse_col = |s: &Option<String>| -> Value {
            s.as_deref()
                .and_then(|v| serde_json::from_str(v).ok())
                .unwrap_or(Value::Null)
        };
        let annotations = parse_col(&item.anns_json);
        let crop = parse_col(&item.crop_json);
        Ok(json!({
            "item": item,
            "dataUrl": format!("data:image/png;base64,{}", B64.encode(&png)),
            "baseDataUrl": format!("data:image/png;base64,{}", B64.encode(&base_png)),
            "annotations": annotations,
            "crop": crop,
        }))
    }

    fn cmd_save(&self, args: Value) -> Result<Value, KernelError> {
        let id = args
            .get("id")
            .and_then(Value::as_str)
            .ok_or_else(|| KernelError::Module("缺少 id".into()))?;
        let data = args
            .get("dataUrl")
            .and_then(Value::as_str)
            .ok_or_else(|| KernelError::Module("缺少 dataUrl".into()))?;
        let item = self
            .get_item(id)?
            .ok_or_else(|| KernelError::Module(format!("截图不存在: {id}")))?;
        let (png, w, h) = Self::decode_png(data)?;
        let export_abs = self.checked_rel(&item, &item.rel_path)?;
        // 首次保存时把当前图固化为不可变底图，此后每次编辑都基于原图 + 矢量标注
        let base_rel = match item.base_rel_path.as_deref() {
            Some(rel) => {
                self.checked_rel(&item, rel)?;
                rel.to_string()
            }
            None => {
                let base_rel = format!("{}/{}.base.png", item.day, item.id);
                let original = std::fs::read(&export_abs)
                    .map_err(|e| KernelError::Module(format!("读取原始截图失败: {e}")))?;
                self.write_png_named(&item.day, &format!("{}.base.png", item.id), &original)?;
                base_rel
            }
        };
        let name = args
            .get("name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(&item.name)
            .to_string();
        // 先写临时文件，DB 成功后再原子替换，避免 DB 失败造成内容与元数据不一致
        let tmp_name = format!("{}.png.tmp", item.id);
        let (_, tmp_abs) = self.write_png_named(&item.day, &tmp_name, &png)?;
        let now = Self::now_ms();
        let anns_json = Self::json_col(&args, "annotations");
        let crop_json = Self::json_col(&args, "crop");
        let db_res = self.db.with_conn(|conn| {
            conn.execute(
                "UPDATE shot_items SET name = ?2, width = ?3, height = ?4, bytes = ?5, updated_at = ?6, base_rel_path = ?7, anns_json = ?8, crop_json = ?9 WHERE id = ?1",
                params![id, name, w as i64, h as i64, png.len() as i64, now, base_rel, anns_json, crop_json],
            )
            .map_err(|e| KernelError::Db(e.to_string()))?;
            Ok(())
        });
        if let Err(e) = db_res {
            let _ = std::fs::remove_file(&tmp_abs);
            return Err(e);
        }
        if let Err(e) = std::fs::rename(&tmp_abs, &export_abs) {
            let _ = std::fs::remove_file(&tmp_abs);
            return Err(KernelError::Module(format!("替换截图文件失败: {e}")));
        }
        let updated = self
            .get_item(id)?
            .ok_or_else(|| KernelError::Module("更新后未找到截图".into()))?;
        Ok(json!({ "item": updated }))
    }

    fn cmd_rename(&self, args: Value) -> Result<Value, KernelError> {
        let id = args
            .get("id")
            .and_then(Value::as_str)
            .ok_or_else(|| KernelError::Module("缺少 id".into()))?;
        let name = args
            .get("name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| KernelError::Module("名称不能为空".into()))?;
        self.db.with_conn(|conn| {
            conn.execute(
                "UPDATE shot_items SET name = ?2, updated_at = ?3 WHERE id = ?1",
                params![id, name, Self::now_ms()],
            )
            .map_err(|e| KernelError::Db(e.to_string()))?;
            Ok(())
        })?;
        let item = self
            .get_item(id)?
            .ok_or_else(|| KernelError::Module(format!("截图不存在: {id}")))?;
        Ok(json!({ "item": item }))
    }

    fn cmd_pin_state(&self, args: Value) -> Result<Value, KernelError> {
        let id = args
            .get("id")
            .and_then(Value::as_str)
            .ok_or_else(|| KernelError::Module("缺少 id".into()))?;
        let pinned = args.get("pinned").and_then(Value::as_bool).unwrap_or(true);
        self.db.with_conn(|conn| {
            conn.execute(
                "UPDATE shot_items SET pinned = ?2 WHERE id = ?1",
                params![id, if pinned { 1 } else { 0 }],
            )
            .map_err(|e| KernelError::Db(e.to_string()))?;
            Ok(())
        })?;
        let item = self
            .get_item(id)?
            .ok_or_else(|| KernelError::Module(format!("截图不存在: {id}")))?;
        Ok(json!({ "item": item }))
    }

    fn cmd_delete(&self, args: Value) -> Result<Value, KernelError> {
        let id = args
            .get("id")
            .and_then(Value::as_str)
            .ok_or_else(|| KernelError::Module("缺少 id".into()))?;
        let item = self
            .get_item(id)?
            .ok_or_else(|| KernelError::Module(format!("截图不存在: {id}")))?;
        let export_abs = self.checked_rel(&item, &item.rel_path)?;
        let base_abs = item
            .base_rel_path
            .as_deref()
            .map(|rel| self.checked_rel(&item, rel))
            .transpose()?;
        // 先删文件再删 DB，失败即保留记录以便重试，避免产生孤儿 PNG
        if export_abs.exists() {
            std::fs::remove_file(&export_abs)
                .map_err(|e| KernelError::Module(format!("删除截图文件失败: {e}")))?;
        }
        if let Some(abs) = base_abs {
            if abs != export_abs && abs.exists() {
                std::fs::remove_file(&abs)
                    .map_err(|e| KernelError::Module(format!("删除底图文件失败: {e}")))?;
            }
        }
        self.db.with_conn(|conn| {
            conn.execute("DELETE FROM shot_items WHERE id = ?1", params![id])
                .map_err(|e| KernelError::Db(e.to_string()))?;
            Ok(())
        })?;
        // 清掉可能空掉的日期目录
        if let Some(parent) = export_abs.parent() {
            if let Ok(mut entries) = std::fs::read_dir(parent) {
                if entries.next().is_none() {
                    let _ = std::fs::remove_dir(parent);
                }
            }
        }
        Ok(json!({ "id": id }))
    }

    fn cmd_dir(&self, _args: Value) -> Result<Value, KernelError> {
        Ok(json!({ "dir": self.dir.to_string_lossy().to_string() }))
    }
}

impl DomainModule for ScreenshotModule {
    fn id(&self) -> DomainId {
        DomainId::Screenshot
    }

    fn migrate(&self, db: &KernelDb) -> Result<(), KernelError> {
        for (version, sql) in MIGRATIONS {
            db.migrate("screenshot", *version, sql)?;
        }
        std::fs::create_dir_all(&self.dir)
            .map_err(|e| KernelError::Module(format!("创建截图根目录失败: {e}")))?;
        Ok(())
    }

    fn commands(&self) -> Vec<CommandEntry> {
        vec![
            self.wrap("capture", Self::cmd_capture),
            self.wrap("prepare", Self::cmd_prepare),
            self.wrap("prepare_frame", Self::cmd_prepare_frame),
            self.wrap("commit", Self::cmd_commit),
            self.wrap("cancel", Self::cmd_cancel),
            self.wrap("import", Self::cmd_import),
            self.wrap("import_file", Self::cmd_import_file),
            self.wrap("list", Self::cmd_list),
            self.wrap("get", Self::cmd_get),
            self.wrap("save", Self::cmd_save),
            self.wrap("rename", Self::cmd_rename),
            self.wrap("pin_state", Self::cmd_pin_state),
            self.wrap("delete", Self::cmd_delete),
            self.wrap("dir", Self::cmd_dir),
        ]
    }

    fn palette(&self, query: &str) -> Vec<PaletteItem> {
        let q = query.trim().to_lowercase();
        let items = self
            .db
            .with_conn(|conn| {
                let mut stmt = conn
                    .prepare("SELECT id, name, day FROM shot_items ORDER BY created_at DESC LIMIT 60")
                    .map_err(|e| KernelError::Db(e.to_string()))?;
                let rows = stmt
                    .query_map([], |r| {
                        Ok((
                            r.get::<_, String>(0)?,
                            r.get::<_, String>(1)?,
                            r.get::<_, String>(2)?,
                        ))
                    })
                    .map_err(|e| KernelError::Db(e.to_string()))?;
                let mut out = Vec::new();
                for r in rows.flatten() {
                    if q.is_empty() || r.1.to_lowercase().contains(&q) || r.2.contains(&q) {
                        out.push(r);
                        if out.len() >= 6 {
                            break;
                        }
                    }
                }
                Ok::<_, KernelError>(out)
            })
            .unwrap_or_default();
        let mut out = Vec::new();
        if q.is_empty() || "截图screenshot新建".contains(&q) {
            out.push(PaletteItem {
                id: "screenshot:new".into(),
                kind: "action".into(),
                title: "新建截图".into(),
                subtitle: Some("冻结画面 → 框选区域 → 原地标注 → 保存并归档".into()),
            });
        }
        for (id, name, day) in items {
            out.push(PaletteItem {
                id: format!("screenshot:{id}"),
                kind: "entity".into(),
                title: name,
                subtitle: Some(day),
            });
        }
        out
    }

    fn stats(&self, db: &KernelDb) -> Result<DomainStats, KernelError> {
        let count = db.with_conn(|conn| {
            conn.query_row("SELECT COUNT(*) FROM shot_items", [], |r| r.get::<_, u64>(0))
                .map_err(|e| KernelError::Db(e.to_string()))
        })?;
        Ok(DomainStats {
            count,
            status: "idle".into(),
        })
    }
}

/// 一块显示器的截图及其在虚拟桌面原生坐标系里的包围盒
struct MonitorShot {
    x: i32,
    y: i32,
    width: u32,
    height: u32,
    image: RgbaImage,
}

/// 把多块显示器截图按虚拟桌面坐标拼成一张冻结帧（纯函数，便于单测）。
///
/// - `min_x / min_y`：虚拟桌面联合包围盒原点（可为负，副屏在主屏左边/上边）；
/// - `frame_scale`：原生坐标 → 冻结帧像素的倍率（Windows/Linux 为 1，macOS 为逻辑点 × 主屏 DPI）。
///
/// 显示器与显示器之间若存在虚拟空隙（非矩形排布），空隙填深色底。
fn compose_desktop_frame(
    shots: &[MonitorShot],
    min_x: i32,
    min_y: i32,
    frame_scale: f64,
) -> RgbaImage {
    let max_x = shots
        .iter()
        .map(|s| s.x + s.width as i32)
        .max()
        .unwrap_or(min_x + 1);
    let max_y = shots
        .iter()
        .map(|s| s.y + s.height as i32)
        .max()
        .unwrap_or(min_y + 1);
    let frame_w = (((max_x - min_x) as f64) * frame_scale).round().max(1.0) as u32;
    let frame_h = (((max_y - min_y) as f64) * frame_scale).round().max(1.0) as u32;
    let mut canvas = RgbaImage::from_pixel(frame_w, frame_h, xcap::image::Rgba([18, 18, 22, 255]));
    for s in shots {
        let x0 = (((s.x - min_x) as f64) * frame_scale).round() as i64;
        let y0 = (((s.y - min_y) as f64) * frame_scale).round() as i64;
        let x1 = (((s.x + s.width as i32 - min_x) as f64) * frame_scale).round() as i64;
        let y1 = (((s.y + s.height as i32 - min_y) as f64) * frame_scale).round() as i64;
        let tw = (x1 - x0).max(1) as u32;
        let th = (y1 - y0).max(1) as u32;
        let resized;
        let src: &RgbaImage = if s.image.dimensions() == (tw, th) {
            &s.image
        } else {
            resized = xcap::image::imageops::resize(
                &s.image,
                tw,
                th,
                xcap::image::imageops::FilterType::Triangle,
            );
            &resized
        };
        for dy in 0..th {
            let fy = y0 + dy as i64;
            if fy < 0 || fy >= frame_h as i64 {
                continue;
            }
            for dx in 0..tw {
                let fx = x0 + dx as i64;
                if fx < 0 || fx >= frame_w as i64 {
                    continue;
                }
                canvas.put_pixel(fx as u32, fy as u32, *src.get_pixel(dx, dy));
            }
        }
    }
    canvas
}

/// 把 xcap 的窗口全局坐标换算到目标显示器冻结帧内（物理像素），并裁掉显示器外部分
fn window_to_frame(
    tf: &FrameTransform,
    win_x: i32,
    win_y: i32,
    win_w: u32,
    win_h: u32,
) -> Option<(i32, i32, u32, u32)> {
    let x0 = ((win_x - tf.mon_x) as f64 * tf.sx).round() as i64;
    let y0 = ((win_y - tf.mon_y) as f64 * tf.sy).round() as i64;
    let x1 = x0 + (win_w as f64 * tf.sx).round() as i64;
    let y1 = y0 + (win_h as f64 * tf.sy).round() as i64;
    let cx0 = x0.max(0).min(tf.frame_w as i64);
    let cy0 = y0.max(0).min(tf.frame_h as i64);
    let cx1 = x1.max(0).min(tf.frame_w as i64);
    let cy1 = y1.max(0).min(tf.frame_h as i64);
    if cx1 <= cx0 || cy1 <= cy0 {
        return None;
    }
    Some((cx0 as i32, cy0 as i32, (cx1 - cx0) as u32, (cy1 - cy0) as u32))
}

/// 从冻结帧中按物理像素矩形裁剪
fn crop_rect(img: &RgbaImage, x: u32, y: u32, w: u32, h: u32) -> Result<RgbaImage, KernelError> {
    if x.saturating_add(w) > img.width() || y.saturating_add(h) > img.height() {
        return Err(KernelError::Module("选区超出截图范围".into()));
    }
    Ok(RgbaImage::from_fn(w, h, |dx, dy| *img.get_pixel(x + dx, y + dy)))
}

/// 冻结帧物理尺寸 → 覆盖层 CSS 视口逻辑尺寸。
/// Windows 125%/150% 缩放下 xcap 抓到的仍是物理像素，必须除以 DPI 缩放；
/// macOS Retina 下同样除以 2 得到点尺寸，这样窗口创建与页面布局使用同一坐标系。
fn logical_display_size(frame_w: u32, frame_h: u32, dpi_x: f32, dpi_y: f32) -> (f64, f64) {
    let sx = if dpi_x > 0.1 { dpi_x as f64 } else { 1.0 };
    let sy = if dpi_y > 0.1 { dpi_y as f64 } else { 1.0 };
    (frame_w as f64 / sx, frame_h as f64 / sy)
}

/// 把各平台窗口 z 序归一化为「值越小越靠上层」：
/// Windows `EnumWindows` 自顶向下，z 越大越靠上；macOS `CGWindowList` z 越小越靠上。
#[cfg(target_os = "windows")]
fn normalize_window_z(z: i32) -> i32 {
    i32::MAX.saturating_sub(z)
}

#[cfg(not(target_os = "windows"))]
fn normalize_window_z(z: i32) -> i32 {
    z
}

/// Windows GDI 回退抓屏：必须带 `CAPTUREBLT`，否则分层窗口（WS_EX_LAYERED）不会进入位图。
/// 仅在 WGC 不可用时使用；正常路径是上面的 WGC。
#[cfg(windows)]
fn gdi_capture_rect(x: i32, y: i32, w: u32, h: u32) -> Result<RgbaImage, String> {
    use windows::Win32::Graphics::Gdi::{
        BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, DeleteDC, DeleteObject, GetDC, GetDIBits,
        ReleaseDC, SelectObject, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, CAPTUREBLT, DIB_RGB_COLORS,
        ROP_CODE, SRCCOPY,
    };
    if w == 0 || h == 0 {
        return Err("显示器尺寸为 0".into());
    }
    let (wi, hi) = (w as i32, h as i32);
    unsafe {
        let screen = GetDC(None);
        let mem = CreateCompatibleDC(Some(screen));
        let bmp = CreateCompatibleBitmap(screen, wi, hi);
        let old = SelectObject(mem, bmp.into());
        let blt = BitBlt(
            mem,
            0,
            0,
            wi,
            hi,
            Some(screen),
            x,
            y,
            ROP_CODE(SRCCOPY.0 | CAPTUREBLT.0),
        );
        let result = match blt {
            Ok(()) => {
                let mut bi = BITMAPINFO {
                    bmiHeader: BITMAPINFOHEADER {
                        biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                        biWidth: wi,
                        biHeight: -hi,
                        biPlanes: 1,
                        biBitCount: 32,
                        biSizeImage: w * h * 4,
                        biCompression: BI_RGB.0,
                        ..Default::default()
                    },
                    ..Default::default()
                };
                let mut buf = vec![0u8; (w * h * 4) as usize];
                let lines = GetDIBits(
                    mem,
                    bmp,
                    0,
                    h,
                    Some(buf.as_mut_ptr().cast()),
                    &mut bi,
                    DIB_RGB_COLORS,
                );
                if lines == 0 {
                    Err("GetDIBits 失败".to_string())
                } else {
                    for px in buf.as_chunks_mut::<4>().0 {
                        px.swap(0, 2);
                        px[3] = 255;
                    }
                    RgbaImage::from_raw(w, h, buf).ok_or_else(|| "RgbaImage 构造失败".to_string())
                }
            }
            Err(e) => Err(format!("BitBlt 失败: {e}")),
        };
        SelectObject(mem, old);
        let _ = DeleteObject(bmp.into());
        let _ = DeleteDC(mem);
        ReleaseDC(None, screen);
        result
    }
}

fn is_blank(img: &RgbaImage) -> bool {
    // 未授权时 xcap 返回全透明 / 全零；纯黑但不透明的壁纸、屏保是合法画面，不可误报。
    let mut has_opaque = false;
    let mut has_rgb = false;
    for (i, p) in img.pixels().enumerate() {
        if i % 16 != 0 {
            continue;
        }
        if p[3] > 0 {
            has_opaque = true;
        }
        if p[0] != 0 || p[1] != 0 || p[2] != 0 {
            has_rgb = true;
        }
        if has_opaque && has_rgb {
            return false;
        }
    }
    !(has_opaque || has_rgb)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_png(w: u32, h: u32) -> Vec<u8> {
        let img = RgbaImage::from_pixel(w, h, xcap::image::Rgba([74, 91, 212, 255]));
        let mut buf = std::io::Cursor::new(Vec::new());
        xcap::image::DynamicImage::ImageRgba8(img)
            .write_to(&mut buf, ImageFormat::Png)
            .unwrap();
        buf.into_inner()
    }

    #[test]
    fn create_list_save_rename_delete() {
        let dir = std::env::temp_dir().join(format!("ck-shot-test-{}", ScreenshotModule::now_ms()));
        let db = Arc::new(KernelDb::open_in_memory().unwrap());
        let m = ScreenshotModule::new(db.clone(), Arc::new(EventBus::new()), dir.clone());
        m.migrate(&db).unwrap();

        let png = sample_png(16, 12);
        let data_url = format!("data:image/png;base64,{}", B64.encode(&png));
        let created = m.cmd_import(json!({ "dataUrl": data_url, "name": "测试图" })).unwrap();
        let id = created["item"]["id"].as_str().unwrap().to_string();
        assert_eq!(created["item"]["width"], 16);
        assert_eq!(created["item"]["height"], 12);
        assert_eq!(created["item"]["name"], "测试图");
        assert!(dir.join(created["item"]["relPath"].as_str().unwrap()).exists());

        let listed = m.cmd_list(json!({})).unwrap();
        assert_eq!(listed["total"], 1);
        assert_eq!(listed["days"][0]["day"], ScreenshotModule::today());

        // 保存编辑结果（改尺寸），覆盖原文件而不是新增记录
        let png2 = sample_png(32, 24);
        let edited = m.cmd_save(json!({ "id": id, "dataUrl": format!("data:image/png;base64,{}", B64.encode(&png2)) })).unwrap();
        assert_eq!(edited["item"]["width"], 32);
        assert_eq!(edited["item"]["height"], 24);
        assert_eq!(m.cmd_list(json!({})).unwrap()["total"], 1);

        let renamed = m.cmd_rename(json!({ "id": id, "name": "标注完成" })).unwrap();
        assert_eq!(renamed["item"]["name"], "标注完成");
        let got = m.cmd_get(json!({ "id": id })).unwrap();
        assert!(got["dataUrl"].as_str().unwrap().starts_with("data:image/png;base64,"));

        let pinned = m.cmd_pin_state(json!({ "id": id, "pinned": true })).unwrap();
        assert_eq!(pinned["item"]["pinned"], true);

        m.cmd_delete(json!({ "id": id })).unwrap();
        assert_eq!(m.cmd_list(json!({})).unwrap()["total"], 0);
        assert!(m.get_item(&id).unwrap().is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn window_to_frame_scales_and_clips_to_monitor() {
        // 2x Retina 主屏，窗口部分超出右边界
        let retina = FrameTransform { mon_x: 0, mon_y: 0, sx: 2.0, sy: 2.0, frame_w: 2000, frame_h: 1200 };
        assert_eq!(window_to_frame(&retina, 100, 50, 450, 300), Some((200, 100, 900, 600)));
        assert_eq!(window_to_frame(&retina, 900, 50, 450, 300), Some((1800, 100, 200, 600)));
        // 副屏在左侧，窗口完全不在该屏
        let left = FrameTransform { mon_x: -1920, mon_y: 0, sx: 1.0, sy: 1.0, frame_w: 1920, frame_h: 1080 };
        assert_eq!(window_to_frame(&left, 100, 100, 300, 200), None);
        // 副屏在右侧，窗口坐标换算正确
        let right = FrameTransform { mon_x: 1920, mon_y: 0, sx: 1.0, sy: 1.0, frame_w: 1920, frame_h: 1080 };
        assert_eq!(window_to_frame(&right, 2000, 40, 300, 200), Some((80, 40, 300, 200)));
    }

    #[test]
    fn compose_desktop_frame_handles_negative_coords_and_mixed_scale() {
        use xcap::image::Rgba;
        // 左副屏 (-800,0) 800x600，主屏 (0,0) 1000x700（2x Retina 抓出 2000x1400 像素）
        let left = RgbaImage::from_pixel(800, 600, Rgba([255, 0, 0, 255]));
        let main = RgbaImage::from_pixel(2000, 1400, Rgba([0, 255, 0, 255]));
        let shots = vec![
            MonitorShot { x: -800, y: 0, width: 800, height: 600, image: left },
            MonitorShot { x: 0, y: 0, width: 1000, height: 700, image: main },
        ];
        let frame = compose_desktop_frame(&shots, -800, 0, 2.0);
        assert_eq!((frame.width(), frame.height()), (3600, 1400), "虚拟桌面 1800×700 逻辑点 ×2");
        let p_left = frame.get_pixel(10, 10).0;
        assert_eq!(p_left[0], 255, "左副屏（放大到 2x）内容应在最左侧");
        assert_eq!(p_left[1], 0);
        let p_main = frame.get_pixel(2000, 10).0;
        assert_eq!(p_main[1], 255, "主屏内容应从 x = 1600 开始拼接");
        assert_eq!(p_main[0], 0);

        // Windows 物理像素 1:1 拼接：左副屏 1920x1080 + 右主屏 2560x1440
        let a = RgbaImage::from_pixel(1920, 1080, Rgba([1, 2, 3, 255]));
        let b = RgbaImage::from_pixel(2560, 1440, Rgba([4, 5, 6, 255]));
        let shots2 = vec![
            MonitorShot { x: -1920, y: 0, width: 1920, height: 1080, image: a },
            MonitorShot { x: 0, y: 0, width: 2560, height: 1440, image: b },
        ];
        let f2 = compose_desktop_frame(&shots2, -1920, 0, 1.0);
        assert_eq!((f2.width(), f2.height()), (4480, 1440));
        assert_eq!(f2.get_pixel(0, 1079).0, [1, 2, 3, 255]);
        assert_eq!(f2.get_pixel(3000, 1400).0, [4, 5, 6, 255]);
    }

    #[test]
    fn commit_crops_and_cancels_session() {
        let dir = std::env::temp_dir().join(format!("ck-shot-rect-{}", ScreenshotModule::now_ms()));
        let db = Arc::new(KernelDb::open_in_memory().unwrap());
        let m = ScreenshotModule::new(db.clone(), Arc::new(EventBus::new()), dir.clone());
        m.migrate(&db).unwrap();

        // 造一张 40x30 的渐变冻结帧，模拟 prepare 留下的会话
        let img = RgbaImage::from_fn(40, 30, |x, y| {
            xcap::image::Rgba([(x * 5) as u8, (y * 7) as u8, 120, 255])
        });
        m.sessions.lock().insert("s1".into(), OverlaySession { img, created_at: ScreenshotModule::now_ms() });
        let res = m
            .cmd_commit(json!({ "sessionId": "s1", "rect": { "x": 5, "y": 5, "width": 20, "height": 15 } }))
            .unwrap();
        assert_eq!(res["item"]["width"], 20);
        assert_eq!(res["item"]["height"], 15);
        assert_eq!(res["item"]["source"], "capture");
        assert!(dir.join(res["item"]["relPath"].as_str().unwrap()).exists());
        assert!(m.sessions.lock().is_empty());
        // 同一会话不可重复提交
        assert!(m.cmd_commit(json!({ "sessionId": "s1", "rect": { "x": 0, "y": 0, "width": 1, "height": 1 } })).is_err());

        m.sessions.lock().insert("s2".into(), OverlaySession {
            img: RgbaImage::from_pixel(8, 8, xcap::image::Rgba([1, 2, 3, 255])),
            created_at: ScreenshotModule::now_ms(),
        });
        m.cmd_cancel(json!({ "sessionId": "s2" })).unwrap();
        assert!(m.sessions.lock().is_empty());
        assert_eq!(m.cmd_list(json!({})).unwrap()["total"], 1);

        // 覆盖层内完成标注后直接提交最终 PNG，只产生一条历史且尺寸以标注图为准
        m.sessions.lock().insert("s3".into(), OverlaySession {
            img: RgbaImage::from_pixel(40, 30, xcap::image::Rgba([9, 9, 9, 255])),
            created_at: ScreenshotModule::now_ms(),
        });
        let annotated = sample_png(17, 11);
        let res3 = m.cmd_commit(json!({
            "sessionId": "s3",
            "rect": { "x": 0, "y": 0, "width": 40, "height": 30 },
            "annotatedDataUrl": format!("data:image/png;base64,{}", B64.encode(&annotated)),
        })).unwrap();
        assert_eq!(res3["item"]["width"], 17);
        assert_eq!(res3["item"]["height"], 11);
        assert_eq!(m.cmd_list(json!({})).unwrap()["total"], 2);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn parse_rect_clamps_bounds() {
        assert_eq!(ScreenshotModule::parse_rect(&json!({"x": -5, "y": 2, "width": 100, "height": 20}), 40, 30).unwrap(), (0, 2, 40, 20));
        assert_eq!(ScreenshotModule::parse_rect(&json!({"x": 35, "y": 25, "w": 50, "h": 50}), 40, 30).unwrap(), (35, 25, 5, 5));
        assert!(ScreenshotModule::parse_rect(&json!({"x": 0, "y": 0, "width": 0, "height": 10}), 40, 30).is_err());
    }

    #[test]
    fn logical_display_size_handles_hidpi() {
        // Windows 150%：2560x1440 物理 → 1706.67x960 逻辑
        let (w, h) = logical_display_size(2560, 1440, 1.5, 1.5);
        assert!((w - 1706.6667).abs() < 0.01);
        assert!((h - 960.0).abs() < 0.01);
        // macOS Retina 2x：3024x1964 物理 → 1512x982 点
        assert_eq!(logical_display_size(3024, 1964, 2.0, 2.0), (1512.0, 982.0));
        // Windows 100%：原样
        assert_eq!(logical_display_size(1920, 1080, 1.0, 1.0), (1920.0, 1080.0));
    }

    #[test]
    fn blank_capture_is_detected() {
        // 未授权截屏：整帧全透明 / 全零
        assert!(is_blank(&RgbaImage::from_pixel(64, 64, xcap::image::Rgba([0, 0, 0, 0]))));
        // 纯黑但不透明是合法壁纸 / 屏保，不应误报未授权
        let black = RgbaImage::from_pixel(64, 64, xcap::image::Rgba([0, 0, 0, 255]));
        assert!(!is_blank(&black));
        let content = sample_png(64, 64);
        let img = xcap::image::load_from_memory(&content).unwrap().to_rgba8();
        assert!(!is_blank(&img));
    }

    #[test]
    fn palette_searches_by_name_and_day() {
        let dir = std::env::temp_dir().join(format!("ck-shot-palette-{}", ScreenshotModule::now_ms()));
        let db = Arc::new(KernelDb::open_in_memory().unwrap());
        let m = ScreenshotModule::new(db.clone(), Arc::new(EventBus::new()), dir.clone());
        m.migrate(&db).unwrap();
        let png = sample_png(8, 8);
        m.cmd_import(json!({
            "dataUrl": format!("data:image/png;base64,{}", B64.encode(&png)),
            "name": "潮汐分布图"
        })).unwrap();
        let hits = m.palette("潮汐");
        assert!(hits.iter().any(|p| p.title == "潮汐分布图"), "按名称搜索应命中: {hits:?}");
        assert_eq!(m.palette("潮汐").len(), 1, "不匹配的新建动作不应出现");
        assert_eq!(m.palette("截图")[0].id, "screenshot:new");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn non_destructive_vector_edit_roundtrip_and_path_guard() {
        let dir = std::env::temp_dir().join(format!("ck-shot-vec-{}", ScreenshotModule::now_ms()));
        let db = Arc::new(KernelDb::open_in_memory().unwrap());
        let m = ScreenshotModule::new(db.clone(), Arc::new(EventBus::new()), dir.clone());
        m.migrate(&db).unwrap();

        let png = sample_png(16, 12);
        let created = m.cmd_import(json!({ "dataUrl": format!("data:image/png;base64,{}", B64.encode(&png)), "name": "原图" })).unwrap();
        let id = created["item"]["id"].as_str().unwrap().to_string();
        assert!(created["item"]["path"].as_str().unwrap().starts_with(dir.to_str().unwrap()));

        let anns = json!([{ "id": "a1", "type": "text", "x": 2, "y": 3, "text": "一", "fontSize": 12, "color": "#e5484d", "stroke": 2 }]);
        let crop = json!({ "x": 0, "y": 0, "w": 16, "h": 12 });
        let edited_png = sample_png(16, 12);
        let saved = m.cmd_save(json!({
            "id": id,
            "dataUrl": format!("data:image/png;base64,{}", B64.encode(&edited_png)),
            "annotations": anns,
            "crop": crop,
            "name": "  "
        })).unwrap();
        assert_eq!(saved["item"]["name"], "原图", "空白名称应沿用旧名");
        let got = m.cmd_get(json!({ "id": id })).unwrap();
        assert_eq!(got["annotations"], anns);
        assert_eq!(got["crop"], crop);
        assert!(got["baseDataUrl"].as_str().unwrap().starts_with("data:image/png;base64,"));
        let base_rel = saved["item"]["baseRelPath"].as_str().unwrap();
        assert!(dir.join(base_rel).exists(), "底图应独立保留供二次编辑");

        // 外部篡改 DB 路径时必须拒绝读取，而不是拼接路径穿越
        db.with_conn(|conn| {
            conn.execute("UPDATE shot_items SET rel_path = ?2 WHERE id = ?1", params![id, "../../etc/passwd"])
                .map_err(|e| KernelError::Db(e.to_string()))?;
            Ok(())
        }).unwrap();
        assert!(m.cmd_get(json!({ "id": id })).is_err());
        assert!(m.cmd_delete(json!({ "id": id })).is_err());
        db.with_conn(|conn| {
            conn.execute("UPDATE shot_items SET rel_path = ?2 WHERE id = ?1", params![id, format!("{}/{}.png", ScreenshotModule::today(), id)])
                .map_err(|e| KernelError::Db(e.to_string()))?;
            Ok(())
        }).unwrap();
        m.cmd_delete(json!({ "id": id })).unwrap();
        assert!(!dir.join(base_rel).exists(), "底图也应随之删除");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn commit_failure_keeps_session_for_retry() {
        let dir = std::env::temp_dir().join(format!("ck-shot-retry-{}", ScreenshotModule::now_ms()));
        let db = Arc::new(KernelDb::open_in_memory().unwrap());
        let m = ScreenshotModule::new(db.clone(), Arc::new(EventBus::new()), dir.clone());
        m.migrate(&db).unwrap();
        m.sessions.lock().insert("s1".into(), OverlaySession {
            img: RgbaImage::from_pixel(8, 8, xcap::image::Rgba([1, 2, 3, 255])),
            created_at: ScreenshotModule::now_ms(),
        });
        // 非法 annotatedDataUrl 导致失败，但会话不能丢
        assert!(m.cmd_commit(json!({ "sessionId": "s1", "annotatedDataUrl": "not-a-png" })).is_err());
        assert!(m.sessions.lock().contains_key("s1"));
        let ok = m.cmd_commit(json!({ "sessionId": "s1", "rect": { "x": 0, "y": 0, "width": 4, "height": 4 } })).unwrap();
        assert_eq!(ok["item"]["width"], 4);
        assert!(!m.sessions.lock().contains_key("s1"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn window_z_is_normalized_for_topmost_first() {
        // Windows 原始 z 越大越靠上；其余平台 z 越小越靠上。归一化后统一为小在上。
        #[cfg(target_os = "windows")]
        assert!(normalize_window_z(100) < normalize_window_z(10));
        #[cfg(not(target_os = "windows"))]
        assert!(normalize_window_z(10) < normalize_window_z(100));
    }

    /// 真机截屏自检（需要屏幕录制权限）：cargo test -p ck-mod-screenshot -- --ignored
    #[test]
    #[ignore]
    fn capture_live_screen() {
        let dir = std::env::temp_dir().join("ck-shot-live");
        let db = Arc::new(KernelDb::open_in_memory().unwrap());
        let m = ScreenshotModule::new(db.clone(), Arc::new(EventBus::new()), dir);
        m.migrate(&db).unwrap();
        let res = m.cmd_capture(json!({})).unwrap();
        assert!(res["item"]["width"].as_u64().unwrap() > 0);
        assert!(res["item"]["height"].as_u64().unwrap() > 0);
    }
}
