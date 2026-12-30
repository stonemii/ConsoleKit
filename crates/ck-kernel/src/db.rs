//! 数据层（方案 §6）：单 SQLite 文件 + 表前缀 + 按模块命名的迁移空间。

use std::path::Path;

use parking_lot::Mutex;
use rusqlite::Connection;

use crate::error::KernelError;

/// 全部合法表前缀（R5）。模块迁移 SQL 里出现别人的前缀即拒绝。
const TABLE_PREFIXES: &[(&str, &str)] = &[
    ("app", "app_"),
    ("skill", "skill_"),
    ("command", "cmd_"),
    ("bookmark", "bm_"),
    ("clippings", "clip_"),
    ("mods", "mods_"),
    ("screenshot", "shot_"),
    ("notes", "note_"),
    ("kernel", "kernel_"),
    ("shell", "shell_"),
];

pub struct KernelDb {
    conn: Mutex<Connection>,
}

impl KernelDb {
    pub fn open(path: &Path) -> Result<Self, KernelError> {
        let conn = Connection::open(path)
            .map_err(|e| KernelError::Db(format!("open {:?}: {e}", path.display())))?;
        let db = Self {
            conn: Mutex::new(conn),
        };
        db.init_schema()?;
        Ok(db)
    }

    /// 测试与内存模式
    pub fn open_in_memory() -> Result<Self, KernelError> {
        let conn = Connection::open_in_memory()
            .map_err(|e| KernelError::Db(format!("open in-memory: {e}")))?;
        let db = Self {
            conn: Mutex::new(conn),
        };
        db.init_schema()?;
        Ok(db)
    }

    fn init_schema(&self) -> Result<(), KernelError> {
        self.with_conn(|conn| {
            conn.execute(
                "CREATE TABLE IF NOT EXISTS kernel_migrations (
                    module    TEXT NOT NULL,
                    version   INTEGER NOT NULL,
                    applied_at TEXT NOT NULL DEFAULT (datetime('now')),
                    PRIMARY KEY (module, version)
                )",
                [],
            )
            .map_err(|e| KernelError::Db(e.to_string()))?;
            Ok(())
        })
    }

    /// 借出连接做模块私有查询（stats / 业务读写）
    pub fn with_conn<T>(
        &self,
        f: impl FnOnce(&Connection) -> Result<T, KernelError>,
    ) -> Result<T, KernelError> {
        let guard = self.conn.lock();
        f(&guard)
    }

    /// R5 校验：迁移 SQL 只准操作本模块前缀的表
    pub fn validate_sql_prefix(&self, module: &str, sql: &str) -> Result<(), KernelError> {
        let (_, own) = TABLE_PREFIXES
            .iter()
            .find(|(name, _)| *name == module)
            .ok_or_else(|| KernelError::UnknownModule(module.into()))?;
        for (name, prefix) in TABLE_PREFIXES {
            if *name != module && sql.contains(prefix) {
                return Err(KernelError::ForeignTable {
                    module: module.into(),
                    prefix: (*prefix).into(),
                });
            }
        }
        let _ = own; // own prefix 合法
        Ok(())
    }

    /// 幂等迁移：按 (module, version) 记账，重复调用无副作用（CI 守门测试 #2 的实现基础）
    pub fn migrate(&self, module: &str, version: i64, sql: &str) -> Result<(), KernelError> {
        self.validate_sql_prefix(module, sql)?;
        self.with_conn(|conn| {
            let applied: bool = conn
                .query_row(
                    "SELECT COUNT(*) FROM kernel_migrations WHERE module = ?1 AND version = ?2",
                    rusqlite::params![module, version],
                    |row| row.get::<_, i64>(0),
                )
                .map(|n| n > 0)
                .map_err(|e| KernelError::Db(e.to_string()))?;
            if applied {
                return Ok(());
            }
            conn.execute_batch(sql)
                .map_err(|e| KernelError::Db(format!("module {module} v{version}: {e}")))?;
            conn.execute(
                "INSERT INTO kernel_migrations (module, version) VALUES (?1, ?2)",
                rusqlite::params![module, version],
            )
            .map_err(|e| KernelError::Db(e.to_string()))?;
            Ok(())
        })
    }
}
