//! 记事本域：Markdown 笔记 + 多级分类。
//!
//! 依赖红线（R1）：只依赖 `ck-kernel`。表前缀 `note_`（R5）。
//! 分类用 `parent_id` 自引用支持任意层级（前端限制展示/创建深度，后端防环）；
//! 删除分类时不会删笔记，笔记自动上移到最近的存活祖先或「未分类」。

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use ck_kernel::{
    CommandEntry, DomainId, DomainModule, DomainStats, EventBus, KernelDb, KernelError, PaletteItem,
};
use rusqlite::{params, Connection};
use serde_json::{json, Value};

const MIGRATIONS: &[(i64, &str)] = &[
    (
        1,
        r#"
        CREATE TABLE IF NOT EXISTS note_categories (
            id         TEXT PRIMARY KEY,
            name       TEXT NOT NULL,
            parent_id  TEXT NOT NULL DEFAULT '',
            sort       INTEGER NOT NULL DEFAULT 0,
            created_at INTEGER NOT NULL DEFAULT 0
        );
        CREATE INDEX IF NOT EXISTS idx_note_categories_parent ON note_categories(parent_id, sort);
        CREATE TABLE IF NOT EXISTS note_items (
            id          TEXT PRIMARY KEY,
            title       TEXT NOT NULL DEFAULT '',
            content     TEXT NOT NULL DEFAULT '',
            category_id TEXT NOT NULL DEFAULT '',
            sort        INTEGER NOT NULL DEFAULT 0,
            created_at  INTEGER NOT NULL DEFAULT 0,
            updated_at  INTEGER NOT NULL DEFAULT 0
        );
        CREATE INDEX IF NOT EXISTS idx_note_items_category ON note_items(category_id);
        CREATE INDEX IF NOT EXISTS idx_note_items_updated ON note_items(updated_at DESC);
        "#,
    ),
];

fn bad(msg: impl Into<String>) -> KernelError {
    KernelError::Module(msg.into())
}

fn now_millis() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

static SEQ: AtomicU64 = AtomicU64::new(1);
fn uid() -> String {
    format!("{:x}-{:x}", now_millis(), SEQ.fetch_add(1, Ordering::Relaxed))
}

fn str_arg(args: &Value, key: &str) -> Result<String, KernelError> {
    args.get(key)
        .and_then(|v| v.as_str())
        .map(|s| s.to_string())
        .ok_or_else(|| bad(format!("缺少字段 {key}")))
}

fn opt_str(args: &Value, key: &str) -> Option<String> {
    args.get(key).and_then(|v| v.as_str()).map(|s| s.to_string())
}

fn opt_i64(args: &Value, key: &str) -> Option<i64> {
    args.get(key).and_then(|v| v.as_i64().or_else(|| v.as_str()?.parse().ok()))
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

fn cat_exists(conn: &Connection, id: &str) -> Result<bool, KernelError> {
    if id.is_empty() {
        return Ok(true);
    }
    let n: i64 = conn
        .query_row("SELECT COUNT(*) FROM note_categories WHERE id = ?1", [id], |r| r.get(0))
        .map_err(|e| KernelError::Db(e.to_string()))?;
    Ok(n > 0)
}

fn category_row(conn: &Connection, id: &str) -> Result<Option<(String, String)>, KernelError> {
    let mut stmt = conn
        .prepare("SELECT name, parent_id FROM note_categories WHERE id = ?1")
        .map_err(|e| KernelError::Db(e.to_string()))?;
    let mut rows = stmt
        .query([id])
        .map_err(|e| KernelError::Db(e.to_string()))?;
    if let Some(r) = rows.next().map_err(|e| KernelError::Db(e.to_string()))? {
        Ok(Some((
            r.get::<_, String>(0).map_err(|e| KernelError::Db(e.to_string()))?,
            r.get::<_, String>(1).map_err(|e| KernelError::Db(e.to_string()))?,
        )))
    } else {
        Ok(None)
    }
}

/// 收集某分类的整棵子树（含自身），用于删除分类时迁移笔记
fn subtree_ids(conn: &Connection, root: &str) -> Result<Vec<String>, KernelError> {
    let all: Vec<(String, String)> = conn
        .prepare("SELECT id, parent_id FROM note_categories")
        .map_err(|e| KernelError::Db(e.to_string()))?
        .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
        .map_err(|e| KernelError::Db(e.to_string()))?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| KernelError::Db(e.to_string()))?;
    let mut out = vec![root.to_string()];
    loop {
        let before = out.len();
        for (id, parent) in &all {
            if out.contains(parent) && !out.contains(id) {
                out.push(id.clone());
            }
        }
        if out.len() == before {
            break;
        }
    }
    Ok(out)
}

/// 校验 parent_id 合法且不会形成环（同时限制层级不超过 16，避免异常数据递归过深）
fn check_parent(conn: &Connection, id: &str, parent: &str) -> Result<(), KernelError> {
    if parent.is_empty() {
        return Ok(());
    }
    if parent == id {
        return Err(bad("分类不能以自己作为上级"));
    }
    if !cat_exists(conn, parent)? {
        return Err(bad("上级分类不存在"));
    }
    let mut cur = parent.to_string();
    for _ in 0..16 {
        if cur == id {
            return Err(bad("不能把分类移到自己的下级，会形成循环"));
        }
        match category_row(conn, &cur)? {
            Some((_, p)) if !p.is_empty() => cur = p,
            _ => return Ok(()),
        }
    }
    Err(bad("分类层级过深（最多 16 级）"))
}

fn note_json(r: &rusqlite::Row<'_>) -> rusqlite::Result<Value> {
    Ok(json!({
        "id": r.get::<_, String>(0)?,
        "title": r.get::<_, String>(1)?,
        "content": r.get::<_, String>(2)?,
        "categoryId": r.get::<_, String>(3)?,
        "sort": r.get::<_, i64>(4)?,
        "createdAt": r.get::<_, i64>(5)?,
        "updatedAt": r.get::<_, i64>(6)?,
    }))
}

const NOTE_COLS: &str = "id, title, content, category_id, sort, created_at, updated_at";

fn get_note(conn: &Connection, id: &str) -> Result<Value, KernelError> {
    let sql = format!("SELECT {NOTE_COLS} FROM note_items WHERE id = ?1");
    let mut stmt = conn.prepare(&sql).map_err(|e| KernelError::Db(e.to_string()))?;
    let mut rows = stmt.query([id]).map_err(|e| KernelError::Db(e.to_string()))?;
    if let Some(r) = rows.next().map_err(|e| KernelError::Db(e.to_string()))? {
        note_json(r).map_err(|e| KernelError::Db(e.to_string()))
    } else {
        Err(bad("笔记不存在"))
    }
}

struct Handle {
    db: Arc<KernelDb>,
}

impl Handle {
    fn category_list(&self, _args: &Value) -> Result<Value, KernelError> {
        let items = self.db.with_conn(|conn| {
            let mut stmt = conn
                .prepare("SELECT id, name, parent_id, sort FROM note_categories ORDER BY sort ASC, created_at ASC, name ASC")
                .map_err(|e| KernelError::Db(e.to_string()))?;
            let cats = stmt
                .query_map([], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, i64>(3)?,
                    ))
                })
                .map_err(|e| KernelError::Db(e.to_string()))?
                .collect::<Result<Vec<_>, _>>()
                .map_err(|e| KernelError::Db(e.to_string()))?;
            let mut own: std::collections::HashMap<String, u64> =
                std::collections::HashMap::new();
            let mut stmt2 = conn
                .prepare("SELECT category_id, COUNT(*) FROM note_items GROUP BY category_id")
                .map_err(|e| KernelError::Db(e.to_string()))?;
            let rows = stmt2
                .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)? as u64)))
                .map_err(|e| KernelError::Db(e.to_string()))?;
            for r in rows {
                let (cid, n) = r.map_err(|e| KernelError::Db(e.to_string()))?;
                own.insert(cid, n);
            }
            // 分类总数 = 自身 + 所有下级分类的笔记数（用于侧栏显示）
            let mut totals: std::collections::HashMap<String, u64> =
                std::collections::HashMap::new();
            for (id, _, _, _) in &cats {
                let ids = subtree_ids(conn, id)?;
                let t: u64 = ids.iter().map(|x| own.get(x).copied().unwrap_or(0)).sum();
                totals.insert(id.clone(), t);
            }
            let out: Vec<Value> = cats
                .iter()
                .map(|(id, name, parent, sort)| {
                    json!({
                        "id": id,
                        "name": name,
                        "parentId": parent,
                        "sort": sort,
                        "count": own.get(id).copied().unwrap_or(0),
                        "total": totals.get(id).copied().unwrap_or(0),
                    })
                })
                .collect();
            Ok::<Value, KernelError>(json!({ "items": out }))
        })?;
        Ok(items)
    }

    fn category_save(&self, args: &Value) -> Result<Value, KernelError> {
        let id = opt_str(args, "id").unwrap_or_default();
        let parent = opt_str(args, "parentId").unwrap_or_default();
        let sort = opt_i64(args, "sort").unwrap_or(0);
        let out = self.db.with_conn(|conn| {
            let old = if id.is_empty() {
                None
            } else {
                category_row(conn, &id)?
            };
            if !id.is_empty() && old.is_none() {
                return Err(bad("分类不存在"));
            }
            let name = match opt_str(args, "name") {
                Some(n) => {
                    let n = n.trim().to_string();
                    if n.is_empty() {
                        return Err(bad("分类名称不能为空"));
                    }
                    if n.len() > 80 {
                        return Err(bad("分类名称不能超过 80 字"));
                    }
                    n
                }
                None => old.as_ref().map(|(n, _)| n.clone()).unwrap_or_default(),
            };
            let real_parent = if args.get("parentId").is_some() {
                parent.clone()
            } else {
                old.as_ref().map(|(_, p)| p.clone()).unwrap_or_default()
            };
            check_parent(conn, &id, &real_parent)?;
            if id.is_empty() {
                let new_id = uid();
                conn.execute(
                    "INSERT INTO note_categories (id, name, parent_id, sort, created_at) VALUES (?1, ?2, ?3, ?4, ?5)",
                    params![new_id, name, real_parent, sort, now_millis()],
                )
                .map_err(|e| KernelError::Db(e.to_string()))?;
                Ok(json!({ "id": new_id, "name": name, "parentId": real_parent, "sort": sort }))
            } else {
                conn.execute(
                    "UPDATE note_categories SET name = ?1, parent_id = ?2, sort = ?3 WHERE id = ?4",
                    params![name, real_parent, sort, id],
                )
                .map_err(|e| KernelError::Db(e.to_string()))?;
                Ok(json!({ "id": id, "name": name, "parentId": real_parent, "sort": sort }))
            }
        })?;
        Ok(out)
    }

    fn category_delete(&self, args: &Value) -> Result<Value, KernelError> {
        let id = str_arg(args, "id")?;
        let out = self.db.with_conn(|conn| {
            let row = category_row(conn, &id)?;
            let parent = row.ok_or_else(|| bad("分类不存在"))?.1;
            let ids = subtree_ids(conn, &id)?;
            let fallback = if parent.is_empty() || ids.contains(&parent) {
                String::new()
            } else {
                parent
            };
            let marks: Vec<String> = (0..ids.len()).map(|_| "?".to_string()).collect();
            let sql = format!(
                "UPDATE note_items SET category_id = ?1 WHERE category_id IN ({})",
                marks.join(",")
            );
            let mut p: Vec<rusqlite::types::Value> = vec![fallback.clone().into()];
            p.extend(ids.iter().map(|s| s.clone().into()));
            let moved = conn
                .execute(&sql, rusqlite::params_from_iter(p))
                .map_err(|e| KernelError::Db(e.to_string()))? as u64;
            let sql_del = format!(
                "DELETE FROM note_categories WHERE id IN ({})",
                marks.join(",")
            );
            let deleted = conn
                .execute(
                    &sql_del,
                    rusqlite::params_from_iter(ids.iter().map(|s| s.as_str())),
                )
                .map_err(|e| KernelError::Db(e.to_string()))? as u64;
            Ok(json!({ "moved": moved, "deleted": deleted, "fallback": fallback }))
        })?;
        Ok(out)
    }

    fn note_list(&self, args: &Value) -> Result<Value, KernelError> {
        let cat_filter = opt_str(args, "categoryId").unwrap_or_default();
        let q = opt_str(args, "q").unwrap_or_default().trim().to_lowercase();
        let items = self.db.with_conn(|conn| {
            let cats = if cat_filter.is_empty() {
                Vec::new()
            } else {
                subtree_ids(conn, &cat_filter)?
            };
            let sql = format!("SELECT {NOTE_COLS} FROM note_items ORDER BY updated_at DESC, id DESC");
            let mut stmt = conn.prepare(&sql).map_err(|e| KernelError::Db(e.to_string()))?;
            let rows = stmt
                .query_map([], note_json)
                .map_err(|e| KernelError::Db(e.to_string()))?;
            let mut out = Vec::new();
            for r in rows {
                let v = r.map_err(|e| KernelError::Db(e.to_string()))?;
                if !cats.is_empty() && !cats.contains(&v["categoryId"].as_str().unwrap_or("").to_string()) {
                    continue;
                }
                if !q.is_empty() {
                    let title = v["title"].as_str().unwrap_or("").to_lowercase();
                    let content = v["content"].as_str().unwrap_or("").to_lowercase();
                    if !title.contains(&q) && !content.contains(&q) {
                        continue;
                    }
                }
                out.push(v);
            }
            Ok::<Value, KernelError>(json!({ "items": out }))
        })?;
        Ok(items)
    }

    fn note_get(&self, args: &Value) -> Result<Value, KernelError> {
        let id = str_arg(args, "id")?;
        let item = self.db.with_conn(|conn| get_note(conn, &id))?;
        Ok(json!({ "item": item }))
    }

    fn note_create(&self, args: &Value) -> Result<Value, KernelError> {
        let title = opt_str(args, "title").unwrap_or_default();
        let content = opt_str(args, "content").unwrap_or_default();
        let cat = opt_str(args, "categoryId").unwrap_or_default();
        let item = self.db.with_conn(|conn| {
            if !cat_exists(conn, &cat)? {
                return Err(bad("分类不存在"));
            }
            let id = uid();
            let ts = now_millis();
            conn.execute(
                "INSERT INTO note_items (id, title, content, category_id, sort, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, 0, ?5, ?5)",
                params![id, title, content, cat, ts],
            )
            .map_err(|e| KernelError::Db(e.to_string()))?;
            get_note(conn, &id)
        })?;
        Ok(json!({ "item": item }))
    }

    fn note_update(&self, args: &Value) -> Result<Value, KernelError> {
        let id = str_arg(args, "id")?;
        let item = self.db.with_conn(|conn| {
            let current = get_note(conn, &id)?;
            let title = opt_str(args, "title")
                .unwrap_or_else(|| current["title"].as_str().unwrap_or("").to_string());
            let content = opt_str(args, "content")
                .unwrap_or_else(|| current["content"].as_str().unwrap_or("").to_string());
            let cat = opt_str(args, "categoryId")
                .unwrap_or_else(|| current["categoryId"].as_str().unwrap_or("").to_string());
            if !cat_exists(conn, &cat)? {
                return Err(bad("分类不存在"));
            }
            let sort = opt_i64(args, "sort").unwrap_or_else(|| current["sort"].as_i64().unwrap_or(0));
            conn.execute(
                "UPDATE note_items SET title = ?1, content = ?2, category_id = ?3, sort = ?4, updated_at = ?5 WHERE id = ?6",
                params![title, content, cat, sort, now_millis(), id],
            )
            .map_err(|e| KernelError::Db(e.to_string()))?;
            get_note(conn, &id)
        })?;
        Ok(json!({ "item": item }))
    }

    fn note_delete(&self, args: &Value) -> Result<Value, KernelError> {
        let id = str_arg(args, "id")?;
        self.db.with_conn(|conn| {
            conn.execute("DELETE FROM note_items WHERE id = ?1", [id])
                .map_err(|e| KernelError::Db(e.to_string()))?;
            Ok::<(), KernelError>(())
        })?;
        Ok(json!({ "ok": true }))
    }
}

pub struct NotesModule {
    handle: Arc<Handle>,
}

impl NotesModule {
    pub fn new(db: Arc<KernelDb>, _bus: Arc<EventBus>) -> Self {
        Self {
            handle: Arc::new(Handle { db }),
        }
    }
}

impl DomainModule for NotesModule {
    fn id(&self) -> DomainId {
        DomainId::Notes
    }

    fn migrate(&self, db: &KernelDb) -> Result<(), KernelError> {
        for (version, sql) in MIGRATIONS {
            db.migrate("notes", *version, sql)?;
        }
        Ok(())
    }

    fn stats(&self, db: &KernelDb) -> Result<DomainStats, KernelError> {
        let count = db.with_conn(|conn| {
            conn.query_row("SELECT COUNT(*) FROM note_items", [], |r| r.get::<_, u64>(0))
                .map_err(|e| KernelError::Db(e.to_string()))
        })?;
        Ok(DomainStats {
            count,
            status: "idle".into(),
        })
    }

    fn palette(&self, query: &str) -> Vec<PaletteItem> {
        let q = query.trim().to_lowercase();
        if q.is_empty() {
            return Vec::new();
        }
        self.handle
            .db
            .with_conn(|conn| {
                let mut stmt = conn
                    .prepare("SELECT id, title, content FROM note_items ORDER BY updated_at DESC LIMIT 100")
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
                for r in rows {
                    let (id, title, content) = r.map_err(|e| KernelError::Db(e.to_string()))?;
                    if title.to_lowercase().contains(&q) || content.to_lowercase().contains(&q) {
                        let excerpt: String = content.chars().take(60).collect();
                        out.push(PaletteItem {
                            id: format!("notes:{id}"),
                            kind: "entity".into(),
                            title: if title.is_empty() { "(无标题)".to_string() } else { title },
                            subtitle: if excerpt.is_empty() { None } else { Some(excerpt) },
                        });
                        if out.len() >= 8 {
                            break;
                        }
                    }
                }
                Ok::<Vec<PaletteItem>, KernelError>(out)
            })
            .unwrap_or_default()
    }

    fn commands(&self) -> Vec<CommandEntry> {
        vec![
            wrap("category_list", {
                let h = self.handle.clone();
                move |a| h.category_list(&a)
            }),
            wrap("category_save", {
                let h = self.handle.clone();
                move |a| h.category_save(&a)
            }),
            wrap("category_delete", {
                let h = self.handle.clone();
                move |a| h.category_delete(&a)
            }),
            wrap("note_list", {
                let h = self.handle.clone();
                move |a| h.note_list(&a)
            }),
            wrap("note_get", {
                let h = self.handle.clone();
                move |a| h.note_get(&a)
            }),
            wrap("note_create", {
                let h = self.handle.clone();
                move |a| h.note_create(&a)
            }),
            wrap("note_update", {
                let h = self.handle.clone();
                move |a| h.note_update(&a)
            }),
            wrap("note_delete", {
                let h = self.handle.clone();
                move |a| h.note_delete(&a)
            }),
        ]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn module() -> (NotesModule, Arc<KernelDb>) {
        let db = Arc::new(KernelDb::open_in_memory().unwrap());
        let bus = Arc::new(EventBus::new());
        let m = NotesModule::new(db.clone(), bus);
        m.migrate(&db).unwrap();
        (m, db)
    }

    fn call(m: &NotesModule, name: &str, args: Value) -> Value {
        (m.commands()
            .into_iter()
            .find(|c| c.name == name)
            .unwrap()
            .handler)(args)
            .unwrap()
    }

    #[test]
    fn multi_level_categories_and_cycle_guard() {
        let (m, _) = module();
        let l1 = call(&m, "category_save", json!({ "name": "一级" }));
        let l2 = call(
            &m,
            "category_save",
            json!({ "name": "二级", "parentId": l1["id"] }),
        );
        let l3 = call(
            &m,
            "category_save",
            json!({ "name": "三级", "parentId": l2["id"] }),
        );
        assert_eq!(l3["parentId"], l2["id"]);

        // 把一级挂到三级下面会形成环，必须拒绝
        let cmd = m
            .commands()
            .into_iter()
            .find(|c| c.name == "category_save")
            .unwrap();
        let err = (cmd.handler)(json!({ "id": l1["id"], "parentId": l3["id"] }))
            .unwrap_err();
        assert!(err.to_string().contains("循环"), "{err}");

        let list = call(&m, "category_list", json!({}));
        assert_eq!(list["items"].as_array().unwrap().len(), 3);
    }

    #[test]
    fn deleting_category_keeps_notes_and_moves_to_parent() {
        let (m, _) = module();
        let l1 = call(&m, "category_save", json!({ "name": "父" }));
        let l2 = call(
            &m,
            "category_save",
            json!({ "name": "子", "parentId": l1["id"] }),
        );
        let note = call(
            &m,
            "note_create",
            json!({ "title": "你好", "content": "# 标题", "categoryId": l2["id"] }),
        );
        let res = call(&m, "category_delete", json!({ "id": l2["id"] }));
        assert_eq!(res["moved"], 1);
        assert_eq!(res["deleted"], 1);
        let got = call(&m, "note_get", json!({ "id": note["item"]["id"] }));
        assert_eq!(got["item"]["categoryId"], l1["id"]);
        assert_eq!(got["item"]["content"], "# 标题");
    }

    #[test]
    fn note_list_filters_by_ancestor_and_query() {
        let (m, _) = module();
        let l1 = call(&m, "category_save", json!({ "name": "工作" }));
        let l2 = call(
            &m,
            "category_save",
            json!({ "name": "项目", "parentId": l1["id"] }),
        );
        call(&m, "note_create", json!({ "title": "会议纪要", "content": "A", "categoryId": l2["id"] }));
        call(&m, "note_create", json!({ "title": "随记", "content": "B" }));

        let list = call(&m, "note_list", json!({ "categoryId": l1["id"] }));
        assert_eq!(list["items"].as_array().unwrap().len(), 1);
        let list = call(&m, "note_list", json!({ "q": "随记" }));
        assert_eq!(list["items"].as_array().unwrap().len(), 1);
        let all = call(&m, "note_list", json!({}));
        assert_eq!(all["items"].as_array().unwrap().len(), 2);
    }

    #[test]
    fn stats_and_palette_read_notes() {
        let (m, db) = module();
        call(&m, "note_create", json!({ "title": "食谱", "content": "放点盐" }));
        assert_eq!(m.stats(&db).unwrap().count, 1);
        let hits = m.palette("食谱");
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].title, "食谱");
    }
}
