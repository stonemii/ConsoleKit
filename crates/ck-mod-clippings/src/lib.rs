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

use ck_kernel::{
    CommandEntry, ConfigStore, DomainId, DomainModule, DomainStats, EventBus, KernelDb, KernelError,
    RemoteRepo,
};

/// 默认值（仓库本身在设置页的「云端仓库」里配，token 绝不写进代码）
/// 固定标签：详情里「标记完成」一键打上它，回写后 ClippingsAPP 里也能看到
pub const TAG_DONE: &str = "已完成";

const DEFAULT_PLATFORM: &str = "gitee";
const DEFAULT_BRANCH: &str = "master";
const DEFAULT_PATH: &str = "clippings/backup.json";

const MIGRATIONS: &[(i64, &str)] = &[
    (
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
    ),
    (
        2,
        // 本地改过标签的时间：远端刷新是整份覆盖，得让用户知道哪些条还没回写
        "ALTER TABLE clip_items ADD COLUMN edited_at INTEGER NOT NULL DEFAULT 0;",
    ),
];

/// 毫秒 → `YYYY-MM-DDTHH:MM:SS.mmmZ`（只用于 exportedAt，不引入 chrono）
fn iso_utc(ms: i64) -> String {
    let secs = ms.div_euclid(1000);
    let millis = ms.rem_euclid(1000);
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    // days → 民用历（Howard Hinnant 的算法，和 bookmark 里的 today_stamp 同源）
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let mut y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    if m <= 2 {
        y += 1;
    }
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}.{millis:03}Z",
        rem / 3600,
        (rem % 3600) / 60,
        rem % 60
    )
}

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

/// 找出 4 位十六进制（从 chars[start] 起），失败返回 None
fn hex4(chars: &[char], start: usize) -> Option<u32> {
    let mut v = 0u32;
    for k in start..start + 4 {
        let d = chars.get(k)?.to_digit(16)?;
        v = v * 16 + d;
    }
    Some(v)
}

/// 修复 JSON 文本里的坏转义（孤立的 UTF-16 代理项、未转义的反斜杠、字符串里的裸控制字符）。
///
/// 只修"明确是坏的"地方；合法的 `\n` / `\u4e2d` / `\ud83d\ude00` 原样保留。
pub(crate) fn repair_json_escapes(s: &str) -> String {
    let chars: Vec<char> = s.chars().collect();
    let mut out = String::with_capacity(s.len() + 16);
    let mut i = 0usize;
    let mut in_str = false;

    while i < chars.len() {
        let c = chars[i];
        if !in_str {
            out.push(c);
            if c == '"' {
                in_str = true;
            }
            i += 1;
            continue;
        }
        match c {
            '"' => {
                in_str = false;
                out.push(c);
                i += 1;
            }
            '\\' => {
                match chars.get(i + 1).copied() {
                    // 结尾孤立的反斜杠 → 当字面量
                    None => {
                        out.push_str("\\\\");
                        i += 1;
                    }
                    Some('u') => {
                        match hex4(&chars, i +2) {
                            // `\u` 后不足 4 位或含非十六进制：把反斜杠转义，后面按普通字符抄
                            None => {
                                out.push_str("\\\\");
                                i += 1;
                            }
                            Some(u1) => {
                                let high = (0xD800..=0xDBFF).contains(&u1);
                                let low = (0xDC00..=0xDFFF).contains(&u1);
                                if high {
                                    // 后面必须紧跟 \u 低代理，否则是孤立高代理（标题截断在 emoji 中间）
                                    let followed_by_low = chars.get(i + 6) == Some(&'\\')
                                        && chars.get(i + 7) == Some(&'u')
                                        && hex4(&chars, i + 8)
                                            .map(|u2| (0xDC00..=0xDFFF).contains(&u2))
                                            .unwrap_or(false);
                                    if followed_by_low {
                                        // 合法代理对：原样抄
                                        for ch in &chars[i..i + 12] {
                                            out.push(*ch);
                                        }
                                        i += 12;
                                    } else {
                                        out.push_str("\\uFFFD");
                                        i += 6;
                                    }
                                } else if low {
                                    out.push_str("\\uFFFD");
                                    i += 6;
                                } else {
                                    for ch in &chars[i..i + 6] {
                                        out.push(*ch);
                                    }
                                    i += 6;
                                }
                            }
                        }
                    }
                    Some('"') | Some('\\') | Some('/') | Some('b') | Some('f') | Some('n')
                    | Some('r') | Some('t') => {
                        out.push('\\');
                        out.push(chars[i + 1]);
                        i += 2;
                    }
                    // 非法转义（如 "C:\Users" 里的 `\U`）：反斜杠当字面量
                    Some(_) => {
                        out.push_str("\\\\");
                        i += 1;
                    }
                }
            }
            // 字符串里的裸换行/控制字符：转成 \uXXXX（否则 serde 也会报错）
            c if (c as u32) < 0x20 => {
                out.push_str(&format!("\\u{:04x}", c as u32));
                i += 1;
            }
            c => {
                out.push(c);
                i += 1;
            }
        }
    }
    out
}

pub struct ClippingsHandle {
    db: Arc<KernelDb>,
    bus: Arc<EventBus>,
    /// 壳的共享配置：云端仓库（与书签备份同一份，见 `ck_kernel::RemoteRepo`）
    config: Arc<ConfigStore>,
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
    /// 当前生效的仓库：优先设置页的共享配置，回退到旧版存在 clip_settings 里的那份。
    /// 回退是为了已配过的用户不丢配置（升级后仍然能用，改一次设置就迁到共享配置）。
    fn resolve_repo(&self) -> Option<RemoteRepo> {
        self.ensure_bootstrap();
        if let Some(r) = RemoteRepo::from_shared(&self.config, "clippingsPath", DEFAULT_PATH) {
            return Some(r);
        }
        let owner = self.setting("owner")?;
        let repo = self.setting("repo")?;
        Some(RemoteRepo {
            platform: self.setting_or("platform", DEFAULT_PLATFORM),
            owner,
            repo,
            branch: self.setting_or("branch", DEFAULT_BRANCH),
            path: self.setting_or("path", DEFAULT_PATH),
            token: self.setting("token").unwrap_or_default(),
            api_base: self.setting("apiBase").unwrap_or_default(),
        })
    }

    /// 给界面看的配置摘要：token 只回尾号
    fn config_json(&self) -> serde_json::Value {
        self.ensure_bootstrap();
        match self.resolve_repo() {
            Some(r) => {
                let token = r.token.trim();
                let tail = if token.len() >= 4 {
                    token[token.len() - 4..].to_string()
                } else {
                    String::new()
                };
                let shared = RemoteRepo::from_shared(&self.config, "clippingsPath", DEFAULT_PATH)
                    .is_some();
                serde_json::json!({
                    "configured": true,
                    "platform": r.platform,
                    "owner": r.owner,
                    "repo": r.repo,
                    "branch": r.branch,
                    "path": r.path,
                    "apiBase": r.api_base,
                    "hasToken": !token.is_empty(),
                    "tokenTail": tail,
                    "repoLabel": r.label(),
                    // shared = 来自设置页；legacy = 还停在旧版设置里
                    "source": if shared { "shared" } else { "legacy" },
                })
            }
            None => serde_json::json!({
                "configured": false,
                "platform": DEFAULT_PLATFORM,
                "owner": "", "repo": "", "branch": DEFAULT_BRANCH,
                "path": DEFAULT_PATH, "apiBase": "",
                "hasToken": false, "tokenTail": "", "repoLabel": "",
                "source": "none",
            }),
        }
    }

    /// 取远端那份 JSON（refresh / diff / merge 共用）
    fn fetch_remote_body(&self) -> Result<(serde_json::Value, RemoteRepo), KernelError> {
        let repo = self.resolve_repo().ok_or_else(|| {
            KernelError::Module("还没配置云端仓库：设置 → 云端仓库（Gitee / GitHub 通用）".into())
        })?;
        if repo.token.trim().is_empty() {
            return Err(KernelError::Module("还没填访问令牌：设置 → 云端仓库".into()));
        }
        // 远端还没有文件是「首次使用」的正常状态，不是错误
        let payload = match repo.fetch() {
            Ok(Some((content, _sha))) => content,
            Ok(None) => {
                let msg = format!(
                    "远端还没有 {} —— 先在 ClippingsAPP 里点「同步到云端」再回来刷新",
                    repo.path
                );
                self.log_sync("error", &msg, 0, 0, 0);
                return Err(KernelError::Module(msg));
            }
            Err(e) => {
                let msg = e.to_string();
                self.log_sync("error", &msg, 0, 0, 0);
                return Err(KernelError::Module(msg));
            }
        };
        let body = Self::parse_payload_text(&payload).map_err(|e| {
            KernelError::Module(format!(
                "剪藏文件解析失败：{e}（常见原因：标题被截断在 emoji 中间、或路径里有未转义的反斜杠；已自动尝试修复仍不行，可让手机端重新同步一次）"
            ))
        })?;
        Ok((body, repo))
    }

    /// 修复 JSON 里的坏转义后再解析。
    ///
    /// 真实来源（线上报错 "unexpected end of hex escape at line 156 column 292"）：
    /// 手机端存标题时按字数截断，正好截在 emoji 的代理对中间，写出 `\ud83d…`
    /// 这种孤立高代理项；另外 Windows 路径里的 `\u`/`\U` 没转义也会这样。
    /// Python / JS 的 JSON 解析器接受孤立代理项，所以手机端"看着没问题"；
    /// serde_json 严格拒绝。这里只修坏转义，合法转义原样保留。
    fn parse_payload_text(payload: &str) -> Result<serde_json::Value, serde_json::Error> {
        match serde_json::from_str::<serde_json::Value>(payload) {
            Ok(v) => Ok(v),
            Err(first) => {
                let fixed = repair_json_escapes(payload);
                if fixed != payload {
                    if let Ok(v) = serde_json::from_str::<serde_json::Value>(&fixed) {
                        return Ok(v);
                    }
                }
                Err(first)
            }
        }
    }


    /// 拉远端 → 解析 → 落库。返回 {added, updated, removed, total, exportedAt}
    fn refresh(&self) -> Result<serde_json::Value, KernelError> {
        let (body, _repo) = self.fetch_remote_body()?;
        let stats = self.apply_payload(&body)?;
        let total = stats["total"].as_u64().unwrap_or(0);
        let exported_at = stats["exportedAt"].as_str().unwrap_or("").to_string();
        let added = stats["added"].as_u64().unwrap_or(0);
        let updated = stats["updated"].as_u64().unwrap_or(0);
        self.set_setting("lastExportAt", &exported_at)?;
        self.log_sync("ok", &exported_at, added, updated, total);
        self.bus.publish(
            "clippings.synced",
            &serde_json::json!({ "total": total, "added": added, "updated": updated }),
        );
        Ok(serde_json::json!({
            "added": added, "updated": updated,
            "removed": stats["removed"].as_u64().unwrap_or(0),
            "total": total, "exportedAt": exported_at,
            "repo": self.config_json()["repoLabel"].clone(),
        }))
    }

    /// 本地库 vs 远端文件：分组出「远端独有 / 本地独有 / 内容变更 / 标签冲突」
    ///
    /// 说明一个前提：没有「上次拉取时的基线」，所以标签侧只能靠 `edited_at` 判断
    /// 「本地改过」。本地没改过而远端变了 → 那是远端更新，合并时直接采用远端，不算冲突。
    fn diff_remote(&self) -> Result<serde_json::Value, KernelError> {
        let (body, repo) = self.fetch_remote_body()?;
        let mut out = self.build_diff(&body)?;
        out["repo"] = serde_json::json!(repo.label());
        out["path"] = serde_json::json!(repo.path);
        Ok(out)
    }

    /// 纯比较：远端 body vs 本地库（不碰网络，单测直接喂 JSON）
    fn build_diff(&self, body: &serde_json::Value) -> Result<serde_json::Value, KernelError> {
        let remote_clips = body
            .get("clips")
            .and_then(|c| c.as_array())
            .cloned()
            .unwrap_or_default();
        let remote_exported = body
            .get("exportedAt")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();

        // 本地：id → (内容字段, tags, edited_at)
        let local = self.db.with_conn(|conn| {
            let mut stmt = conn
                .prepare(
                    "SELECT id, kind, title, summary, source, url, domain, tags, created_at, image_file, read_count, edited_at
                     FROM clip_items",
                )
                .map_err(|e| KernelError::Db(e.to_string()))?;
            let rows = stmt
                .query_map([], |r| {
                    let tags_raw: String = r.get(7)?;
                    let tags: Vec<String> = serde_json::from_str(&tags_raw).unwrap_or_default();
                    Ok((
                        r.get::<_, String>(0)?,
                        serde_json::json!({
                            "kind": r.get::<_, String>(1)?,
                            "title": r.get::<_, String>(2)?,
                            "summary": r.get::<_, String>(3)?,
                            "source": r.get::<_, String>(4)?,
                            "url": r.get::<_, String>(5)?,
                            "domain": r.get::<_, String>(6)?,
                            "createdAt": r.get::<_, String>(8)?,
                            "imageFileName": r.get::<_, Option<String>>(9)?,
                            "readCount": r.get::<_, i64>(10)?,
                        }),
                        tags,
                        r.get::<_, i64>(11)?,
                    ))
                })
                .map_err(|e| KernelError::Db(e.to_string()))?
                .collect::<Result<Vec<_>, _>>()
                .map_err(|e| KernelError::Db(e.to_string()))?;
            Ok(rows)
        })?;

        let mut remote_only = Vec::new();
        let mut local_only = Vec::new();
        let mut content_changed = Vec::new();
        let mut tag_conflict: Vec<serde_json::Value> = Vec::new();
        let mut remote_tag_changed = Vec::new();
        let mut same = 0u64;

        let mut seen: Vec<String> = Vec::with_capacity(remote_clips.len());
        for clip in &remote_clips {
            let id = clip.get("id").and_then(|v| v.as_str()).unwrap_or("");
            if id.is_empty() {
                continue;
            }
            seen.push(id.to_string());
            let r_tags: Vec<String> = clip
                .get("tags")
                .and_then(|t| t.as_array())
                .map(|a| a.iter().filter_map(|v| v.as_str()).map(|s| s.to_string()).collect())
                .unwrap_or_default();

            let Some((_, l_content, l_tags, l_edited)) =
                local.iter().find(|(lid, _, _, _)| lid == id)
            else {
                remote_only.push(serde_json::json!({
                    "id": id,
                    "title": clip.get("title").and_then(|v| v.as_str()).unwrap_or(""),
                    "createdAt": clip.get("createdAt").and_then(|v| v.as_str()).unwrap_or(""),
                }));
                continue;
            };

            // 内容字段差异（本地不改内容，合并时一律采用远端）
            let mut fields: Vec<&str> = Vec::new();
            for (key, lkey) in [
                ("title", "title"),
                ("summary", "summary"),
                ("source", "source"),
                ("url", "url"),
                ("domain", "domain"),
                ("createdAt", "createdAt"),
                ("imageFileName", "imageFileName"),
                ("readCount", "readCount"),
                ("type", "kind"),
            ] {
                let rv = &clip[key];
                let lv = &l_content[lkey];
                if rv != lv && !(rv.is_null() && lv.is_null()) {
                    fields.push(key);
                }
            }
            if !fields.is_empty() {
                content_changed.push(serde_json::json!({
                    "id": id,
                    "title": clip.get("title").and_then(|v| v.as_str()).unwrap_or(""),
                    "fields": fields,
                }));
            }

            if l_tags == &r_tags {
                if fields.is_empty() {
                    same += 1;
                }
                continue;
            }
            let item = serde_json::json!({
                "id": id,
                "title": clip.get("title").and_then(|v| v.as_str()).unwrap_or(""),
                "localTags": l_tags,
                "remoteTags": r_tags,
            });
            if *l_edited > 0 {
                // 本地改过、远端也不一样 → 冲突（合并时保留本地，等你回写）
                tag_conflict.push(item);
            } else {
                // 本地没动过 → 远端换了标签，合并时采用远端
                remote_tag_changed.push(item);
            }
        }

        for (lid, content, l_tags, l_edited) in &local {
            if seen.contains(lid) {
                continue;
            }
            local_only.push(serde_json::json!({
                "id": lid,
                "title": content["title"],
                "tags": l_tags,
                "editedAt": l_edited,
            }));
        }

        let last_exported = self.setting("lastExportAt").unwrap_or_default();
        Ok(serde_json::json!({
            "remoteExportedAt": remote_exported,
            "lastExportedAt": last_exported,
            "remoteChanged": !last_exported.is_empty() && last_exported != remote_exported,
            "counts": {
                "remoteOnly": remote_only.len(),
                "localOnly": local_only.len(),
                "contentChanged": content_changed.len(),
                "tagConflict": tag_conflict.len(),
                "remoteTagChanged": remote_tag_changed.len(),
                "same": same,
            },
            "remoteOnly": remote_only,
            "localOnly": local_only,
            "contentChanged": content_changed,
            "tagConflict": tag_conflict,
            "remoteTagChanged": remote_tag_changed,
        }))
    }

    /// 按「推荐策略」合并远端：内容以远端为准，本地改过的标签保留
    fn merge_remote(&self) -> Result<serde_json::Value, KernelError> {
        let (body, repo) = self.fetch_remote_body()?;
        let mut out = self.merge_with(&body)?;
        out["repo"] = serde_json::json!(repo.label());
        self.log_sync(
            "merge",
            &format!("{}/{}", repo.label(), repo.path),
            0,
            out["keptLocalTags"].as_u64().unwrap_or(0),
            out["total"].as_u64().unwrap_or(0),
        );
        Ok(out)
    }

    /// 纯合并：远端 body + 本地「改过的标签」→ 落库（不碰网络，单测直接喂 JSON）
    fn merge_with(&self, body: &serde_json::Value) -> Result<serde_json::Value, KernelError> {
        let mut clips = body
            .get("clips")
            .and_then(|c| c.as_array())
            .cloned()
            .unwrap_or_default();

        // 本地改过标签的 id（合并后要保留其标签，并继续标成「未回写」）
        let keep_local: Vec<(String, Vec<String>)> = self.db.with_conn(|conn| {
            let mut stmt = conn
                .prepare("SELECT id, tags FROM clip_items WHERE edited_at > 0")
                .map_err(|e| KernelError::Db(e.to_string()))?;
            let rows = stmt
                .query_map([], |r| {
                    let raw: String = r.get(1)?;
                    Ok((r.get::<_, String>(0)?, serde_json::from_str::<Vec<String>>(&raw).unwrap_or_default()))
                })
                .map_err(|e| KernelError::Db(e.to_string()))?
                .collect::<Result<Vec<_>, _>>()
                .map_err(|e| KernelError::Db(e.to_string()))?;
            Ok(rows)
        })?;

        let mut kept = 0u64;
        for clip in clips.iter_mut() {
            let id = clip.get("id").and_then(|v| v.as_str()).unwrap_or("");
            if let Some((_, tags)) = keep_local.iter().find(|(lid, _)| lid == id) {
                clip["tags"] = serde_json::json!(tags);
                kept += 1;
            }
        }

        let stats = self.apply_payload(body)?;
        // apply_payload 会把 tags 按远端重写，刚刚那些被保留的再盖回来 + 继续标未回写
        for (id, tags) in &keep_local {
            let json = serde_json::to_string(tags).unwrap_or_else(|_| "[]".into());
            let _ = self.db.with_conn(|conn| {
                conn.execute(
                    "UPDATE clip_items SET tags=?1, edited_at=?2 WHERE id=?3",
                    rusqlite::params![json, now_millis(), id],
                )
                .map_err(|e| KernelError::Db(e.to_string()))
            });
        }

        let exported_at = stats["exportedAt"].as_str().unwrap_or("").to_string();
        self.set_setting("lastExportAt", &exported_at)?;
        let total = stats["total"].as_u64().unwrap_or(0);
        self.bus.publish(
            "clippings.synced",
            &serde_json::json!({ "total": total, "merged": kept }),
        );

        Ok(serde_json::json!({
            "added": stats["added"],
            "updated": stats["updated"],
            "removed": stats["removed"],
            "total": total,
            "keptLocalTags": kept,
            "exportedAt": exported_at,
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

    /// 改一条剪藏的标签。
    ///
    /// 只改本地：远端文件是整份快照，只有「回写云端」才会把它带过去（`push_remote`）。
    /// 归一化规则：去空白、去重保序、单个标签截断到 24 字、最多 12 个。
    fn tag_set(&self, args: &serde_json::Value) -> Result<serde_json::Value, KernelError> {
        let id = str_arg(args, "id")?;
        let incoming: Vec<String> = args
            .get("tags")
            .and_then(|t| t.as_array())
            .map(|a| {
                a.iter()
                    .filter_map(|v| v.as_str())
                    .map(|t| t.trim().chars().take(24).collect::<String>())
                    .filter(|t| !t.is_empty())
                    .collect()
            })
            .unwrap_or_default();

        let mut tags: Vec<String> = Vec::new();
        for t in incoming {
            if !tags.contains(&t) {
                tags.push(t);
            }
            if tags.len() >= 12 {
                break;
            }
        }
        let json = serde_json::to_string(&tags).unwrap_or_else(|_| "[]".into());
        let now = now_millis();

        self.db.with_conn(|conn| {
            let n = conn
                .execute(
                    "UPDATE clip_items SET tags=?1, edited_at=?2 WHERE id=?3",
                    rusqlite::params![json, now, id],
                )
                .map_err(|e| KernelError::Db(e.to_string()))?;
            if n == 0 {
                return Err(KernelError::Module(format!("没有这条剪藏：{id}")));
            }
            // 新标签进字典，下次补全就能选到（颜色/排序用默认值）
            for name in &tags {
                conn.execute(
                    "INSERT OR IGNORE INTO clip_tags (name, color, sort) VALUES (?1, 0, 0)",
                    rusqlite::params![name],
                )
                .map_err(|e| KernelError::Db(e.to_string()))?;
            }
            Ok(())
        })?;

        Ok(serde_json::json!({ "id": id, "tags": tags, "editedAt": now }))
    }

    /// 本地 → 远端：按 ClippingsAPP 的格式整份写回（标签编辑只有回写后才落到远端）
    fn push_remote(&self) -> Result<serde_json::Value, KernelError> {
        let repo = self.resolve_repo().ok_or_else(|| {
            KernelError::Module("还没配置云端仓库：设置 → 云端仓库（Gitee / GitHub 通用）".into())
        })?;
        if repo.token.trim().is_empty() {
            return Err(KernelError::Module("还没填访问令牌：设置 → 云端仓库".into()));
        }

        let (clips, tags) = self.export_snapshot()?;
        if clips.is_empty() {
            return Err(KernelError::Module(
                "本地还没有剪藏可回写（先「刷新」从远端拉一次）".into(),
            ));
        }
        let body = serde_json::json!({
            "app": "clippings",
            "formatVersion": 1,
            "exportedAt": iso_utc(now_millis()),
            "clips": clips,
            "tags": tags,
            "settings": {},
            "images": [],
        });
        let text = serde_json::to_string_pretty(&body)
            .map_err(|e| KernelError::Module(format!("序列化失败：{e}")))?;
        let out = repo.upload(&text, &format!("clippings push {}", now_millis()))?;

        let count = clips.len() as u64;
        self.log_sync(
            "push",
            &format!("{}/{}", repo.label(), repo.path),
            0,
            count,
            count,
        );
        // 回写成功后本地不再有「未回写」标记
        let _ = self.db.with_conn(|conn| {
            conn.execute("UPDATE clip_items SET synced_at=?1, edited_at=0", [now_millis()])
                .map_err(|e| KernelError::Db(e.to_string()))
        });
        // 远端此刻就等于本地的这份版本，记下来供下次「对比远端」判断有没有新变化
        if let Some(exported) = body.get("exportedAt").and_then(|v| v.as_str()) {
            let _ = self.set_setting("lastExportAt", exported);
        }

        Ok(serde_json::json!({
            "repo": repo.label(),
            "path": repo.path,
            "branch": repo.branch,
            "clips": count,
            "bytes": text.len(),
            "sha": out["sha"].clone(),
        }))
    }

    /// 把本地库拼成 ClippingsAPP 认的 clips / tags 两段
    fn export_snapshot(&self) -> Result<(Vec<serde_json::Value>, Vec<serde_json::Value>), KernelError> {
        self.db.with_conn(|conn| {
            let mut stmt = conn
                .prepare(
                    "SELECT id, kind, title, summary, source, url, domain, tags, created_at, image_file, read_count
                     FROM clip_items ORDER BY created_at DESC",
                )
                .map_err(|e| KernelError::Db(e.to_string()))?;
            let clips = stmt
                .query_map([], |r| {
                    let tags_raw: String = r.get(7)?;
                    let tags: Vec<String> = serde_json::from_str(&tags_raw).unwrap_or_default();
                    Ok(serde_json::json!({
                        "id": r.get::<_, String>(0)?,
                        "type": r.get::<_, String>(1)?,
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
                .map_err(|e| KernelError::Db(e.to_string()))?
                .collect::<Result<Vec<_>, _>>()
                .map_err(|e| KernelError::Db(e.to_string()))?;

            let mut tag_stmt = conn
                .prepare("SELECT name, color, sort FROM clip_tags ORDER BY sort, name")
                .map_err(|e| KernelError::Db(e.to_string()))?;
            let tags = tag_stmt
                .query_map([], |r| {
                    Ok(serde_json::json!({
                        "name": r.get::<_, String>(0)?,
                        "color": r.get::<_, i64>(1)?,
                        "sort": r.get::<_, i64>(2)?,
                    }))
                })
                .map_err(|e| KernelError::Db(e.to_string()))?
                .collect::<Result<Vec<_>, _>>()
                .map_err(|e| KernelError::Db(e.to_string()))?;

            Ok((clips, tags))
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
                        "SELECT id, kind, title, summary, source, url, domain, tags, created_at, image_file, read_count, edited_at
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
                            "editedAt": r.get::<_, i64>(11)?,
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
            "repoLabel": self.config_json()["repoLabel"].clone(),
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
    pub fn new(
        db: Arc<KernelDb>,
        bus: Arc<EventBus>,
        config: Arc<ConfigStore>,
        data_dir: std::path::PathBuf,
    ) -> Self {
        Self {
            handle: Arc::new(ClippingsHandle {
                db,
                bus,
                config,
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
            wrap("tag_set", {
                let h = self.handle.clone();
                move |args| h.tag_set(&args)
            }),
            wrap("push_remote", {
                let h = self.handle.clone();
                move |_| h.push_remote()
            }),
            wrap("diff_remote", {
                let h = self.handle.clone();
                move |_| h.diff_remote()
            }),
            wrap("merge_remote", {
                let h = self.handle.clone();
                move |_| h.merge_remote()
            }),
            wrap("export_snapshot", {
                // 给「回写前预览」和测试用：不碰网络，只看会写出什么
                let h = self.handle.clone();
                move |_| {
                    let (clips, tags) = h.export_snapshot()?;
                    Ok(serde_json::json!({ "clips": clips, "tags": tags }))
                }
            }),
        ]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn setup() -> (Arc<KernelDb>, ClippingsModule, std::path::PathBuf, Arc<ConfigStore>) {
        let db = Arc::new(KernelDb::open_in_memory().unwrap());
        let bus = Arc::new(EventBus::new());
        let data = std::env::temp_dir().join(format!("ck-clip-test-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&data);
        let config = Arc::new(ConfigStore::open(&data.join("config.json")).unwrap());
        let module = ClippingsModule::new(db.clone(), bus, config.clone(), data.clone());
        let mut registry = ck_kernel::ModuleRegistry::new();
        registry.register(Arc::new(ClippingsModule::new(
            db.clone(),
            Arc::new(EventBus::new()),
            config.clone(),
            data.clone(),
        )) as Arc<dyn DomainModule>);
        registry.migrate_all(&db).unwrap();
        (db, module, data, config)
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
        let (_db, module, data, _cfg) = setup();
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
        let (_db, module, data, _cfg) = setup();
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
        let (db, module, data, _cfg) = setup();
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
    /// 线上故障：手机端把标题截断在 emoji 代理对中间，写出孤立的 `\ud83d…`，
    /// serde_json 拒绝（Python/JS 却接受）。修复后要能照常解析。

    #[test]
    fn repairs_truncated_emoji_surrogate_in_title() {
        // 构造一份合法 JSON，再把标题里的占位替换成"坏转义"（字面上的反斜杠 u d 8 3 d）
        let mut v = serde_json::json!({
            "app": "clippings", "formatVersion": 1, "exportedAt": "2026-12-16T00:00:00.000Z",
            "clips": [{ "id": "c1", "type": "link", "title": "@@BAD@@", "summary": "", "source": "", "url": "", "domain": "", "tags": [], "createdAt": "2026-12-16T00:00:00.000Z", "imageFileName": null, "readCount": 0 }],
            "tags": [], "settings": {}, "images": []
        });
        let good = v.to_string();
        let bad = good.replace("@@BAD@@", "标题 \\ud83d…");
        // 确认这确实是 serde 解析不了的
        assert!(serde_json::from_str::<serde_json::Value>(&bad).is_err(), "坏样本应无法直接解析");

        let fixed = ClippingsHandle::parse_payload_text(&bad).expect("修复后应该能解析");
        let title = fixed["clips"][0]["title"].as_str().unwrap();
        assert!(title.starts_with("标题 "), "前面内容保留：{title}");
        assert!(title.contains('\u{FFFD}'), "孤立代理项换成替换字符：{title:?}");
        assert!(title.ends_with('…'), "截断省略号保留：{title:?}");

        // 合法的 emoji（成对代理）与中文转义不能被改坏
        let v2 = serde_json::json!({ "title": "😀 中文 \n 结束" });
        let ok = v2.to_string();
        let parsed = serde_json::from_str::<serde_json::Value>(&ok).unwrap();
        assert_eq!(parsed["title"], v2["title"]);
        assert_eq!(repair_json_escapes(&ok), ok, "合法 JSON 原样返回");

        let _ = &mut v;
    }

    /// Windows 路径里的 `\U` / `\u` 没转义：当字面量处理而不是报错
    #[test]
    fn repairs_unescaped_backslash_in_paths() {
        // 手写坏 JSON：字符串里有 C:\Users\x 与 \u12" 这种
        let bad = r#"{"app":"clippings","path":"C:\Users\me\clip","note":"\u12","clips":[],"tags":[]}"#;
        let v = ClippingsHandle::parse_payload_text(bad).expect("应能容错解析");
        assert_eq!(v["path"], r"C:\Users\me\clip");
        assert_eq!(v["note"], "\\u12");
    }

    /// 修复不能改变正常的字符串内容（含换行、引号、合法 unicode 转义）
    #[test]
    fn repair_preserves_valid_escapes() {
        let src = r#"{"a":"line1\nline2 \"quoted\" \\ slash \u4e2d\ud83d\ude00"}"#;
        let out = repair_json_escapes(src);
        assert_eq!(out, src);
        let v: serde_json::Value = serde_json::from_str(&out).unwrap();
        assert!(v["a"].as_str().unwrap().contains("😀"));
    }

    #[test]
    fn refresh_against_local_mock_repo() {
        let (db, module, data, cfg) = setup();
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
        let payload = {
            use base64::Engine as _;
            base64::engine::general_purpose::STANDARD.encode(body["content"].to_string())
        };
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

        // 走「设置页共享配置」这条正路（书签备份与剪藏用同一份）
        cfg.set_for_shell(
            "remote",
            serde_json::json!({
                "platform": "gitee", "owner": "milay", "repo": "clippings-storage",
                "branch": "master", "token": "tk",
                "clippingsPath": "clippings/backup.json",
                "apiBase": format!("http://{addr}")
            }),
        )
        .unwrap();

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
    fn local_two_clips(h: &ClippingsHandle) {
        h.apply_payload(&serde_json::json!({
            "app": "clippings", "formatVersion": 1, "exportedAt": "2026-12-07T00:00:00.000Z",
            "clips": [
                { "id": "keep", "type": "link", "title": "旧标题", "summary": "旧摘要", "source": "公众号",
                  "url": "https://a", "domain": "a", "tags": ["GIS"], "createdAt": "2026-12-07T00:00:00.000Z",
                  "imageFileName": null, "readCount": 1 },
                { "id": "gone", "type": "text", "title": "远端会删", "summary": "", "source": "手动",
                  "url": "", "domain": "", "tags": [], "createdAt": "2026-12-06T00:00:00.000Z",
                  "imageFileName": null, "readCount": 0 }
            ],
            "tags": [{ "name": "GIS", "color": 0, "sort": 0 }], "settings": {}, "images": []
        }))
        .unwrap();
    }

    fn remote_v2() -> serde_json::Value {
        serde_json::json!({
            "app": "clippings", "formatVersion": 1, "exportedAt": "2026-12-08T00:00:00.000Z",
            "clips": [
                { "id": "keep", "type": "link", "title": "新标题", "summary": "新摘要", "source": "公众号",
                  "url": "https://a", "domain": "a", "tags": [], "createdAt": "2026-12-07T00:00:00.000Z",
                  "imageFileName": null, "readCount": 9 },
                { "id": "fresh", "type": "link", "title": "远端新增", "summary": "新", "source": "公众号",
                  "url": "https://b", "domain": "b", "tags": ["GIS"], "createdAt": "2026-12-08T00:00:00.000Z",
                  "imageFileName": null, "readCount": 0 }
            ],
            "tags": [{ "name": "GIS", "color": 0, "sort": 0 }], "settings": {}, "images": []
        })
    }

    /// 对比要把四类变化分清楚：远端新增 / 远端删除 / 内容变更 / 标签冲突
    #[test]
    fn diff_classifies_remote_changes() {
        let (_db, module, data, _cfg) = setup();
        let h = &module.handle;
        local_two_clips(h);
        // 本地改了 keep 的标签 → 之后与远端不同时算冲突（不是「远端改了」）
        h.tag_set(&serde_json::json!({ "id": "keep", "tags": ["GIS", TAG_DONE] })).unwrap();

        let diff = h.build_diff(&remote_v2()).unwrap();
        let c = &diff["counts"];
        assert_eq!(c["remoteOnly"], 1, "fresh 是远端新增");
        assert_eq!(c["localOnly"], 1, "gone 远端已删");
        assert_eq!(c["contentChanged"], 1, "keep 的标题/摘要/readCount 变了");
        assert_eq!(c["tagConflict"], 1, "keep 本地改过标签且远端不同");
        assert_eq!(c["remoteTagChanged"], 0, "fresh 是新增，不算远端改了标签");

        let fields = diff["contentChanged"][0]["fields"].as_array().unwrap();
        let names: Vec<&str> = fields.iter().filter_map(|f| f.as_str()).collect();
        assert!(names.contains(&"title") && names.contains(&"summary") && names.contains(&"readCount"));

        let _ = std::fs::remove_dir_all(&data);
    }

    /// 本地没改过标签时，远端换标签属于「远端更新」，不算冲突
    #[test]
    fn diff_treats_untouched_tags_as_remote_update() {
        let (_db, module, data, _cfg) = setup();
        let h = &module.handle;
        local_two_clips(h);

        let diff = h.build_diff(&remote_v2()).unwrap();
        assert_eq!(diff["counts"]["tagConflict"], 0);
        assert_eq!(diff["counts"]["remoteTagChanged"], 1, "keep 的标签是远端清空的");

        let _ = std::fs::remove_dir_all(&data);
    }

    /// 合并：内容取远端，本地改过的标签保留，并继续标「未回写」
    #[test]
    fn merge_takes_remote_content_keeps_local_tags() {
        let (_db, module, data, _cfg) = setup();
        let h = &module.handle;
        local_two_clips(h);
        h.tag_set(&serde_json::json!({ "id": "keep", "tags": ["GIS", TAG_DONE] })).unwrap();

        let out = h.merge_with(&remote_v2()).unwrap();
        assert_eq!(out["removed"], 1, "gone 应被删掉（远端没有）");
        assert_eq!(out["keptLocalTags"], 1, "keep 的标签来自本地");

        let list = h.list(&serde_json::json!({})).unwrap();
        let items = list["items"].as_array().unwrap();
        assert_eq!(items.len(), 2, "keep + fresh");
        let keep = items.iter().find(|i| i["id"] == "keep").unwrap();
        assert_eq!(keep["title"], "新标题", "内容以远端为准");
        assert_eq!(keep["readCount"], 9);
        assert_eq!(keep["tags"][1], TAG_DONE, "本地标签保住了");
        assert!(keep["editedAt"].as_i64().unwrap() > 0, "仍算未回写");

        let fresh = items.iter().find(|i| i["id"] == "fresh").unwrap();
        assert_eq!(fresh["title"], "远端新增");
        assert_eq!(fresh["editedAt"], 0, "远端来的不算本地改动");

        let _ = std::fs::remove_dir_all(&data);
    }

    /// 改标签：去空/去重/截断/限量，并进标签字典，同时打上「本地已改」
    #[test]
    fn tag_set_normalizes_and_marks_edited() {
        let (_db, module, data, _cfg) = setup();
        let h = &module.handle;
        let out = h
            .apply_payload(&serde_json::json!({
                "app": "clippings", "formatVersion": 1, "exportedAt": "2026-12-08T09:00:00.000Z",
                "clips": [{
                    "id": "c1", "type": "link", "title": "海洋渔业图层组织", "summary": "摘要",
                    "source": "公众号", "url": "https://example.com/a", "domain": "mp.weixin.qq.com",
                    "tags": ["GIS"], "createdAt": "2026-12-07T10:12:00.000Z",
                    "imageFileName": null, "readCount": 3
                }],
                "tags": [{ "name": "GIS", "color": 0, "sort": 0 }], "settings": {}, "images": []
            }))
            .unwrap();
        assert_eq!(out["added"].as_u64(), Some(1));

        let res = h
            .tag_set(&serde_json::json!({
                "id": "c1",
                // 空串 / 前后空白 / 重复 / 超长 都要被规整掉
                "tags": ["  GIS  ", "", "已完成", "已完成", "   ", "超长标签超长标签超长标签超长标签超长标签超长标签超长标签超长标签"]
            }))
            .unwrap();
        let tags: Vec<String> = serde_json::from_value(res["tags"].clone()).unwrap();
        assert_eq!(
            tags,
            vec![
                "GIS".to_string(),
                "已完成".to_string(),
                // 32 字输入 → 截断到 24 字（6 组）
                "超长标签超长标签超长标签超长标签超长标签超长标签".to_string()
            ]
        );
        assert!(res["editedAt"].as_i64().unwrap() > 0, "本地改动要有时间戳");

        // 列表里能读到新标签 + editedAt
        let list = module.handle.list(&serde_json::json!({})).unwrap();
        let item = &list["items"][0];
        assert_eq!(item["tags"][1], "已完成");
        assert!(item["editedAt"].as_i64().unwrap() > 0);
        // 标签字典里也应有「已完成」，下次补全能选到
        let names: Vec<String> = list["tags"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["name"].as_str().unwrap().to_string())
            .collect();
        assert!(names.contains(&"已完成".to_string()), "字典里缺少新标签：{names:?}");

        let _ = std::fs::remove_dir_all(&data);
    }

    /// 回写格式自洽：export_snapshot 的输出能被 apply_payload 原样吃回去
    #[test]
    fn export_snapshot_round_trips_through_apply() {
        let (_db, module, data, _cfg) = setup();
        let h = &module.handle;
        h.apply_payload(&serde_json::json!({
            "app": "clippings", "formatVersion": 1, "exportedAt": "2026-12-08T09:00:00.000Z",
            "clips": [
                { "id": "c1", "type": "link", "title": "A", "summary": "s1", "source": "公众号",
                  "url": "https://a.example", "domain": "a.example", "tags": ["GIS"],
                  "createdAt": "2026-12-07T10:12:00.000Z", "imageFileName": null, "readCount": 1 },
                { "id": "c2", "type": "text", "title": "B", "summary": "s2", "source": "手动",
                  "url": "", "domain": "", "tags": [],
                  "createdAt": "2026-12-06T10:12:00.000Z", "imageFileName": null, "readCount": 0 }
            ],
            "tags": [{ "name": "GIS", "color": 0, "sort": 0 }], "settings": {}, "images": []
        }))
        .unwrap();
        h.tag_set(&serde_json::json!({ "id": "c1", "tags": ["GIS", TAG_DONE] })).unwrap();

        let snap = module.handle.export_snapshot().unwrap();
        let clips = snap.0;
        let tags = snap.1;
        assert_eq!(clips.len(), 2);
        assert_eq!(clips.iter().filter(|c| c["type"] == "link").count(), 1, "字段名要能被 apply 认（type 而非 kind）");
        assert!(tags.iter().any(|t| t["name"] == TAG_DONE));

        // 换一个干净实例吃回去：条数、标签、标题都要一致
        let (_db2, module2, data2, _cfg2) = setup();
        let out = module2
            .handle
            .apply_payload(&serde_json::json!({
                "app": "clippings", "formatVersion": 1, "exportedAt": "2026-12-08T09:00:00.000Z",
                "clips": clips, "tags": tags, "settings": {}, "images": []
            }))
            .unwrap();
        assert_eq!(out["total"].as_u64(), Some(2));
        let list = module2.handle.list(&serde_json::json!({})).unwrap();
        let first = &list["items"][0];
        assert_eq!(first["title"], "A", "按 createdAt 倒序：12-07 在 12-06 前面");
        let a = list["items"].as_array().unwrap().iter().find(|i| i["title"] == "A").unwrap();
        assert_eq!(a["tags"][1], TAG_DONE);
        assert_eq!(a["readCount"], 1);

        let _ = std::fs::remove_dir_all(&data);
        let _ = std::fs::remove_dir_all(&data2);
    }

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

        let config = Arc::new(ConfigStore::open(&data.join("config.json")).unwrap());
        let module = ClippingsModule::new(db.clone(), bus, config.clone(), data.clone());
        let mut registry = ck_kernel::ModuleRegistry::new();
        registry.register(Arc::new(ClippingsModule::new(
            db.clone(),
            Arc::new(EventBus::new()),
            config,
            data.clone(),
        )) as Arc<dyn DomainModule>);
        registry.migrate_all(&db).unwrap();

        // 这个用例验证「旧版 clip_settings / 本地文件」的回退路径仍有效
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
