//! 剪藏域：把 ClippingsAPP 同步到 Gitee / GitHub 的剪藏「只读镜像」读到本地来用。
//!
//! 数据契约（与 ClippingsAPP 的 `lib/store.dart::buildSyncPayload` 一致）：
//! 远端是**一个 JSON 文件**（默认 `clippings/backup.json`），经 Contents API 以 base64 存放：
//! ```json
//! {
//!   "app": "clippings", "formatVersion": 1, "exportedAt": "ISO",
//!   "clips": [{ "id","type","title","summary","source","url","domain",
//!               "tags":[], "createdAt", "imageFileName", "readCount" }],
//!   "tags":  [{ "name","color","sort" }],
//!   "settings": { … },
//!   "images": ["x.jpg", …]     // 只有文件名，二进制不在云端
//! }
//! ```
//!
//! 为什么是只读：ClippingsAPP 那边是"手机采集 → 推备份"的单向流；ConsoleKit 只负责看，
//! 回写会让两端的写入互相覆盖（Contents API 没有合并语义，只有整文件覆盖 + sha 乐观锁）。
//!
//! 依赖红线（R1）：只依赖 `ck-kernel`。表前缀 `clip_`（R5）。

use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use base64::Engine as _;
use ck_kernel::{CommandEntry, DomainId, DomainModule, DomainStats, EventBus, KernelDb, KernelError};

/// 公开的默认仓库（token 绝不写进代码）。
const DEFAULT_PLATFORM: &str = "gitee";
const DEFAULT_OWNER: &str = "milay";
const DEFAULT_REPO: &str = "clippings-storage";
const DEFAULT_BRANCH: &str = "master";
const DEFAULT_PATH: &str = "clippings/backup.json";

const MIGRATIONS: &[(i64, &str)] = &[(
    1,
    r#"
    CREATE TABLE IF NOT EXISTS clip_items (
        id          TEXT PRIMARY KEY,
        kind        TEXT NOT NULL,
        title       TEXT NOT NULL,
        summary     TEXT NOT NULL DEFAULT '',
        source      TEXT NOT NULL DEFAULT '',
        url         TEXT NOT NULL DEFAULT '',
        domain      TEXT NOT NULL DEFAULT '',
        tags        TEXT NOT NULL DEFAULT '[]',
        created_at  TEXT NOT NULL DEFAULT '',
        image_file  TEXT,
        read_count  INTEGER NOT NULL DEFAULT 0,
        synced_at   INTEGER NOT NULL DEFAULT 0
    );
    CREATE INDEX IF NOT EXISTS idx_clip_items_created ON clip_items(created_at);
    CREATE INDEX IF NOT EXISTS idx_clip_items_domain ON clip_items(domain);
    CREATE TABLE IF NOT EXISTS clip_tags (
        name  TEXT PRIMARY KEY,
        color INTEGER NOT NULL DEFAULT 0,
        sort  INTEGER NOT NULL DEFAULT 0
    );
    CREATE TABLE IF NOT EXISTS clip_settings (
        k TEXT PRIMARY KEY,
        v TEXT NOT NULL
    );
    CREATE TABLE IF NOT EXISTS clip_sync_log (
        id      INTEGER PRIMARY KEY AUTOINCREMENT,
        at      INTEGER NOT NULL,
        status  TEXT NOT NULL,
        detail  TEXT NOT NULL DEFAULT '',
        added   INTEGER NOT NULL DEFAULT 0,
        updated INTEGER NOT NULL DEFAULT 0,
        total   INTEGER NOT NULL DEFAULT 0
    );
    "#,
)];

fn now_millis() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn str_arg(args: &serde_json::Value, key: &str) -> Result<String, KernelError> {
    args.get(key)
        .and_then(|v| v.as_str())
        .map(|s| s.to_string())
        .ok_or_else(|| KernelError::Module(format!("missing {key}")))
}

pub struct ClippingsHandle {
    db: Arc<KernelDb>,
    bus: Arc<EventBus>,
    data_dir: std::path::PathBuf,
    /// 本地配置只灌一次（构造函数里表还不存在，必须等迁移跑完再读文件）
    bootstrapped: std::sync::atomic::AtomicBool,
}

impl ClippingsHandle {
    fn setting(&self, key: &str) -> Option<String> {
        self.db
            .with_conn(|conn| {
                conn.query_row("SELECT v FROM clip_settings WHERE k=?1", [key], |r| {
                    r.get::<_, String>(0)
                })
                .map_err(|e| KernelError::Db(e.to_string()))
            })
            .ok()
    }

    fn setting_or(&self, key: &str, fallback: &str) -> String {
        self.setting(key)
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty())
            .unwrap_or_else(|| fallback.to_string())
    }

    fn set_setting(&self, key: &str, value: &str) -> Result<(), KernelError> {
        self.db.with_conn(|conn| {
            conn.execute(
                "INSERT INTO clip_settings (k, v) VALUES (?1, ?2)
                 ON CONFLICT(k) DO UPDATE SET v=excluded.v",
                rusqlite::params![key, value],
            )
            .map_err(|e| KernelError::Db(e.to_string()))?;
            Ok(())
        })
    }

    /// 仓库配置：token 单独存，界面上只回「有没有 / 尾号 4 位」
    fn config_json(&self) -> serde_json::Value {
        self.ensure_bootstrap();
        let token = self.setting("token").unwrap_or_default();
        serde_json::json!({
            "platform": self.setting_or("platform", DEFAULT_PLATFORM),
            "owner": self.setting_or("owner", DEFAULT_OWNER),
            "repo": self.setting_or("repo", DEFAULT_REPO),
            "branch": self.setting_or("branch", DEFAULT_BRANCH),
            "path": self.setting_or("path", DEFAULT_PATH),
            "apiBase": self.setting("apiBase").unwrap_or_default(),
            "hasToken": !token.trim().is_empty(),
            "tokenTail": if token.len() >= 4 { token[token.len() - 4..].to_string() } else { String::new() },
        })
    }

    fn repo_label(&self) -> String {
        let c = self.config_json();
        let owner = c["owner"].as_str().unwrap_or("");
        let repo = c["repo"].as_str().unwrap_or("");
        let branch = c["branch"].as_str().unwrap_or("");
        let platform = if c["platform"].as_str() == Some("github") { "GitHub" } else { "Gitee" };
        format!("{platform} · {owner}/{repo}@{branch}")
    }

    /// 构造 Contents API 的 URL（Gitee v5 / GitHub v3 的路径形状一致，鉴权方式不同）
    fn content_url(&self, cfg: &serde_json::Value, with_token: bool) -> String {
        let platform = cfg["platform"].as_str().unwrap_or(DEFAULT_PLATFORM);
        let owner = cfg["owner"].as_str().unwrap_or("");
        let repo = cfg["repo"].as_str().unwrap_or("");
        let branch = cfg["branch"].as_str().unwrap_or("main");
        let path = cfg["path"]
            .as_str()
            .filter(|p| !p.trim().is_empty())
            .unwrap_or(DEFAULT_PATH);
        let encoded: Vec<String> = path
            .split('/')
            .filter(|s| !s.is_empty())
            .map(urlencode)
            .collect();
        let path = encoded.join("/");
        // 自建 Gitee / GitHub Enterprise / 本地联调：apiBase 覆盖官方根地址
        let custom = self.setting("apiBase").unwrap_or_default();
        let custom = custom.trim().trim_end_matches('/').to_string();
        if platform == "github" {
            let root = if custom.is_empty() {
                "https://api.github.com".to_string()
            } else {
                custom
            };
            format!(
                "{root}/repos/{owner}/{repo}/contents/{path}?ref={}",
                urlencode(branch)
            )
        } else {
            let root = if custom.is_empty() {
                "https://gitee.com/api/v5".to_string()
            } else {
                custom
            };
            let base = format!("{root}/repos/{owner}/{repo}/contents/{path}");
            if with_token {
                let token = self.setting("token").unwrap_or_default();
                if token.trim().is_empty() {
                    format!("{base}?ref={}", urlencode(branch))
                } else {
                    format!(
                        "{base}?access_token={}&ref={}",
                        urlencode(token.trim()),
                        urlencode(branch)
                    )
                }
            } else {
                format!("{base}?ref={}", urlencode(branch))
            }
        }
    }

    /// 拉远端 → 解析 → 落库。返回 {added, updated, removed, total, exportedAt}
    fn refresh(&self) -> Result<serde_json::Value, KernelError> {
        let cfg = self.config_json();
        if cfg["owner"].as_str().unwrap_or("").trim().is_empty()
            || cfg["repo"].as_str().unwrap_or("").trim().is_empty()
        {
            return Err(KernelError::Module("还没配置剪藏仓库".into()));
        }
        let url = self.content_url(&cfg, true);
        let platform = cfg["platform"].as_str().unwrap_or(DEFAULT_PLATFORM);
        let token = self.setting("token").unwrap_or_default();

        let mut req = ureq::get(&url).header("Accept", "application/json");
        req = if platform == "github" {
            req.header("Accept", "application/vnd.github+json")
                .header("User-Agent", "ConsoleKit-clippings")
        } else {
            req.header("User-Agent", "ConsoleKit-clippings")
        };
        if platform == "github" && !token.trim().is_empty() {
            req = req.header("Authorization", &format!("Bearer {}", token.trim()));
        }

        let payload = match req.call() {
            Ok(mut r) => {
                let v: serde_json::Value = r
                    .body_mut()
                    .read_json()
                    .map_err(|e| KernelError::Module(format!("返回不是 JSON：{e}")))?;
                // Contents API：{ content: base64, encoding: "base64", sha }
                // ⚠ Gitee 对「路径不存在」返回的是 200 + `[]`（不是 404），
                // 所以这里必须自己识别空响应，否则会报"没有 content 字段"这种内部黑话。
                let Some(raw) = v.get("content").and_then(|c| c.as_str()) else {
                    let path = cfg["path"].as_str().unwrap_or(DEFAULT_PATH);
                    return Err(KernelError::Module(format!(
                        "远端还没有 {path} —— 先在 ClippingsAPP 里点「同步到云端」再回来刷新"
                    )));
                };
                let bytes = base64::engine::general_purpose::STANDARD
                    .decode(raw.split_whitespace().collect::<String>())
                    .map_err(|e| KernelError::Module(format!("base64 解码失败：{e}")))?;
                String::from_utf8_lossy(&bytes).to_string()
            }
            Err(ureq::Error::StatusCode(code)) => {
                let path = cfg["path"].as_str().unwrap_or(DEFAULT_PATH);
                let hint = match code {
                    401 => "Token 无效或已过期",
                    403 => "Token 没有读权限（私有库要确认令牌对它有 repo 权限）",
                    // 404 多半不是错误，而是"手机端还没推过"，给一句能照着做的提示
                    404 => {
                        return Err(KernelError::Module(format!(
                            "远端还没有 {path} —— 先在 ClippingsAPP 里点「同步到云端」再回来刷新"
                        )))
                    }
                    _ => "读取远端失败",
                };
                self.log_sync("error", hint, 0, 0, 0);
                return Err(KernelError::Module(format!("HTTP {code}：{hint}")));
            }
            Err(e) => {
                let msg = format!("连不上仓库：{e}");
                self.log_sync("error", &msg, 0, 0, 0);
                return Err(KernelError::Module(msg));
            }
        };

        let body: serde_json::Value = serde_json::from_str(&payload)
            .map_err(|e| KernelError::Module(format!("剪藏文件解析失败：{e}")))?;
        let stats = self.apply_payload(&body)?;
        let total = stats["total"].as_u64().unwrap_or(0);
        let exported_at = stats["exportedAt"].as_str().unwrap_or("").to_string();
        let added = stats["added"].as_u64().unwrap_or(0);
        let updated = stats["updated"].as_u64().unwrap_or(0);
        self.log_sync("ok", &exported_at, added, updated, total);
        self.bus.publish(
            "clippings.synced",
            &serde_json::json!({ "total": total, "added": added, "updated": updated }),
        );
        Ok(serde_json::json!({
            "added": added, "updated": updated,
            "removed": stats["removed"].as_u64().unwrap_or(0),
            "total": total, "exportedAt": exported_at,
            "repo": self.repo_label(),
        }))
    }

    /// 解析同步载荷并落库（纯数据部分，不碰网络 —— 单测直接喂 JSON）
    fn apply_payload(&self, body: &serde_json::Value) -> Result<serde_json::Value, KernelError> {
        if body.get("app").and_then(|a| a.as_str()) != Some("clippings") {
            return Err(KernelError::Module(
                "这个文件不是 ClippingsAPP 的同步产物（缺 app=clippings）".into(),
            ));
        }

        let clips = body
            .get("clips")
            .and_then(|c| c.as_array())
            .cloned()
            .unwrap_or_default();
        let tags = body
            .get("tags")
            .and_then(|t| t.as_array())
            .cloned()
            .unwrap_or_default();
        let exported_at = body
            .get("exportedAt")
            .and_then(|t| t.as_str())
            .unwrap_or("")
            .to_string();

        let now = now_millis();
        let mut added = 0u64;
        let mut updated = 0u64;

        self.db.with_conn(|conn| {
            conn.execute("BEGIN IMMEDIATE", [])
                .map_err(|e| KernelError::Db(e.to_string()))?;
            let mut keep: Vec<String> = Vec::with_capacity(clips.len());
            for clip in &clips {
                let id = clip.get("id").and_then(|v| v.as_str()).unwrap_or("");
                if id.is_empty() {
                    continue;
                }
                keep.push(id.to_string());
                let tags_json = clip
                    .get("tags")
                    .map(|t| t.to_string())
                    .unwrap_or_else(|| "[]".into());
                let exists: i64 = conn
                    .query_row("SELECT COUNT(*) FROM clip_items WHERE id=?1", [id], |r| r.get(0))
                    .unwrap_or(0);
                conn.execute(
                    "INSERT INTO clip_items
                       (id, kind, title, summary, source, url, domain, tags, created_at, image_file, read_count, synced_at)
                     VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12)
                     ON CONFLICT(id) DO UPDATE SET
                       kind=excluded.kind, title=excluded.title, summary=excluded.summary,
                       source=excluded.source, url=excluded.url, domain=excluded.domain,
                       tags=excluded.tags, created_at=excluded.created_at,
                       image_file=excluded.image_file, read_count=excluded.read_count,
                       synced_at=excluded.synced_at",
                    rusqlite::params![
                        id,
                        clip.get("type").and_then(|v| v.as_str()).unwrap_or("text"),
                        clip.get("title").and_then(|v| v.as_str()).unwrap_or(""),
                        clip.get("summary").and_then(|v| v.as_str()).unwrap_or(""),
                        clip.get("source").and_then(|v| v.as_str()).unwrap_or(""),
                        clip.get("url").and_then(|v| v.as_str()).unwrap_or(""),
                        clip.get("domain").and_then(|v| v.as_str()).unwrap_or(""),
                        tags_json,
                        clip.get("createdAt").and_then(|v| v.as_str()).unwrap_or(""),
                        clip.get("imageFileName").and_then(|v| v.as_str()),
                        clip.get("readCount").and_then(|v| v.as_i64()).unwrap_or(0),
                        now,
                    ],
                )
                .map_err(|e| KernelError::Db(e.to_string()))?;
                if exists > 0 {
                    updated += 1;
                } else {
                    added += 1;
                }
            }

            // 远端是唯一真相：删掉这次没出现的（用户在手机上删了，这里同步消失）
            let mut removed = 0u64;
            let existing: Vec<String> = {
                let mut stmt = conn
                    .prepare("SELECT id FROM clip_items")
                    .map_err(|e| KernelError::Db(e.to_string()))?;
                let rows = stmt
                    .query_map([], |r| r.get::<_, String>(0))
                    .map_err(|e| KernelError::Db(e.to_string()))?;
                rows.collect::<Result<Vec<_>, _>>()
                    .map_err(|e| KernelError::Db(e.to_string()))?
            };
            for id in existing {
                if !keep.contains(&id) {
                    conn.execute("DELETE FROM clip_items WHERE id=?1", [&id])
                        .map_err(|e| KernelError::Db(e.to_string()))?;
                    removed += 1;
                }
            }

            // 标签表整表刷新（几十条量级，直接重建最简单）
            conn.execute("DELETE FROM clip_tags", [])
                .map_err(|e| KernelError::Db(e.to_string()))?;
            for tag in &tags {
                let name = tag.get("name").and_then(|v| v.as_str()).unwrap_or("");
                if name.is_empty() {
                    continue;
                }
                conn.execute(
                    "INSERT OR REPLACE INTO clip_tags (name, color, sort) VALUES (?1,?2,?3)",
                    rusqlite::params![
                        name,
                        tag.get("color").and_then(|v| v.as_i64()).unwrap_or(0),
                        tag.get("sort").and_then(|v| v.as_i64()).unwrap_or(0),
                    ],
                )
                .map_err(|e| KernelError::Db(e.to_string()))?;
            }

            conn.execute("COMMIT", [])
                .map_err(|e| KernelError::Db(e.to_string()))?;
            Ok(serde_json::json!({
                "added": added, "updated": updated, "removed": removed,
                "total": keep.len(), "exportedAt": exported_at,
            }))
        })
    }

    fn log_sync(&self, status: &str, detail: &str, added: u64, updated: u64, total: u64) {
        let detail: String = detail.chars().take(300).collect();
        let _ = self.db.with_conn(|conn| {
            conn.execute(
                "INSERT INTO clip_sync_log (at, status, detail, added, updated, total) VALUES (?1,?2,?3,?4,?5,?6)",
                rusqlite::params![now_millis(), status, detail, added, updated, total],
            )
            .map_err(|e| KernelError::Db(e.to_string()))?;
            // 只留最近 50 条
            conn.execute(
                "DELETE FROM clip_sync_log WHERE id NOT IN (SELECT id FROM clip_sync_log ORDER BY id DESC LIMIT 50)",
                [],
            )
            .map_err(|e| KernelError::Db(e.to_string()))?;
            Ok(())
        });
    }

    fn last_sync(&self) -> serde_json::Value {
        self.db
            .with_conn(|conn| {
                conn.query_row(
                    "SELECT at, status, detail, added, updated, total FROM clip_sync_log ORDER BY id DESC LIMIT 1",
                    [],
                    |r| {
                        Ok(serde_json::json!({
                            "at": r.get::<_, i64>(0)?,
                            "status": r.get::<_, String>(1)?,
                            "detail": r.get::<_, String>(2)?,
                            "added": r.get::<_, i64>(3)?,
                            "updated": r.get::<_, i64>(4)?,
                            "total": r.get::<_, i64>(5)?,
                        }))
                    },
                )
                .map_err(|e| KernelError::Db(e.to_string()))
            })
            .unwrap_or(serde_json::Value::Null)
    }

    /// 列表：可按关键词 / 标签 / 类型过滤，返回条目 + 标签 + 概览
    fn list(&self, args: &serde_json::Value) -> Result<serde_json::Value, KernelError> {
        let query = args
            .get("query")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim()
            .to_lowercase();
        let tag = args
            .get("tag")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim()
            .to_string();
        let kind = args
            .get("kind")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim()
            .to_string();

        let rows: Vec<serde_json::Value> = self
            .db
            .with_conn(|conn| {
                let mut stmt = conn
                    .prepare(
                        "SELECT id, kind, title, summary, source, url, domain, tags, created_at, image_file, read_count
                         FROM clip_items ORDER BY created_at DESC",
                    )
                    .map_err(|e| KernelError::Db(e.to_string()))?;
                let mapped = stmt
                    .query_map([], |r| {
                        let tags_raw: String = r.get(7)?;
                        let tags: Vec<String> =
                            serde_json::from_str(&tags_raw).unwrap_or_default();
                        Ok(serde_json::json!({
                            "id": r.get::<_, String>(0)?,
                            "kind": r.get::<_, String>(1)?,
                            "title": r.get::<_, String>(2)?,
                            "summary": r.get::<_, String>(3)?,
                            "source": r.get::<_, String>(4)?,
                            "url": r.get::<_, String>(5)?,
                            "domain": r.get::<_, String>(6)?,
                            "tags": tags,
                            "createdAt": r.get::<_, String>(8)?,
                            "imageFileName": r.get::<_, Option<String>>(9)?,
                            "readCount": r.get::<_, i64>(10)?,
                        }))
                    })
                    .map_err(|e| KernelError::Db(e.to_string()))?;
                mapped
                    .collect::<Result<Vec<_>, _>>()
                    .map_err(|e| KernelError::Db(e.to_string()))
            })?;

        let all_count = rows.len();
        let items: Vec<serde_json::Value> = rows
            .into_iter()
            .filter(|it| {
                if !kind.is_empty() && it["kind"].as_str() != Some(kind.as_str()) {
                    return false;
                }
                if !tag.is_empty() {
                    let has = it["tags"]
                        .as_array()
                        .map(|a| a.iter().any(|t| t.as_str() == Some(tag.as_str())))
                        .unwrap_or(false);
                    if !has {
                        return false;
                    }
                }
                if !query.is_empty() {
                    let hay = format!(
                        "{} {} {} {}",
                        it["title"].as_str().unwrap_or(""),
                        it["summary"].as_str().unwrap_or(""),
                        it["domain"].as_str().unwrap_or(""),
                        it["tags"]
                            .as_array()
                            .map(|a| a
                                .iter()
                                .filter_map(|t| t.as_str())
                                .collect::<Vec<_>>()
                                .join(" "))
                            .unwrap_or_default()
                    )
                    .to_lowercase();
                    if !hay.contains(&query) {
                        return false;
                    }
                }
                true
            })
            .collect();

        let tags: Vec<serde_json::Value> = self
            .db
            .with_conn(|conn| {
                let mut stmt = conn
                    .prepare("SELECT name, color, sort FROM clip_tags ORDER BY sort, name")
                    .map_err(|e| KernelError::Db(e.to_string()))?;
                let mapped = stmt
                    .query_map([], |r| {
                        Ok(serde_json::json!({
                            "name": r.get::<_, String>(0)?,
                            "color": r.get::<_, i64>(1)?,
                            "sort": r.get::<_, i64>(2)?,
                        }))
                    })
                    .map_err(|e| KernelError::Db(e.to_string()))?;
                mapped
                    .collect::<Result<Vec<_>, _>>()
                    .map_err(|e| KernelError::Db(e.to_string()))
            })
            .unwrap_or_default();

        Ok(serde_json::json!({
            "items": items,
            "tags": tags,
            "total": all_count,
            "shown": items.len(),
            "config": self.config_json(),
            "repoLabel": self.repo_label(),
            "lastSync": self.last_sync(),
        }))
    }

    fn get(&self, args: &serde_json::Value) -> Result<serde_json::Value, KernelError> {
        let id = str_arg(args, "id")?;
        self.db.with_conn(|conn| {
            conn.query_row(
                "SELECT id, kind, title, summary, source, url, domain, tags, created_at, image_file, read_count, synced_at
                 FROM clip_items WHERE id=?1",
                [id],
                |r| {
                    let tags_raw: String = r.get(7)?;
                    Ok(serde_json::json!({
                        "id": r.get::<_, String>(0)?,
                        "kind": r.get::<_, String>(1)?,
                        "title": r.get::<_, String>(2)?,
                        "summary": r.get::<_, String>(3)?,
                        "source": r.get::<_, String>(4)?,
                        "url": r.get::<_, String>(5)?,
                        "domain": r.get::<_, String>(6)?,
                        "tags": serde_json::from_str::<Vec<String>>(&tags_raw).unwrap_or_default(),
                        "createdAt": r.get::<_, String>(8)?,
                        "imageFileName": r.get::<_, Option<String>>(9)?,
                        "readCount": r.get::<_, i64>(10)?,
                        "syncedAt": r.get::<_, i64>(11)?,
                    }))
                },
            )
            .map_err(|e| KernelError::Db(e.to_string()))
        })
    }

    /// 懒加载入口：表结构由 migrate 建立，构造时还不能写
    fn ensure_bootstrap(&self) {
        if self.bootstrapped.swap(true, std::sync::atomic::Ordering::Relaxed) {
            return;
        }
        self.bootstrap_from_local_file();
    }

    /// 首次使用：本地配置文件（`<data_dir>/clippings.json`）里有就自动灌进设置。
    /// 目的是"装好就能看"，而 token 又不会进 git（它只落在这台机器的数据目录里）。
    fn bootstrap_from_local_file(&self) {
        if self.setting("owner").is_some() {
            return; // 已经配置过，别覆盖用户后来改的
        }
        let path = self.data_dir.join("clippings.json");
        let Ok(text) = std::fs::read_to_string(&path) else {
            return;
        };
        let Ok(v) = serde_json::from_str::<serde_json::Value>(&text) else {
            return;
        };
        for key in ["platform", "owner", "repo", "branch", "path", "token"] {
            if let Some(val) = v.get(key).and_then(|x| x.as_str()) {
                if !val.trim().is_empty() {
                    let _ = self.set_setting(key, val.trim());
                }
            }
        }
    }
}

fn urlencode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char)
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

fn wrap(
    name: &str,
    f: impl Fn(serde_json::Value) -> Result<serde_json::Value, KernelError> + Send + Sync + 'static,
) -> CommandEntry {
    CommandEntry {
        name: name.to_string(),
        handler: Arc::new(f),
    }
}

pub struct ClippingsModule {
    handle: Arc<ClippingsHandle>,
}

impl ClippingsModule {
    pub fn new(db: Arc<KernelDb>, bus: Arc<EventBus>, data_dir: std::path::PathBuf) -> Self {
        Self {
            handle: Arc::new(ClippingsHandle {
                db,
                bus,
                data_dir,
                bootstrapped: std::sync::atomic::AtomicBool::new(false),
            }),
        }
    }
}

impl DomainModule for ClippingsModule {
    fn id(&self) -> DomainId {
        DomainId::Clippings
    }

    fn migrate(&self, db: &KernelDb) -> Result<(), KernelError> {
        for (version, sql) in MIGRATIONS {
            db.migrate("clippings", *version, sql)?;
        }
        Ok(())
    }

    fn stats(&self, db: &KernelDb) -> Result<DomainStats, KernelError> {
        let count = db.with_conn(|conn| {
            conn.query_row("SELECT COUNT(*) FROM clip_items", [], |r| {
                r.get::<_, u64>(0)
            })
            .map_err(|e| KernelError::Db(e.to_string()))
        })?;
        let status = if self.handle.setting("token").is_some() {
            "idle"
        } else {
            "disabled"
        };
        Ok(DomainStats {
            count,
            status: status.into(),
        })
    }

    fn commands(&self) -> Vec<CommandEntry> {
        vec![
            wrap("list", {
                let h = self.handle.clone();
                move |args| h.list(&args)
            }),
            wrap("get", {
                let h = self.handle.clone();
                move |args| h.get(&args)
            }),
            wrap("refresh", {
                let h = self.handle.clone();
                move |_| h.refresh()
            }),
            wrap("settings", {
                let h = self.handle.clone();
                move |_| Ok(h.config_json())
            }),
            wrap("settings_set", {
                let h = self.handle.clone();
                move |args| {
                    for key in ["platform", "owner", "repo", "branch", "path", "apiBase"] {
                        if let Some(v) = args.get(key).and_then(|x| x.as_str()) {
                            h.set_setting(key, v.trim())?;
                        }
                    }
                    // token 为空 = 不改（避免用户只是改了分支却把令牌清掉）
                    if let Some(t) = args.get("token").and_then(|x| x.as_str()) {
                        if !t.trim().is_empty() {
                            h.set_setting("token", t.trim())?;
                        }
                    }
                    if args.get("clearToken").and_then(|x| x.as_bool()) == Some(true) {
                        h.set_setting("token", "")?;
                    }
                    Ok(h.config_json())
                }
            }),
        ]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn setup() -> (Arc<KernelDb>, ClippingsModule, std::path::PathBuf) {
        let db = Arc::new(KernelDb::open_in_memory().unwrap());
        let bus = Arc::new(EventBus::new());
        let data = std::env::temp_dir().join(format!("ck-clip-test-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&data);
        let module = ClippingsModule::new(db.clone(), bus, data.clone());
        let mut registry = ck_kernel::ModuleRegistry::new();
        registry.register(Arc::new(ClippingsModule::new(db.clone(), Arc::new(EventBus::new()), data.clone())) as Arc<dyn DomainModule>);
        registry.migrate_all(&db).unwrap();
        (db, module, data)
    }

    fn payload(clips: &[(&str, &str, &str, &[&str])]) -> serde_json::Value {
        serde_json::json!({
            "app": "clippings",
            "formatVersion": 1,
            "exportedAt": "2026-12-08T09:00:00.000Z",
            "clips": clips.iter().map(|(id, title, domain, tags)| serde_json::json!({
                "id": id, "type": "link", "title": title, "summary": "摘要", "source": domain,
                "url": "https://example.com", "domain": domain,
                "tags": tags, "createdAt": "2026-12-07T10:00:00.000Z",
                "imageFileName": null, "readCount": 2
            })).collect::<Vec<_>>(),
            "tags": [{"name": "GIS", "color": 4285623380.0, "sort": 0}],
            "settings": {},
            "images": [],
        })
    }

    #[test]
    fn apply_payload_upserts_and_prunes() {
        let (_db, module, data) = setup();
        let h = &module.handle;

        let first = h
            .apply_payload(&payload(&[("c1", "标题一", "example.com", &["GIS"]), ("c2", "标题二", "x.com", &[])]))
            .unwrap();
        assert_eq!(first["added"].as_u64(), Some(2));
        assert_eq!(first["total"].as_u64(), Some(2));

        let list = h.list(&serde_json::json!({})).unwrap();
        assert_eq!(list["items"].as_array().unwrap().len(), 2);
        assert_eq!(list["tags"].as_array().unwrap().len(), 1);

        // 再来一次：c1 改标题（updated），c2 消失（removed），新增 c3
        let second = h
            .apply_payload(&payload(&[("c1", "标题一（改）", "example.com", &["GIS"]), ("c3", "标题三", "y.com", &[])]))
            .unwrap();
        assert_eq!(second["updated"].as_u64(), Some(1));
        assert_eq!(second["added"].as_u64(), Some(1));
        assert_eq!(second["removed"].as_u64(), Some(1));

        let list = h.list(&serde_json::json!({})).unwrap();
        let titles: Vec<&str> = list["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|i| i["title"].as_str().unwrap())
            .collect();
        assert!(titles.contains(&"标题一（改）"));
        assert!(!titles.contains(&"标题二"), "远端删掉的本地也要消失");

        // 过滤：标签 / 关键词
        let by_tag = h.list(&serde_json::json!({ "tag": "GIS" })).unwrap();
        assert_eq!(by_tag["items"].as_array().unwrap().len(), 1);
        let by_q = h.list(&serde_json::json!({ "query": "三" })).unwrap();
        assert_eq!(by_q["items"].as_array().unwrap().len(), 1);

        let _ = std::fs::remove_dir_all(&data);
    }

    #[test]
    fn rejects_foreign_payload() {
        let (_db, module, data) = setup();
        let bad = serde_json::json!({ "app": "bookmarks", "clips": [] });
        assert!(module.handle.apply_payload(&bad).is_err());
        let _ = std::fs::remove_dir_all(&data);
    }

    /// 真网络联通性检查（默认 ignore；需要 `CK_GITEE_TOKEN` 环境变量）。
    /// 指向仓库里的 README.md：能读到 200 → base64 解码 → JSON 解析，
    /// 最后卡在「不是 ClippingsAPP 的同步产物」就说明整条 HTTP 链路是通的。
    #[test]
    #[ignore]
    fn live_gitee_http_path() {
        let Ok(token) = std::env::var("CK_GITEE_TOKEN") else {
            return;
        };
        let (db, module, data) = setup();
        let _registry = ck_kernel::ModuleRegistry::new();
        let _ = db;
        let h = &module.handle;
        h.set_setting("platform", "gitee").unwrap();
        h.set_setting("owner", "milay").unwrap();
        h.set_setting("repo", "clippings-storage").unwrap();
        h.set_setting("branch", "master").unwrap();
        // 默认拿 README.md 验证「能读到但格式不对」；设 CK_CLIP_PATH 可改测别的路径
        let path = std::env::var("CK_CLIP_PATH").unwrap_or_else(|_| "README.md".into());
        h.set_setting("path", &path).unwrap();
        h.set_setting("token", token.trim()).unwrap();

        let err = h.refresh().unwrap_err().to_string();
        println!("refresh err = {err}");
        println!("path = {path}");
        assert!(
            err.contains("不是 ClippingsAPP")
                || err.contains("解析")
                || err.contains("远端还没有"),
            "HTTP 链路应走通并给出可读结论：{err}"
        );
        let _ = std::fs::remove_dir_all(&data);
    }

    /// 端到端：HTTP 拉取 → base64 → 解析 → 落库（指向本地假仓库，不依赖外网）
    #[test]
    fn refresh_against_local_mock_repo() {
        let (db, module, data) = setup();
        let h = &module.handle;
        // 起一个只服务这份 JSON 的极简 HTTP 服务
        let addr = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap();
        let body = serde_json::json!({
            "content": {
                "app": "clippings", "formatVersion": 1, "exportedAt": "2026-12-08T09:00:00.000Z",
                "clips": [{
                    "id": "c1", "type": "link", "title": "海洋渔业图层组织", "summary": "摘要",
                    "source": "公众号", "url": "https://example.com/a", "domain": "mp.weixin.qq.com",
                    "tags": ["GIS"], "createdAt": "2026-12-07T10:12:00.000Z",
                    "imageFileName": null, "readCount": 3
                }],
                "tags": [{ "name": "GIS", "color": 0, "sort": 0 }], "settings": {}, "images": []
            }
        });
        let payload = base64::engine::general_purpose::STANDARD.encode(body["content"].to_string());
        let response = serde_json::json!({
            "name": "backup.json", "path": "clippings/backup.json", "sha": "abc",
            "content": payload, "encoding": "base64"
        })
        .to_string();
        let listener = std::net::TcpListener::bind(addr).unwrap();
        let handle = std::thread::spawn(move || {
            use std::io::{Read, Write};
            if let Ok((mut stream, _)) = listener.accept() {
                let mut buf = [0u8; 2048];
                let _ = stream.read(&mut buf);
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    response.len(),
                    response
                );
                let _ = stream.write_all(resp.as_bytes());
            }
        });

        h.set_setting("platform", "gitee").unwrap();
        h.set_setting("owner", "milay").unwrap();
        h.set_setting("repo", "clippings-storage").unwrap();
        h.set_setting("branch", "master").unwrap();
        h.set_setting("path", "clippings/backup.json").unwrap();
        h.set_setting("apiBase", &format!("http://{addr}")).unwrap();

        let out = h.refresh().unwrap();
        assert_eq!(out["added"].as_u64(), Some(1));
        assert_eq!(out["total"].as_u64(), Some(1));
        assert!(h.list(&serde_json::json!({})).unwrap()["items"]
            .as_array()
            .unwrap()
            .len()
            == 1);

        // 同步日志也应有记录
        let last = h.last_sync();
        assert_eq!(last["status"].as_str(), Some("ok"));
        assert_eq!(last["total"].as_i64(), Some(1));

        let _ = db;
        let _ = handle.join();
        let _ = std::fs::remove_dir_all(&data);
    }

    /// 首次启动：本地 clippings.json 里的配置会被灌进设置（token 不进 git）
    #[test]
    fn bootstraps_settings_from_local_file() {
        let db = Arc::new(KernelDb::open_in_memory().unwrap());
        let bus = Arc::new(EventBus::new());
        let data = std::env::temp_dir().join(format!("ck-clip-boot-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&data);
        std::fs::create_dir_all(&data).unwrap();
        std::fs::write(
            data.join("clippings.json"),
            r#"{"platform":"gitee","owner":"milay","repo":"clippings-storage","branch":"master","token":"abc12345"}"#,
        )
        .unwrap();

        let module = ClippingsModule::new(db.clone(), bus, data.clone());
        let mut registry = ck_kernel::ModuleRegistry::new();
        registry.register(Arc::new(ClippingsModule::new(db.clone(), Arc::new(EventBus::new()), data.clone())) as Arc<dyn DomainModule>);
        registry.migrate_all(&db).unwrap();

        let cfg = module.handle.config_json();
        assert_eq!(cfg["owner"].as_str(), Some("milay"));
        assert_eq!(cfg["repo"].as_str(), Some("clippings-storage"));
        assert_eq!(cfg["hasToken"].as_bool(), Some(true));
        // 界面只回尾号，不回完整 token
        assert_eq!(cfg["tokenTail"].as_str(), Some("2345"));
        assert!(cfg.get("token").is_none(), "完整 token 不该出现在返回里");

        let _ = std::fs::remove_dir_all(&data);
    }
}
