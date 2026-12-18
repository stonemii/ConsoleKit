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
//! 截图流程：
//! 1. 前端隐藏主窗口 → `screenshot__capture` 调 xcap 抓主显示器全屏；
//! 2. 原图落盘 + 入库，返回 dataUrl 给前端画布编辑器（裁剪/文字/序号/箭头/框选/马赛克/换色）；
//! 3. 编辑完调 `screenshot__save` 覆盖同一条记录的 PNG（也可 `import` 另存为新记录）；
//! 4. 「钉图」由壳层创建置顶浮窗，模块只提供图片数据。
//!
//! 依赖红线（R1）：只依赖 `ck-kernel` 与基础库，不持有 AppHandle，不感知其它模块。

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use base64::engine::general_purpose::STANDARD as B64;
use base64::Engine;
use chrono::Local;
use ck_kernel::{
    CommandEntry, DomainId, DomainModule, DomainStats, EventBus, KernelDb, KernelError, PaletteItem,
};
use rusqlite::{params, OptionalExtension};
use serde::Serialize;
use serde_json::{json, Value};
use xcap::image::{ImageFormat, RgbaImage};

const MIGRATIONS: &[(i64, &str)] = &[(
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
)];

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
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DayGroup {
    pub day: String,
    pub count: u64,
    pub bytes: u64,
}

pub struct ScreenshotModule {
    db: Arc<KernelDb>,
    dir: PathBuf,
}

impl ScreenshotModule {
    pub fn new(db: Arc<KernelDb>, _bus: Arc<EventBus>, dir: PathBuf) -> Self {
        Self { db, dir }
    }

    fn wrap(
        &self,
        name: &'static str,
        f: impl Fn(&Self, Value) -> Result<Value, KernelError> + Send + Sync + 'static,
    ) -> CommandEntry {
        let db = self.db.clone();
        let dir = self.dir.clone();
        CommandEntry {
            name: name.into(),
            handler: Arc::new(move |args| f(&Self { db: db.clone(), dir: dir.clone() }, args)),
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
        format!("{:x}{:x}", Self::now_ms(), std::process::id())
    }

    /// 保存 PNG 到 `dir/<day>/<id>.png`，返回相对路径与绝对路径
    fn write_png(&self, day: &str, id: &str, png: &[u8]) -> Result<(String, PathBuf), KernelError> {
        let day_dir = self.dir.join(day);
        std::fs::create_dir_all(&day_dir)
            .map_err(|e| KernelError::Module(format!("创建截图目录失败: {e}")))?;
        let rel = format!("{day}/{id}.png");
        let abs = day_dir.join(format!("{id}.png"));
        std::fs::write(&abs, png)
            .map_err(|e| KernelError::Module(format!("写入截图失败: {e}")))?;
        Ok((rel, abs))
    }

    /// 把 xcap 抓到的 RGBA 图像编码为 PNG 字节
    fn encode_png(img: &RgbaImage) -> Result<Vec<u8>, KernelError> {
        let mut buf = std::io::Cursor::new(Vec::new());
        xcap::image::DynamicImage::ImageRgba8(img.clone())
            .write_to(&mut buf, ImageFormat::Png)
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
        let path = PathBuf::from(&rel);
        Ok(ShotItem {
            id: row.get(0)?,
            name: row.get(1)?,
            day: row.get(2)?,
            width: row.get(3)?,
            height: row.get(4)?,
            bytes: row.get::<_, i64>(6)? as u64,
            path: path.to_string_lossy().to_string(),
            rel_path: rel,
            created_at: row.get(7)?,
            updated_at: row.get(8)?,
            pinned: row.get::<_, i64>(9)? != 0,
            source: row.get(10)?,
        })
    }

    const SELECT_COLS: &'static str =
        "id, name, day, width, height, rel_path, bytes, created_at, updated_at, pinned, source";

    fn get_item(&self, id: &str) -> Result<Option<ShotItem>, KernelError> {
        self.db.with_conn(|conn| {
            let sql = format!("SELECT {} FROM shot_items WHERE id = ?1", Self::SELECT_COLS);
            conn.query_row(&sql, params![id], Self::row_to_item)
                .optional()
                .map_err(|e| KernelError::Db(e.to_string()))
        })
    }

    fn insert_item(&self, item: &ShotItem) -> Result<(), KernelError> {
        self.db.with_conn(|conn| {
            conn.execute(
                "INSERT INTO shot_items
                 (id, name, day, width, height, rel_path, bytes, created_at, updated_at, pinned, source)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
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
                ],
            )
            .map_err(|e| KernelError::Db(e.to_string()))?;
            Ok(())
        })
    }

    /// 前端数据Url → 新记录（capture / import 共用）
    fn create_from_png(&self, png: Vec<u8>, w: u32, h: u32, name: Option<String>, source: &str) -> Result<Value, KernelError> {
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
            rel_path,
            path: abs.to_string_lossy().to_string(),
            created_at: created,
            updated_at: created,
            pinned: false,
            source: source.into(),
        };
        self.insert_item(&item)?;
        Ok(json!({ "item": item, "dataUrl": format!("data:image/png;base64,{}", B64.encode(&png)) }))
    }

    fn cmd_capture(&self, args: Value) -> Result<Value, KernelError> {
        let want_display = args.get("display").and_then(Value::as_u64).unwrap_or(0) as usize;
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
        let img = monitor
            .capture_image()
            .map_err(|e| KernelError::Module(format!("截屏失败（macOS 需在「系统设置 → 隐私与安全性 → 屏幕录制」授权）: {e}")))?;
        // macOS 未授予「屏幕录制」时 CGWindowListCreateImage 常返回全透明/全黑图而不报错：
        // 主动识别并给出明确指引，避免用户以为截到了一张黑图。
        if is_blank(&img) {
            return Err(KernelError::Module(
                "截屏结果为空白：请在「系统设置 → 隐私与安全性 → 屏幕录制」授权 ConsoleKit 后重启应用".into(),
            ));
        }
        let (w, h) = (img.width(), img.height());
        let png = Self::encode_png(&img)?;
        self.create_from_png(png, w, h, None, "capture")
    }

    fn cmd_import(&self, args: Value) -> Result<Value, KernelError> {
        let data = args
            .get("dataUrl")
            .and_then(Value::as_str)
            .ok_or_else(|| KernelError::Module("缺少 dataUrl".into()))?;
        let name = args.get("name").and_then(Value::as_str).map(str::to_string);
        let (png, w, h) = Self::decode_png(data)?;
        self.create_from_png(png, w, h, name, "import")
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
        self.create_from_png(buf.into_inner(), w, h, name, "import")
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
        let abs = self.dir.join(&item.rel_path);
        let png = std::fs::read(&abs)
            .map_err(|e| KernelError::Module(format!("读取截图文件失败: {e}")))?;
        Ok(json!({
            "item": item,
            "dataUrl": format!("data:image/png;base64,{}", B64.encode(&png)),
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
        self.write_png(&item.day, &item.id, &png)?;
        let name = args.get("name").and_then(Value::as_str).unwrap_or(&item.name);
        let now = Self::now_ms();
        self.db.with_conn(|conn| {
            conn.execute(
                "UPDATE shot_items SET name = ?2, width = ?3, height = ?4, bytes = ?5, updated_at = ?6 WHERE id = ?1",
                params![id, name, w as i64, h as i64, png.len() as i64, now],
            )
            .map_err(|e| KernelError::Db(e.to_string()))?;
            Ok(())
        })?;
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
        self.db.with_conn(|conn| {
            conn.execute("DELETE FROM shot_items WHERE id = ?1", params![id])
                .map_err(|e| KernelError::Db(e.to_string()))?;
            Ok(())
        })?;
        let abs = self.dir.join(&item.rel_path);
        if abs.exists() {
            let _ = std::fs::remove_file(&abs);
        }
        // 清掉可能空掉的日期目录
        if let Some(parent) = abs.parent() {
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
        if !q.is_empty() && !"截图screenshot".contains(&q) {
            return Vec::new();
        }
        let items = self
            .db
            .with_conn(|conn| {
                let mut stmt = conn
                    .prepare("SELECT id, name, day FROM shot_items ORDER BY created_at DESC LIMIT 6")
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
                    }
                }
                Ok::<_, KernelError>(out)
            })
            .unwrap_or_default();
        let mut out = vec![PaletteItem {
            id: "screenshot:new".into(),
            kind: "action".into(),
            title: "新建截图".into(),
            subtitle: Some("截取屏幕并打开标注编辑器".into()),
        }];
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

fn is_blank(img: &RgbaImage) -> bool {
    // 抽样即可：未授权时整帧都是透明/全零
    let mut has_content = false;
    for (i, p) in img.pixels().enumerate() {
        if i % 16 == 0 && (p[0] != 0 || p[1] != 0 || p[2] != 0) {
            has_content = true;
            break;
        }
    }
    !has_content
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
    fn blank_capture_is_detected() {
        let black = RgbaImage::from_pixel(64, 64, xcap::image::Rgba([0, 0, 0, 255]));
        assert!(is_blank(&black));
        let content = sample_png(64, 64);
        let img = xcap::image::load_from_memory(&content).unwrap().to_rgba8();
        assert!(!is_blank(&img));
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
