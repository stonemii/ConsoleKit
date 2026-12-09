//! MOD 管理域（v1：赛博朋克 2077）。
//!
//! 规格见 `docs/15-mod-manager.md`。三条硬约束先写在这里，因为它们决定了实现方式：
//!
//! 1. **CP2077 的 .archive 先加载者胜**（ASCII 排序，靠前覆盖靠后），
//!    所以 UI 一律「越靠前越优先」，内部按 priority 升序写 `archive/pc/mod/modlist.txt`。
//! 2. **部署只给「赢家」写**：先算出每个目标路径的胜者，再落盘。
//!    不做「先写后覆盖」——那样分不清「我们覆盖的」和「用户自己放的文件」，卸载就会误删。
//! 3. **硬链接要求同卷**，跨盘（EXDEV）自动降级为复制，并在结果里明说降级了几个。

use std::path::{Path, PathBuf};
use std::sync::Arc;

use ck_kernel::{CommandEntry, DomainId, DomainModule, DomainStats, EventBus, KernelDb, KernelError};
use rusqlite::params;
use serde_json::{json, Value};

/// 安装方式：硬链接优先，跨盘降级
const DEPLOY_HARDLINK: &str = "hardlink";
const DEPLOY_COPY: &str = "copy";

const MIGRATIONS: &[(i64, &str)] = &[(
    1,
    r#"
    CREATE TABLE IF NOT EXISTS mods_item (
        id           TEXT PRIMARY KEY,
        name         TEXT NOT NULL,
        version      TEXT NOT NULL DEFAULT '',
        author       TEXT NOT NULL DEFAULT '',
        source_url   TEXT NOT NULL DEFAULT '',
        notes        TEXT NOT NULL DEFAULT '',
        enabled      INTEGER NOT NULL DEFAULT 1,
        priority     INTEGER NOT NULL DEFAULT 0,
        category_id  TEXT,
        empty        INTEGER NOT NULL DEFAULT 0,
        staging_dir  TEXT NOT NULL DEFAULT '',
        install_kind TEXT NOT NULL DEFAULT 'hardlink',
        file_count   INTEGER NOT NULL DEFAULT 0,
        bytes        INTEGER NOT NULL DEFAULT 0,
        created_at   INTEGER NOT NULL DEFAULT 0,
        updated_at   INTEGER NOT NULL DEFAULT 0
    );
    CREATE INDEX IF NOT EXISTS idx_mods_item_priority ON mods_item(priority);
    CREATE TABLE IF NOT EXISTS mods_category (
        id    TEXT PRIMARY KEY,
        name  TEXT NOT NULL,
        sort  INTEGER NOT NULL DEFAULT 0,
        color INTEGER NOT NULL DEFAULT 0
    );
    -- 部署清单：一个 MOD 会落到游戏目录的哪些文件（卸载就靠它）
    CREATE TABLE IF NOT EXISTS mods_file (
        mod_id    TEXT NOT NULL,
        rel_path  TEXT NOT NULL,
        hash_sha1 TEXT NOT NULL DEFAULT '',
        size      INTEGER NOT NULL DEFAULT 0,
        PRIMARY KEY (mod_id, rel_path)
    );
    -- .archive 内解析出的资源哈希，资源级冲突用（M3）
    CREATE TABLE IF NOT EXISTS mods_archive_entry (
        mod_id       TEXT NOT NULL,
        archive_rel  TEXT NOT NULL,
        res_hash     TEXT NOT NULL,
        path_hint    TEXT,
        PRIMARY KEY (mod_id, archive_rel, res_hash)
    );
    CREATE TABLE IF NOT EXISTS mods_profile (
        id TEXT PRIMARY KEY,
        name TEXT NOT NULL,
        created_at INTEGER NOT NULL DEFAULT 0
    );
    CREATE TABLE IF NOT EXISTS mods_setting (
        k TEXT PRIMARY KEY,
        v TEXT NOT NULL
    );
    CREATE TABLE IF NOT EXISTS mods_deploy_log (
        id INTEGER PRIMARY KEY AUTOINCREMENT,
        at INTEGER NOT NULL,
        kind TEXT NOT NULL,
        ok INTEGER NOT NULL,
        detail TEXT NOT NULL DEFAULT ''
    );
    "#,
)];

fn now_millis() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn str_arg(args: &Value, key: &str) -> Result<String, KernelError> {
    args.get(key)
        .and_then(|v| v.as_str())
        .map(|s| s.to_string())
        .ok_or_else(|| KernelError::Module(format!("missing {key}")))
}

fn opt_str(args: &Value, key: &str) -> Option<String> {
    args.get(key).and_then(|v| v.as_str()).map(|s| s.to_string())
}

/// 新建条目的 id：时间戳 + 序号，避免同一毫秒撞车
fn new_id(prefix: &str) -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let n = SEQ.fetch_add(1, Ordering::Relaxed);
    format!("{prefix}-{}-{n}", now_millis())
}

pub struct ModsHandle {
    db: Arc<KernelDb>,
    bus: Arc<EventBus>,
    data_dir: PathBuf,
}

impl ModsHandle {
    fn setting(&self, key: &str) -> Option<String> {
        self.db
            .with_conn(|conn| {
                conn.query_row("SELECT v FROM mods_setting WHERE k=?1", [key], |r| {
                    r.get::<_, String>(0)
                })
                .map_err(|e| KernelError::Db(e.to_string()))
            })
            .ok()
    }

    fn set_setting(&self, key: &str, value: &str) -> Result<(), KernelError> {
        self.db.with_conn(|conn| {
            conn.execute(
                "INSERT INTO mods_setting (k, v) VALUES (?1, ?2)
                 ON CONFLICT(k) DO UPDATE SET v=excluded.v",
                params![key, value],
            )
            .map_err(|e| KernelError::Db(e.to_string()))?;
            Ok(())
        })
    }

    /// 任何改动后发一条事件：部署引擎（M2）与前端都靠它同步
    fn changed(&self, what: &str) {
        self.bus
            .publish("mods.changed", &json!({ "what": what, "at": now_millis() }));
    }

    // ---------------- 设置 ----------------

    fn settings_get(&self) -> Value {
        let game_dir = self.setting("gameDir").unwrap_or_default();
        let mods_dir = self.setting("modsDir").unwrap_or_else(|| {
            self.data_dir.join("modstore").to_string_lossy().to_string()
        });
        json!({
            "gameDir": game_dir,
            "modsDir": mods_dir,
            "installKind": self.setting("installKind").unwrap_or_else(|| DEPLOY_HARDLINK.into()),
            "gameDirExists": !game_dir.is_empty() && Path::new(&game_dir).exists(),
            // 备选区/清单目录由模块自建，不写进用户设置
            "manifestDir": self.data_dir.join("manifest").to_string_lossy(),
            "backupDir": self.data_dir.join("backups").to_string_lossy(),
        })
    }

    fn settings_set(&self, args: &Value) -> Result<Value, KernelError> {
        for key in ["gameDir", "modsDir", "installKind"] {
            if let Some(v) = opt_str(args, key) {
                let v = v.trim().to_string();
                if key == "installKind" && v != DEPLOY_HARDLINK && v != DEPLOY_COPY {
                    return Err(KernelError::Module(format!(
                        "installKind 只能是 {DEPLOY_HARDLINK} 或 {DEPLOY_COPY}"
                    )));
                }
                self.set_setting(key, &v)?;
            }
        }
        self.changed("settings");
        Ok(self.settings_get())
    }

    /// 状态：设置 + 计数 + 跨盘提示（M2 起再加部署统计）
    fn status(&self) -> Result<Value, KernelError> {
        let s = self.settings_get();
        let (mods, enabled, categories, empty) = self.db.with_conn(|conn| {
            let mods: i64 = conn
                .query_row("SELECT COUNT(*) FROM mods_item", [], |r| r.get(0))
                .map_err(|e| KernelError::Db(e.to_string()))?;
            let enabled: i64 = conn
                .query_row("SELECT COUNT(*) FROM mods_item WHERE enabled=1", [], |r| r.get(0))
                .map_err(|e| KernelError::Db(e.to_string()))?;
            let categories: i64 = conn
                .query_row("SELECT COUNT(*) FROM mods_category", [], |r| r.get(0))
                .map_err(|e| KernelError::Db(e.to_string()))?;
            let empty: i64 = conn
                .query_row("SELECT COUNT(*) FROM mods_item WHERE empty=1", [], |r| r.get(0))
                .map_err(|e| KernelError::Db(e.to_string()))?;
            Ok((mods, enabled, categories, empty))
        })?;
        Ok(json!({
            "settings": s,
            "counts": { "mods": mods, "enabled": enabled, "categories": categories, "empty": empty },
            // 跨盘是硬链接的硬门槛，这里先给出判断，UI 用来说明"为何会降级"
            "sameVolume": same_volume(&s),
        }))
    }

    // ---------------- 分类 ----------------

    fn category_list(&self) -> Result<Value, KernelError> {
        let rows = self.db.with_conn(|conn| {
            let mut stmt = conn
                .prepare(
                    "SELECT c.id, c.name, c.sort, c.color,
                            (SELECT COUNT(*) FROM mods_item m WHERE m.category_id = c.id) AS n
                     FROM mods_category c ORDER BY c.sort, c.name",
                )
                .map_err(|e| KernelError::Db(e.to_string()))?;
            let rows = stmt
                .query_map([], |r| {
                    Ok(json!({
                        "id": r.get::<_, String>(0)?,
                        "name": r.get::<_, String>(1)?,
                        "sort": r.get::<_, i64>(2)?,
                        "color": r.get::<_, i64>(3)?,
                        "count": r.get::<_, i64>(4)?,
                    }))
                })
                .map_err(|e| KernelError::Db(e.to_string()))?
                .collect::<Result<Vec<_>, _>>()
                .map_err(|e| KernelError::Db(e.to_string()))?;
            Ok(rows)
        })?;
        Ok(json!({ "items": rows }))
    }

    fn category_save(&self, args: &Value) -> Result<Value, KernelError> {
        let name = str_arg(args, "name")?.trim().to_string();
        if name.is_empty() {
            return Err(KernelError::Module("分类名不能为空".into()));
        }
        let id = opt_str(args, "id").filter(|s| !s.is_empty());
        let color = args.get("color").and_then(|v| v.as_i64()).unwrap_or(0);
        let id = match id {
            Some(id) => {
                self.db.with_conn(|conn| {
                    conn.execute(
                        "UPDATE mods_category SET name=?1, color=?2 WHERE id=?3",
                        params![name, color, id],
                    )
                    .map_err(|e| KernelError::Db(e.to_string()))?;
                    Ok(())
                })?;
                id
            }
            None => {
                let id = new_id("cat");
                self.db.with_conn(|conn| {
                    let sort: i64 = conn
                        .query_row("SELECT COALESCE(MAX(sort), 0) + 1 FROM mods_category", [], |r| {
                            r.get(0)
                        })
                        .unwrap_or(1);
                    conn.execute(
                        "INSERT INTO mods_category (id, name, sort, color) VALUES (?1, ?2, ?3, ?4)",
                        params![id, name, sort, color],
                    )
                    .map_err(|e| KernelError::Db(e.to_string()))?;
                    Ok(())
                })?;
                id
            }
        };
        self.changed("category");
        Ok(json!({ "id": id }))
    }

    /// 删分类：把下面的 MOD 挪回「未分类」，不连带删 MOD
    fn category_remove(&self, args: &Value) -> Result<Value, KernelError> {
        let id = str_arg(args, "id")?;
        let moved = self.db.with_conn(|conn| {
            let n = conn
                .execute(
                    "UPDATE mods_item SET category_id = NULL WHERE category_id=?1",
                    params![id],
                )
                .map_err(|e| KernelError::Db(e.to_string()))?;
            conn.execute("DELETE FROM mods_category WHERE id=?1", params![id])
                .map_err(|e| KernelError::Db(e.to_string()))?;
            Ok(n)
        })?;
        self.changed("category");
        Ok(json!({ "movedToUncategorized": moved }))
    }

    // ---------------- MOD 列表 ----------------

    fn mod_list(&self) -> Result<Value, KernelError> {
        let rows = self.db.with_conn(|conn| {
            let mut stmt = conn
                .prepare(
                    "SELECT id, name, version, author, source_url, notes, enabled, priority,
                            category_id, empty, install_kind, file_count, bytes
                     FROM mods_item ORDER BY priority, name",
                )
                .map_err(|e| KernelError::Db(e.to_string()))?;
            let rows = stmt
                .query_map([], |r| {
                    Ok(json!({
                        "id": r.get::<_, String>(0)?,
                        "name": r.get::<_, String>(1)?,
                        "version": r.get::<_, String>(2)?,
                        "author": r.get::<_, String>(3)?,
                        "sourceUrl": r.get::<_, String>(4)?,
                        "notes": r.get::<_, String>(5)?,
                        "enabled": r.get::<_, i64>(6)? == 1,
                        "priority": r.get::<_, i64>(7)?,
                        "categoryId": r.get::<_, Option<String>>(8)?,
                        "empty": r.get::<_, i64>(9)? == 1,
                        "installKind": r.get::<_, String>(10)?,
                        "fileCount": r.get::<_, i64>(11)?,
                        "bytes": r.get::<_, i64>(12)?,
                        // 冲突计数在 M2 的部署引擎里算；先给 0 让 UI 契约稳定
                        "overwrites": 0,
                        "overwrittenBy": 0,
                    }))
                })
                .map_err(|e| KernelError::Db(e.to_string()))?
                .collect::<Result<Vec<_>, _>>()
                .map_err(|e| KernelError::Db(e.to_string()))?;
            Ok(rows)
        })?;
        Ok(json!({ "items": rows }))
    }

    /// 空 MOD 占位：给手改文件留容器，或占住优先级挡位
    fn mod_create_empty(&self, args: &Value) -> Result<Value, KernelError> {
        let name = str_arg(args, "name")?.trim().to_string();
        if name.is_empty() {
            return Err(KernelError::Module("名字不能为空".into()));
        }
        let category = opt_str(args, "categoryId").filter(|s| !s.is_empty());
        let id = new_id("mod");
        let now = now_millis();
        self.db.with_conn(|conn| {
            let priority: i64 = conn
                .query_row("SELECT COALESCE(MAX(priority), 0) + 1 FROM mods_item", [], |r| r.get(0))
                .unwrap_or(1);
            conn.execute(
                "INSERT INTO mods_item
                   (id, name, category_id, empty, priority, install_kind, created_at, updated_at)
                 VALUES (?1, ?2, ?3, 1, ?4, ?5, ?6, ?6)",
                params![id, name, category, priority, DEPLOY_HARDLINK, now],
            )
            .map_err(|e| KernelError::Db(e.to_string()))?;
            Ok(())
        })?;
        self.changed("mod");
        Ok(json!({ "id": id }))
    }

    fn mod_set_enabled(&self, args: &Value) -> Result<Value, KernelError> {
        let id = str_arg(args, "id")?;
        let enabled = args
            .get("enabled")
            .and_then(|v| v.as_bool())
            .ok_or_else(|| KernelError::Module("missing enabled".into()))?;
        self.db.with_conn(|conn| {
            conn.execute(
                "UPDATE mods_item SET enabled=?1, updated_at=?2 WHERE id=?3",
                params![i64::from(enabled), now_millis(), id],
            )
            .map_err(|e| KernelError::Db(e.to_string()))?;
            Ok(())
        })?;
        self.changed("mod");
        Ok(json!({ "id": id, "enabled": enabled }))
    }

    /// 重排：整份 id 顺序写回（拖拽结束调一次，比逐条 exchange 稳定）
    fn mod_reorder(&self, args: &Value) -> Result<Value, KernelError> {
        let ids: Vec<String> = args
            .get("ids")
            .and_then(|v| v.as_array())
            .map(|a| a.iter().filter_map(|x| x.as_str()).map(|s| s.to_string()).collect())
            .unwrap_or_default();
        if ids.is_empty() {
            return Err(KernelError::Module("ids 不能为空".into()));
        }
        let now = now_millis();
        self.db.with_conn(|conn| {
            conn.execute("BEGIN IMMEDIATE", [])
                .map_err(|e| KernelError::Db(e.to_string()))?;
            for (i, id) in ids.iter().enumerate() {
                conn.execute(
                    "UPDATE mods_item SET priority=?1, updated_at=?2 WHERE id=?3",
                    params![(i as i64) + 1, now, id],
                )
                .map_err(|e| KernelError::Db(e.to_string()))?;
            }
            conn.execute("COMMIT", [])
                .map_err(|e| KernelError::Db(e.to_string()))?;
            Ok(())
        })?;
        self.changed("reorder");
        Ok(json!({ "ok": true, "count": ids.len() }))
    }

    /// 删除：M1 只允许删空 MOD（有文件的要走 M2 的卸载流程，否则会留残渣）
    fn mod_remove(&self, args: &Value) -> Result<Value, KernelError> {
        let id = str_arg(args, "id")?;
        let (empty, files) = self.db.with_conn(|conn| {
            let row = conn
                .query_row(
                    "SELECT empty, file_count FROM mods_item WHERE id=?1",
                    params![id],
                    |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?)),
                )
                .map_err(|e| KernelError::Db(e.to_string()))?;
            Ok(row)
        })?;
        if empty == 0 && files > 0 {
            return Err(KernelError::Module(
                "这个 MOD 装了文件，得走「卸载」流程（M2 提供），不能直接删".into(),
            ));
        }
        self.db.with_conn(|conn| {
            conn.execute("DELETE FROM mods_file WHERE mod_id=?1", params![id])
                .map_err(|e| KernelError::Db(e.to_string()))?;
            conn.execute("DELETE FROM mods_item WHERE id=?1", params![id])
                .map_err(|e| KernelError::Db(e.to_string()))?;
            Ok(())
        })?;
        self.changed("mod");
        Ok(json!({ "ok": true }))
    }
}

/// 游戏目录与 MOD 库是否同一个卷（硬链接的硬门槛）。
/// 任一目录不存在时返回 true —— 无法判断就不要吓人，真正的判定在部署时用 EXDEV 兜底。
fn same_volume(settings: &Value) -> bool {
    let game = settings["gameDir"].as_str().unwrap_or("");
    let store = settings["modsDir"].as_str().unwrap_or("");
    if game.is_empty() || store.is_empty() {
        return true;
    }
    same_volume_of(Path::new(game), Path::new(store)).unwrap_or(true)
}

#[cfg(windows)]
fn same_volume_of(a: &Path, b: &Path) -> Option<bool> {
    // Windows 上取盘符：不引入额外 crate，直接比较前缀（C:\ 与 D:\）
    let vol = |p: &Path| p.components().next().map(|c| c.as_os_str().to_string_lossy().to_string());
    Some(vol(a)? == vol(b)?)
}

#[cfg(not(windows))]
fn same_volume_of(a: &Path, b: &Path) -> Option<bool> {
    use std::os::unix::fs::MetadataExt;
    let ma = std::fs::metadata(a).ok()?;
    let mb = std::fs::metadata(b).ok()?;
    Some(ma.dev() == mb.dev())
}

fn wrap(
    name: &str,
    f: impl Fn(Value) -> Result<Value, KernelError> + Send + Sync + 'static,
) -> CommandEntry {
    CommandEntry {
        name: name.to_string(),
        handler: Arc::new(f),
    }
}

pub struct ModsModule {
    handle: Arc<ModsHandle>,
}

impl ModsModule {
    pub fn new(db: Arc<KernelDb>, bus: Arc<EventBus>, data_dir: PathBuf) -> Self {
        let _ = std::fs::create_dir_all(&data_dir);
        Self {
            handle: Arc::new(ModsHandle { db, bus, data_dir }),
        }
    }
}

impl DomainModule for ModsModule {
    fn id(&self) -> DomainId {
        DomainId::Mods
    }

    fn migrate(&self, db: &KernelDb) -> Result<(), KernelError> {
        for (version, sql) in MIGRATIONS {
            db.migrate("mods", *version, sql)?;
        }
        Ok(())
    }

    fn stats(&self, db: &KernelDb) -> Result<DomainStats, KernelError> {
        let count = db
            .with_conn(|conn| {
                conn.query_row("SELECT COUNT(*) FROM mods_item", [], |r| r.get::<_, u64>(0))
                    .map_err(|e| KernelError::Db(e.to_string()))
            })
            .unwrap_or(0);
        Ok(DomainStats {
            count,
            status: if count > 0 { "ready".into() } else { "empty".into() },
        })
    }

    fn commands(&self) -> Vec<CommandEntry> {
        vec![
            wrap("status", {
                let h = self.handle.clone();
                move |_| h.status()
            }),
            wrap("settings_get", {
                let h = self.handle.clone();
                move |_| Ok(h.settings_get())
            }),
            wrap("settings_set", {
                let h = self.handle.clone();
                move |args| h.settings_set(&args)
            }),
            wrap("category_list", {
                let h = self.handle.clone();
                move |_| h.category_list()
            }),
            wrap("category_save", {
                let h = self.handle.clone();
                move |args| h.category_save(&args)
            }),
            wrap("category_remove", {
                let h = self.handle.clone();
                move |args| h.category_remove(&args)
            }),
            wrap("mod_list", {
                let h = self.handle.clone();
                move |_| h.mod_list()
            }),
            wrap("mod_create_empty", {
                let h = self.handle.clone();
                move |args| h.mod_create_empty(&args)
            }),
            wrap("mod_set_enabled", {
                let h = self.handle.clone();
                move |args| h.mod_set_enabled(&args)
            }),
            wrap("mod_reorder", {
                let h = self.handle.clone();
                move |args| h.mod_reorder(&args)
            }),
            wrap("mod_remove", {
                let h = self.handle.clone();
                move |args| h.mod_remove(&args)
            }),
        ]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ck_kernel::ModuleRegistry;

    fn setup() -> (Arc<KernelDb>, ModuleRegistry, PathBuf) {
        static SEQ: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let n = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("ck-mods-test-{}-{n}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let db = Arc::new(KernelDb::open_in_memory().unwrap());
        let bus = Arc::new(EventBus::new());
        let mut registry = ModuleRegistry::new();
        registry.register(Arc::new(ModsModule::new(db.clone(), bus, dir.clone())));
        registry.migrate_all(&db).unwrap();
        (db, registry, dir)
    }

    fn call(
        db: &Arc<KernelDb>,
        reg: &ModuleRegistry,
        cmd: &str,
        args: Value,
    ) -> Result<Value, KernelError> {
        reg.call(db, DomainId::Mods, cmd, args)
    }

    /// 空 MOD：能建、能置位、能删；带文件的 MOD 不许直接删
    #[test]
    fn empty_mod_lifecycle() {
        let (db, reg, dir) = setup();
        let a = call(&db, &reg, "mod_create_empty", json!({ "name": "占位 A" })).unwrap();
        let b = call(&db, &reg, "mod_create_empty", json!({ "name": "占位 B" })).unwrap();
        let ida = a["id"].as_str().unwrap().to_string();
        let idb = b["id"].as_str().unwrap().to_string();

        let list = call(&db, &reg, "mod_list", json!({})).unwrap();
        let items = list["items"].as_array().unwrap();
        assert_eq!(items.len(), 2);
        assert_eq!(items[0]["priority"], 1, "先建的优先级更高（靠前）");
        assert_eq!(items[1]["priority"], 2);
        assert_eq!(items[0]["empty"], true);

        // 重排：把 B 提前
        call(&db, &reg, "mod_reorder", json!({ "ids": [idb, ida] })).unwrap();
        let list = call(&db, &reg, "mod_list", json!({})).unwrap();
        assert_eq!(list["items"][0]["name"], "占位 B");

        call(&db, &reg, "mod_remove", json!({ "id": ida })).unwrap();
        let list = call(&db, &reg, "mod_list", json!({})).unwrap();
        assert_eq!(list["items"].as_array().unwrap().len(), 1);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn mod_with_files_must_be_uninstalled_first() {
        let (db, reg, dir) = setup();
        let a = call(&db, &reg, "mod_create_empty", json!({ "name": "有文件的" })).unwrap();
        let id = a["id"].as_str().unwrap().to_string();
        // 直接造一条带文件的记录，模拟装过东西的 MOD
        db.with_conn(|conn| {
            conn.execute("UPDATE mods_item SET empty=0, file_count=3 WHERE id=?1", params![id])
                .unwrap();
            Ok(())
        })
        .unwrap();
        let err = call(&db, &reg, "mod_remove", json!({ "id": id })).unwrap_err();
        assert!(err.to_string().contains("卸载"), "应提示走卸载流程：{err}");

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 删分类只把 MOD 挪回未分类，不连带删 MOD
    #[test]
    fn category_remove_keeps_mods() {
        let (db, reg, dir) = setup();
        let c = call(&db, &reg, "category_save", json!({ "name": "人物美化" })).unwrap();
        let cid = c["id"].as_str().unwrap().to_string();
        call(&db, &reg, "mod_create_empty", json!({ "name": "M1", "categoryId": cid })).unwrap();

        let cats = call(&db, &reg, "category_list", json!({})).unwrap();
        assert_eq!(cats["items"][0]["count"], 1);

        let out = call(&db, &reg, "category_remove", json!({ "id": cid })).unwrap();
        assert_eq!(out["movedToUncategorized"], 1);

        let list = call(&db, &reg, "mod_list", json!({})).unwrap();
        assert_eq!(list["items"].as_array().unwrap().len(), 1, "MOD 不能被连带删掉");
        assert!(list["items"][0]["categoryId"].is_null());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn settings_roundtrip_and_validation() {
        let (db, reg, dir) = setup();
        let s = call(&db, &reg, "settings_get", json!({})).unwrap();
        assert_eq!(s["installKind"], "hardlink", "默认硬链接");
        assert!(s["modsDir"].as_str().unwrap().contains("modstore"));

        let err = call(&db, &reg, "settings_set", json!({ "installKind": "zip" })).unwrap_err();
        assert!(err.to_string().contains("installKind"));

        let s = call(
            &db,
            &reg,
            "settings_set",
            json!({ "gameDir": "D:/Games/Cyberpunk 2077", "installKind": "copy" }),
        )
        .unwrap();
        assert_eq!(s["gameDir"], "D:/Games/Cyberpunk 2077");
        assert_eq!(s["installKind"], "copy");
        // 目录不存在要如实说，UI 靠它显示警告
        assert_eq!(s["gameDirExists"], false);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
