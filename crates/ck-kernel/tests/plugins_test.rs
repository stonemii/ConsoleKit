//! CI 守门测试（方案 §8）：
//! #1 拔模块 —— 只注册 2 个模块时全链路可用，缺的那域自动缺席
//! #2 迁移独立性与幂等 —— 重复跑无副作用
//! #3 R5 表前缀校验 / R6 配置键空间校验

use std::sync::Arc;

use ck_kernel::{
    ConfigStore, DomainId, DomainModule, KernelDb, KernelError, ModuleRegistry, PaletteItem,
};

/// 构造测试模块：不同前缀的表 + 不同统计
struct FakeModule {
    id: DomainId,
    table: &'static str,
}

impl FakeModule {
    fn new(id: DomainId) -> Self {
        // 用 as_str 拼：新增一个域时这个测试不该再被迫改一次（曾经是编译错误）
        let table = match id.as_str() {
            "app" => "app_items",
            "skill" => "skill_items",
            "command" => "cmd_items",
            "bookmark" => "bm_items",
            "clippings" => "clip_items",
            "screenshot" => "shot_items",
            _ => "clip_items",
        };
        Self { id, table }
    }

    fn migration_sql(&self) -> String {
        format!("CREATE TABLE IF NOT EXISTS {} (id INTEGER PRIMARY KEY, name TEXT)", self.table)
    }
}

impl DomainModule for FakeModule {
    fn id(&self) -> DomainId {
        self.id
    }

    fn migrate(&self, db: &KernelDb) -> Result<(), KernelError> {
        db.migrate(self.id().as_str(), 1, &self.migration_sql())
    }

    fn stats(
        &self,
        db: &KernelDb,
    ) -> Result<ck_kernel::DomainStats, KernelError> {
        let count = db.with_conn(|conn| {
            conn.query_row(
                &format!("SELECT COUNT(*) FROM {}", self.table),
                [],
                |row| row.get::<_, u64>(0),
            )
            .map_err(|e| KernelError::Db(e.to_string()))
        })?;
        Ok(ck_kernel::DomainStats {
            count,
            status: "idle".into(),
        })
    }

    fn palette(&self, query: &str) -> Vec<PaletteItem> {
        vec![PaletteItem {
            id: format!("fake-{}", self.id.as_str()),
            kind: "entity".into(),
            title: query.to_string(),
            subtitle: None,
        }]
    }
}

fn module(id: DomainId) -> Arc<dyn DomainModule> {
    Arc::new(FakeModule::new(id))
}

/// #1 拔模块：三选一排除，剩余两域完整可用
#[test]
fn boots_with_any_two_modules() {
    let all = [DomainId::App, DomainId::Skill, DomainId::Command];
    for excluded in all {
        let mut registry = ModuleRegistry::new();
        for id in all {
            if id != excluded {
                registry.register(module(id));
            }
        }
        assert_eq!(registry.ids().len(), 2, "excluded {excluded:?}");
        assert!(!registry.ids().contains(&excluded));

        let db = KernelDb::open_in_memory().unwrap();
        registry.migrate_all(&db).unwrap();
        let stats = registry.stats_all(&db);
        assert_eq!(stats.len(), 2);

        // 被拔掉的域迁移从未执行：直接查它的表必须失败
        let excluded_table = match excluded.as_str() {
            "app" => "app_items",
            "skill" => "skill_items",
            "command" => "cmd_items",
            "bookmark" => "bm_items",
            "mods" => "mods_item",
            "screenshot" => "shot_items",
            _ => "clip_items",
        };
        let missing = db.with_conn(|conn| {
            conn.prepare(&format!("SELECT 1 FROM {excluded_table}"))
                .map(|_| ())
                .map_err(|e| KernelError::Db(e.to_string()))
        });
        assert!(missing.is_err(), "excluded domain table must not exist");
    }
}

/// 全注册：三域齐
#[test]
fn boots_with_all_three() {
    let mut registry = ModuleRegistry::new();
    for id in [DomainId::App, DomainId::Skill, DomainId::Command] {
        registry.register(module(id));
    }
    let db = KernelDb::open_in_memory().unwrap();
    registry.migrate_all(&db).unwrap();
    assert_eq!(registry.ids().len(), 3);
    assert_eq!(registry.stats_all(&db).len(), 3);
}

/// #2 迁移幂等：重复 migrate_all 无副作用
#[test]
fn migrations_are_idempotent() {
    let mut registry = ModuleRegistry::new();
    for id in [DomainId::App, DomainId::Skill, DomainId::Command] {
        registry.register(module(id));
    }
    let db = KernelDb::open_in_memory().unwrap();
    registry.migrate_all(&db).unwrap();
    registry.migrate_all(&db).unwrap();
    registry.migrate_all(&db).unwrap();

    let versions = db
        .with_conn(|conn| {
            let mut stmt = conn
                .prepare("SELECT COUNT(*) FROM kernel_migrations")
                .map_err(|e| KernelError::Db(e.to_string()))?;
            stmt.query_row([], |row| row.get::<_, u64>(0))
                .map_err(|e| KernelError::Db(e.to_string()))
        })
        .unwrap();
    assert_eq!(versions, 3, "one migration row per module, no duplicates");
}

/// #3 R5：跨前缀 SQL 被拒绝
#[test]
fn foreign_table_prefix_is_rejected() {
    let db = KernelDb::open_in_memory().unwrap();
    let bad = db.migrate("skill", 1, "CREATE TABLE app_items (id INTEGER)");
    assert!(
        matches!(bad, Err(KernelError::ForeignTable { .. })),
        "skill module must not create app_ tables"
    );
}

/// #3 R6：模块写不进保留键空间
#[test]
fn config_key_space_is_enforced() {
    let dir = std::env::temp_dir().join(format!("ck-config-test-{}", std::process::id()));
    let path = dir.join("config.json");
    let _ = std::fs::remove_file(&path);
    let store = ConfigStore::open(&path).unwrap();

    store
        .set_for_module("app", "theme", serde_json::json!("light"))
        .unwrap();
    assert_eq!(
        store.get("modules.app.theme"),
        Some(serde_json::json!("light"))
    );

    assert!(store.set_for_module("kernel", "x", serde_json::json!(1)).is_err());
    assert!(store.set_for_module("shell", "x", serde_json::json!(1)).is_err());
    let _ = std::fs::remove_file(&path);
}

/// R4：命名空间拼接不可绕过
#[test]
fn command_namespacing() {
    assert_eq!(ModuleRegistry::command_name(DomainId::App, "list"), "app__list");
    assert_eq!(
        ModuleRegistry::command_name(DomainId::Command, "run"),
        "command__run"
    );
}
