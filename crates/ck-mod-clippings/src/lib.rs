//! 剪藏域：把 ClippingsAPP 同步到 Gitee / GitHub 的剪藏「只读镜像」读到本地来用。
//!
//! 数据契约（与 ClippingsAPP `lib/sync.dart` / `lib/backup.dart` 一致）：
//! **远端按日期拆分**，同步目录（默认 `clippings/`）下每天一个 `YYYY-MM-DD.json`：
//! ```json
//! { "app": "clippings", "formatVersion": 1, "kind": "day", "date": "2026-12-16",
//!   "clips": [ …当天的剪藏… ], "tags": [ …全量标签快照（每天文件都带）… ] }
//! ```
//! 每个日期文件不含易变时间戳（同一天内容没变时整文件字节相同，App 推送时可直接跳过）；
//! 目录里的其它文件（含旧版整份 `backup.json`）会被忽略。
//!
//! 兼容旧布局：目录里还没有日期文件时，回退读旧的整份 `backup.json`
//! （`{app, formatVersion, exportedAt, clips, tags, settings, images}`）。
//!
//! 回写（ConsoleKit 改标签后「回写云端」）：按同样规则把本地库重新拆成日期文件，
//! 逐天与远端比较——内容相同的不写；只上传变化过的日期。
//!
//! 为什么默认只读：ClippingsAPP 那边是"手机采集 → 推备份"的单向流；ConsoleKit 只负责看，
//! 回写会让两端的写入互相覆盖（Contents API 没有合并语义，只有整文件覆盖 + sha 乐观锁）。
//!
//! 依赖红线（R1）：只依赖 `ck-kernel`。表前缀 `clip_`（R5）。

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use ck_kernel::{
    CommandEntry, ConfigStore, DomainId, DomainModule, DomainStats, EventBus, KernelDb, KernelError,
    RemoteEntry, RemoteRepo,
};

/// 默认值（仓库本身在设置页的「云端仓库」里配，token 绝不写进代码）
/// 固定标签：详情里「标记完成」一键打上它，回写后 ClippingsAPP 里也能看到
pub const TAG_DONE: &str = "已完成";

const DEFAULT_PLATFORM: &str = "gitee";
const DEFAULT_BRANCH: &str = "master";
/// 剪藏同步目录（新布局：该目录下按日期放 `YYYY-MM-DD.json`；旧配置写的 `.../backup.json` 会自动取所在目录）
const DEFAULT_PATH: &str = "clippings";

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
    (
        3,
        // 本地删除的剪藏（墓碑）：回写前刷新/合并不能把它们复活；回写时把当天文件改成不含它
        "CREATE TABLE IF NOT EXISTS clip_deleted (
            id         TEXT PRIMARY KEY,
            day        TEXT NOT NULL DEFAULT '',
            deleted_at INTEGER NOT NULL
        );",
    ),
    (
        4,
        // 远端 config.json 同步下来的配置信息（标签字典在 clip_tags；这里是设置等只读镜像）
        "CREATE TABLE IF NOT EXISTS clip_remote_config (
            k TEXT PRIMARY KEY,
            v TEXT NOT NULL
        );",
    ),
    (
        5,
        // 本地审阅备注：用户在 ConsoleKit 里给剪藏补的说明（只存本地库，不参与远端覆盖）
        "ALTER TABLE clip_items ADD COLUMN note TEXT NOT NULL DEFAULT '';",
    ),
];

/// 同步目录：兼容旧配置里写的 `clippings/backup.json`（整份单文件），自动取其所在目录
fn sync_dir_of(path: &str) -> String {
    let mut dir = path.trim().replace('\\', "/");
    if dir.to_ascii_lowercase().ends_with(".json") {
        dir = match dir.rfind('/') {
            Some(i) => dir[..i].to_string(),
            None => String::new(),
        };
    }
    let joined = dir
        .split('/')
        .filter(|s| !s.is_empty() && *s != ".")
        .collect::<Vec<_>>()
        .join("/");
    if joined.is_empty() { "clippings".into() } else { joined }
}

/// 配置同步文件名：ClippingsAPP v1.6.12 起标签字典 + 白名单设置单独放这里，日期文件只放内容
const CONFIG_FILE: &str = "config.json";

/// 是否是远端配置同步文件（`config.json`）
fn is_config_file(name: &str) -> bool {
    name == CONFIG_FILE
}

/// 远端同步版本指纹：覆盖所有日期文件 + config.json 的 name+sha（任一变化都算远端有新版本）
/// 返回 (日期文件数, 版本字符串)
fn sync_version(entries: &[RemoteEntry]) -> (usize, String) {
    let mut files: Vec<&RemoteEntry> = entries
        .iter()
        .filter(|e| !e.is_dir && (is_day_file(&e.name) || is_config_file(&e.name)))
        .collect();
    files.sort_by(|a, b| a.name.cmp(&b.name));
    let mut fp = String::new();
    let mut days = 0usize;
    for e in &files {
        fp.push_str(&format!("{}:{}\n", e.name, e.sha));
        if is_day_file(&e.name) {
            days += 1;
        }
    }
    (
        days,
        format!("days:{}:{:016x}", days, fnv1a64(fp.as_bytes())),
    )
}

/// `YYYY-MM-DD.json`（按日期拆分的文件名；其它文件如 backup.json 忽略）
fn is_day_file(name: &str) -> bool {
    let b = name.as_bytes();
    if b.len() != 15 {
        return false;
    }
    b[4] == b'-'
        && b[7] == b'-'
        && &b[10..] == b".json"
        && b[0..4]
            .iter()
            .chain(b[5..7].iter())
            .chain(b[8..10].iter())
            .all(|c| c.is_ascii_digit())
}

/// createdAt 字符串的日期部分（缺失/异常归到 1970-01-01，和 ClippingsAPP 分天规则一致）
fn day_of_created(raw: &str) -> String {
    let b = raw.as_bytes();
    let ok = b.len() >= 10
        && b[4] == b'-'
        && b[7] == b'-'
        && b[0..4]
            .iter()
            .chain(b[5..7].iter())
            .chain(b[8..10].iter())
            .all(|c| c.is_ascii_digit());
    if ok {
        raw[..10].to_string()
    } else {
        "1970-01-01".to_string()
    }
}

fn fnv1a64(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    for b in bytes {
        h ^= *b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

/// 远端读完的结果：统一后的整份 payload（供 diff/merge/apply 复用）+ 版本信息
struct RemoteFetched {
    body: serde_json::Value,
    repo: RemoteRepo,
    /// 比较「远端有没有新变化」的版本指纹：
    /// 日期文件布局 = 所有 `YYYY-MM-DD.json` 的 name+sha 指纹；旧单文件布局 = exportedAt
    version: String,
    /// 展示给用户的「远端版本」
    display: String,
    /// "daily" | "legacy"
    layout: &'static str,
    day_files: usize,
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

    /// 远端同步配置（config.json）的只读镜像：设置 + 是否拿到过 config.json
    fn remote_config_json(&self) -> serde_json::Value {
        self.db
            .with_conn(|conn| {
                let get = |k: &str| -> Option<String> {
                    conn.query_row("SELECT v FROM clip_remote_config WHERE k=?1", [k], |r| r.get(0))
                        .ok()
                };
                let settings: serde_json::Value = get("settings")
                    .and_then(|s| serde_json::from_str(&s).ok())
                    .unwrap_or_else(|| serde_json::json!({}));
                let has_config = get("hasConfig").map(|s| s == "1").unwrap_or(false);
                let updated_at = get("updatedAt")
                    .and_then(|s| s.parse::<i64>().ok())
                    .unwrap_or(0);
                Ok(serde_json::json!({
                    "hasConfig": has_config,
                    "settings": settings,
                    "updatedAt": updated_at,
                }))
            })
            .unwrap_or_else(|_| serde_json::json!({ "hasConfig": false, "settings": {}, "updatedAt": 0 }))
    }

    /// 上次从远端 config.json 读到的设置（回写 config.json 时原样保留；没有就空对象）
    fn stored_remote_settings(&self) -> serde_json::Value {
        self.db
            .with_conn(|conn| {
                let raw: Option<String> = conn
                    .query_row(
                        "SELECT v FROM clip_remote_config WHERE k='settings'",
                        [],
                        |r| r.get(0),
                    )
                    .ok();
                Ok(raw
                    .and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok())
                    .filter(|v| v.is_object())
                    .unwrap_or_else(|| serde_json::json!({})))
            })
            .unwrap_or_else(|_| serde_json::json!({}))
    }

    /// 取远端数据（refresh / diff / merge 共用）
    ///
    /// 新布局：列 `clippings/` 目录 → 读全部 `YYYY-MM-DD.json` + `config.json` →
    /// 合并成一份 payload（标签/设置来自 config.json；没有 config 时退回旧日期文件里的 tags）。
    /// 兼容旧布局：目录里还没有日期文件时，读旧的整份 `backup.json`。
    fn fetch_remote(&self) -> Result<RemoteFetched, KernelError> {
        let repo = self.resolve_repo().ok_or_else(|| {
            KernelError::Module("还没配置云端仓库：设置 → 云端仓库（Gitee / GitHub 通用）".into())
        })?;
        if repo.token.trim().is_empty() {
            return Err(KernelError::Module("还没填访问令牌：设置 → 云端仓库".into()));
        }
        let dir = sync_dir_of(&repo.path);

        // ① 新布局：目录下按日期拆分的 YYYY-MM-DD.json（+ 可选 config.json）
        let entries = match repo.list_dir(&dir) {
            Ok(v) => v,
            Err(e) => {
                let msg = e.to_string();
                self.log_sync("error", &msg, 0, 0, 0);
                return Err(KernelError::Module(msg));
            }
        };
        let (_, version) = sync_version(&entries);
        let config_entry = entries
            .iter()
            .find(|e| !e.is_dir && is_config_file(&e.name))
            .cloned();
        let mut days: Vec<RemoteEntry> = entries
            .into_iter()
            .filter(|e| !e.is_dir && is_day_file(&e.name))
            .collect();
        days.sort_by(|a, b| a.name.cmp(&b.name));

        if !days.is_empty() {
            let mut clips: Vec<serde_json::Value> = Vec::new();
            // 旧日期文件里带的 tags（v1.6.11 及以前）：只在没有 config.json 时兜底用
            let mut fallback_tags: Vec<serde_json::Value> = Vec::new();
            let mut tag_seen: HashSet<String> = HashSet::new();
            let mut ok_days = 0usize;
            let mut skipped = 0usize;

            for e in &days {
                let path = format!("{dir}/{}", e.name);
                let raw = match repo.fetch_path(&path) {
                    Ok(Some((raw, _))) => raw,
                    Ok(None) => {
                        skipped += 1;
                        continue;
                    }
                    Err(err) => {
                        let msg = err.to_string();
                        self.log_sync("error", &msg, 0, 0, 0);
                        return Err(KernelError::Module(msg));
                    }
                };
                // 单个坏文件跳过，不影响其它日期（与 ClippingsAPP parseDailySyncFiles 一致）
                let Ok(v) = Self::parse_payload_text(&raw) else {
                    skipped += 1;
                    continue;
                };
                if v.get("app").and_then(|a| a.as_str()) != Some("clippings") {
                    skipped += 1;
                    continue;
                }
                let Some(arr) = v.get("clips").and_then(|c| c.as_array()) else {
                    skipped += 1;
                    continue;
                };
                clips.extend(arr.iter().cloned());
                if let Some(ts) = v.get("tags").and_then(|t| t.as_array()) {
                    for t in ts {
                        let name = t.get("name").and_then(|x| x.as_str()).unwrap_or("");
                        if !name.is_empty() && tag_seen.insert(name.to_string()) {
                            fallback_tags.push(t.clone());
                        }
                    }
                }
                ok_days += 1;
            }

            if ok_days == 0 {
                let msg = format!(
                    "远端 {} 个日期文件都没法解析（先在 ClippingsAPP 里重新同步一次）",
                    days.len()
                );
                self.log_sync("error", &msg, 0, 0, 0);
                return Err(KernelError::Module(msg));
            }

            // 本地已删但还没回写的：远端还带着，先滤掉，别让刷新/合并把它们复活
            let deleted = self.pending_deleted_ids();
            if !deleted.is_empty() {
                clips.retain(|c| {
                    c.get("id")
                        .and_then(|v| v.as_str())
                        .map(|id| !deleted.contains(id))
                        .unwrap_or(true)
                });
            }

            // config.json：标签字典 + 设置（ClippingsAPP v1.6.12+）
            let mut tags = fallback_tags;
            let mut settings = serde_json::json!({});
            let mut has_config = false;
            if let Some(cfg) = &config_entry {
                let path = format!("{dir}/{}", cfg.name);
                match repo.fetch_path(&path) {
                    Ok(Some((raw, _))) => match Self::parse_payload_text(&raw) {
                        Ok(v)
                            if v.get("app").and_then(|a| a.as_str()) == Some("clippings")
                                && v.get("kind")
                                    .and_then(|k| k.as_str())
                                    .map(|k| k == "config")
                                    .unwrap_or(true) =>
                        {
                            has_config = true;
                            if let Some(ts) = v.get("tags").and_then(|t| t.as_array()) {
                                let mut seen = HashSet::new();
                                tags = ts
                                    .iter()
                                    .filter(|t| {
                                        let name = t.get("name").and_then(|n| n.as_str()).unwrap_or("");
                                        !name.is_empty() && seen.insert(name.to_string())
                                    })
                                    .cloned()
                                    .collect();
                            } else {
                                tags = Vec::new();
                            }
                            settings = v
                                .get("settings")
                                .filter(|s| s.is_object())
                                .cloned()
                                .unwrap_or_else(|| serde_json::json!({}));
                        }
                        _ => skipped += 1,
                    },
                    Ok(None) => skipped += 1,
                    Err(err) => {
                        let msg = err.to_string();
                        self.log_sync("error", &msg, 0, 0, 0);
                        return Err(KernelError::Module(msg));
                    }
                }
            }

            let latest = days
                .last()
                .map(|e| e.name.trim_end_matches(".json").to_string())
                .unwrap_or_default();
            let mut display = format!("{latest} · {} 个日期文件", days.len());
            if has_config {
                display.push_str(" · config");
            }
            if skipped > 0 {
                display.push_str(&format!("（跳过 {skipped} 个坏文件）"));
            }
            let body = serde_json::json!({
                "app": "clippings",
                "formatVersion": 1,
                "kind": "day-merged",
                "exportedAt": display,
                "_version": version,
                "_layout": "daily",
                "_dayFiles": days.len(),
                "_skippedFiles": skipped,
                "_config": has_config,
                "clips": clips,
                "tags": tags,
                "settings": settings,
                "images": [],
            });
            return Ok(RemoteFetched {
                body,
                repo,
                version,
                display,
                layout: "daily",
                day_files: days.len(),
            });
        }

        // ② 兼容旧布局：整份 backup.json（目录里还没有日期文件时）
        let legacy_path = if repo.path.trim().to_ascii_lowercase().ends_with(".json") {
            repo.path.trim().to_string()
        } else {
            format!("{dir}/backup.json")
        };
        let payload = match repo.fetch_path(&legacy_path) {
            Ok(Some((content, _))) => content,
            Ok(None) => {
                let msg = format!(
                    "远端还没有 {} 下的日期文件（YYYY-MM-DD.json）—— 先在 ClippingsAPP 里点「同步到云端」再回来刷新",
                    dir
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
        let mut body = Self::parse_payload_text(&payload).map_err(|e| {
            KernelError::Module(format!(
                "剪藏文件解析失败：{e}（常见原因：标题被截断在 emoji 中间、或路径里有未转义的反斜杠；已自动尝试修复仍不行，可让手机端重新同步一次）"
            ))
        })?;
        let deleted = self.pending_deleted_ids();
        if !deleted.is_empty() {
            if let Some(arr) = body.get_mut("clips").and_then(|c| c.as_array_mut()) {
                arr.retain(|c| {
                    c.get("id")
                        .and_then(|v| v.as_str())
                        .map(|id| !deleted.contains(id))
                        .unwrap_or(true)
                });
            }
        }
        let display = body
            .get("exportedAt")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let version = display.clone();
        Ok(RemoteFetched {
            body,
            repo,
            version,
            display,
            layout: "legacy",
            day_files: 0,
        })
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


    /// 拉远端 → 解析 → 落库。返回 {added, updated, removed, total, exportedAt, layout, dayFiles}
    fn refresh(&self) -> Result<serde_json::Value, KernelError> {
        let f = self.fetch_remote()?;
        let stats = self.apply_payload(&f.body)?;
        let total = stats["total"].as_u64().unwrap_or(0);
        let added = stats["added"].as_u64().unwrap_or(0);
        let updated = stats["updated"].as_u64().unwrap_or(0);
        // lastExportAt 存版本指纹（不是展示文案）：下次对比才知道远端有没有真变化
        self.set_setting("lastExportAt", &f.version)?;
        self.log_sync("ok", &f.display, added, updated, total);
        self.bus.publish(
            "clippings.synced",
            &serde_json::json!({ "total": total, "added": added, "updated": updated }),
        );
        Ok(serde_json::json!({
            "added": added, "updated": updated,
            "removed": stats["removed"].as_u64().unwrap_or(0),
            "total": total, "exportedAt": f.display,
            "layout": f.layout, "dayFiles": f.day_files,
            "repo": self.config_json()["repoLabel"].clone(),
        }))
    }

    /// 本地库 vs 远端文件：分组出「远端独有 / 本地独有 / 内容变更 / 标签冲突」
    ///
    /// 说明一个前提：没有「上次拉取时的基线」，所以标签侧只能靠 `edited_at` 判断
    /// 「本地改过」。本地没改过而远端变了 → 那是远端更新，合并时直接采用远端，不算冲突。
    fn diff_remote(&self) -> Result<serde_json::Value, KernelError> {
        let f = self.fetch_remote()?;
        let mut out = self.build_diff(&f.body)?;
        out["repo"] = serde_json::json!(f.repo.label());
        let shown_path = if f.layout == "daily" {
            format!("{}/YYYY-MM-DD.json", sync_dir_of(&f.repo.path))
        } else {
            f.repo.path.clone()
        };
        out["path"] = serde_json::json!(shown_path);
        out["remoteLayout"] = serde_json::json!(f.layout);
        out["remoteDayFiles"] = serde_json::json!(f.day_files);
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
        // 日期文件布局的 exportedAt 是展示文案，真正的版本指纹在 _version
        let remote_version = body
            .get("_version")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string())
            .unwrap_or_else(|| remote_exported.clone());
        Ok(serde_json::json!({
            "remoteExportedAt": remote_exported,
            "lastExportedAt": last_exported,
            "remoteChanged": !last_exported.is_empty() && last_exported != remote_version,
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
        let f = self.fetch_remote()?;
        let mut out = self.merge_with(&f.body)?;
        out["repo"] = serde_json::json!(f.repo.label());
        self.log_sync(
            "merge",
            &format!("{} · {}", f.repo.label(), f.display),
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
        let version = body
            .get("_version")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string())
            .unwrap_or_else(|| exported_at.clone());
        self.set_setting("lastExportAt", &version)?;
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

            // 远端配置（config.json / 旧 backup.json 里的 settings）：标签已在上面的 clip_tags 落库，
            // 这里把设置原样存成只读镜像，界面「仓库」弹窗里能看
            let remote_settings = body
                .get("settings")
                .filter(|s| s.is_object())
                .cloned()
                .unwrap_or_else(|| serde_json::json!({}));
            let has_config = body.get("_config").and_then(|v| v.as_bool()).unwrap_or(false);
            conn.execute(
                "INSERT OR REPLACE INTO clip_remote_config (k, v) VALUES ('settings', ?1)",
                [remote_settings.to_string()],
            )
            .map_err(|e| KernelError::Db(e.to_string()))?;
            conn.execute(
                "INSERT OR REPLACE INTO clip_remote_config (k, v) VALUES ('hasConfig', ?1)",
                [if has_config { "1" } else { "0" }],
            )
            .map_err(|e| KernelError::Db(e.to_string()))?;
            conn.execute(
                "INSERT OR REPLACE INTO clip_remote_config (k, v) VALUES ('updatedAt', ?1)",
                [now.to_string()],
            )
            .map_err(|e| KernelError::Db(e.to_string()))?;

            conn.execute("COMMIT", [])
                .map_err(|e| KernelError::Db(e.to_string()))?;
            Ok(serde_json::json!({
                "added": added, "updated": updated, "removed": removed,
                "total": keep.len(), "exportedAt": exported_at,
            }))
        })
    }

    /// 删除一条剪藏（本地移除 + 记墓碑）：
    /// 回写前刷新/合并不会复活它；回写时把该天文件改写成不含它（甚至空一天）。
    fn clip_delete(&self, args: &serde_json::Value) -> Result<serde_json::Value, KernelError> {
        let id = str_arg(args, "id")?;
        let created: Option<String> = self.db.with_conn(|conn| {
            let r = conn
                .query_row(
                    "SELECT created_at FROM clip_items WHERE id=?1",
                    [&id],
                    |r| r.get::<_, String>(0),
                )
                .ok();
            Ok(r)
        })?;
        let Some(created) = created else {
            return Err(KernelError::Module(format!("没有这条剪藏：{id}")));
        };
        let day = day_of_created(&created);
        let now = now_millis();
        self.db.with_conn(|conn| {
            conn.execute("BEGIN IMMEDIATE", [])
                .map_err(|e| KernelError::Db(e.to_string()))?;
            conn.execute(
                "INSERT OR REPLACE INTO clip_deleted (id, day, deleted_at) VALUES (?1,?2,?3)",
                rusqlite::params![id, day, now],
            )
            .map_err(|e| KernelError::Db(e.to_string()))?;
            conn.execute("DELETE FROM clip_items WHERE id=?1", [&id])
                .map_err(|e| KernelError::Db(e.to_string()))?;
            conn.execute("COMMIT", [])
                .map_err(|e| KernelError::Db(e.to_string()))?;
            Ok(())
        })?;
        Ok(serde_json::json!({ "id": id, "day": day, "deletedAt": now }))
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

    /// 每条剪藏的日期归属（`YYYY-MM-DD`，取 createdAt 的日期部分；缺失/异常归到 1970-01-01）
    /// 保存本地审阅备注（只改 ConsoleKit 本地库，不参与回写；内容刷新/合并不会覆盖它）
    fn clip_note(&self, args: &serde_json::Value) -> Result<serde_json::Value, KernelError> {
        let id = str_arg(args, "id")?;
        let note = args
            .get("note")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim()
            .chars()
            .take(4000)
            .collect::<String>();
        self.db.with_conn(|conn| {
            let n = conn
                .execute(
                    "UPDATE clip_items SET note=?1 WHERE id=?2",
                    rusqlite::params![note, id],
                )
                .map_err(|e| KernelError::Db(e.to_string()))?;
            if n == 0 {
                return Err(KernelError::Module(format!("没有这条剪藏：{id}")));
            }
            Ok(())
        })?;
        Ok(serde_json::json!({ "id": id, "note": note }))
    }

    fn clip_day_of(clip: &serde_json::Value) -> String {
        let raw = clip.get("createdAt").and_then(|v| v.as_str()).unwrap_or("");
        day_of_created(raw)
    }

    /// 待同步的删除 id 集合（墓碑）
    fn pending_deleted_ids(&self) -> HashSet<String> {
        self.db
            .with_conn(|conn| {
                let mut stmt = conn
                    .prepare("SELECT id FROM clip_deleted")
                    .map_err(|e| KernelError::Db(e.to_string()))?;
                let rows = stmt
                    .query_map([], |r| r.get::<_, String>(0))
                    .map_err(|e| KernelError::Db(e.to_string()))?;
                let ids = rows
                    .collect::<Result<HashSet<_>, _>>()
                    .map_err(|e| KernelError::Db(e.to_string()))?;
                Ok(ids)
            })
            .unwrap_or_default()
    }

    /// 待同步的删除：(id, 所在日期)
    fn pending_deleted(&self) -> Result<Vec<(String, String)>, KernelError> {
        self.db.with_conn(|conn| {
            let mut stmt = conn
                .prepare("SELECT id, day FROM clip_deleted ORDER BY day, id")
                .map_err(|e| KernelError::Db(e.to_string()))?;
            let rows = stmt
                .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
                .map_err(|e| KernelError::Db(e.to_string()))?;
            let out = rows
                .collect::<Result<Vec<_>, _>>()
                .map_err(|e| KernelError::Db(e.to_string()))?;
            Ok(out)
        })
    }

    /// 按 ClippingsAPP 新同步格式拆成每天一个文件：`YYYY-MM-DD.json` → payload
    ///
    /// v1.6.12 起日期文件**只放当天的 clips**（标签/设置搬去 config.json）；
    /// 不含 exportedAt 这类每次都变的时间，内容没变时整文件相同，远端可跳过。
    fn build_daily_payloads(
        clips: &[serde_json::Value],
    ) -> BTreeMap<String, serde_json::Value> {
        let mut by_day: BTreeMap<String, Vec<serde_json::Value>> = BTreeMap::new();
        for c in clips {
            by_day
                .entry(Self::clip_day_of(c))
                .or_default()
                .push(c.clone());
        }
        let mut out = BTreeMap::new();
        for (date, day_clips) in by_day {
            out.insert(
                format!("{date}.json"),
                serde_json::json!({
                    "app": "clippings",
                    "formatVersion": 1,
                    "kind": "day",
                    "date": date,
                    "clips": day_clips,
                }),
            );
        }
        out
    }

    /// 本地 → 远端：按新存储写回（每天一个 `YYYY-MM-DD.json` + 一个 `config.json`）
    ///
    /// - 日期文件只放 clips；标签字典 + 白名单设置放 `config.json`
    /// - 远端已有且语义一致的文件跳过（不产生提交），不同 PUT+sha 更新，没有 POST 新建
    /// - 保留上次从远端 config.json 读到的设置，不被本地空值覆盖
    /// - 删除墓碑：被删空的日期写 `clips: []`；**不删除**远端其它日期文件（与 App 一致）
    fn push_remote(&self) -> Result<serde_json::Value, KernelError> {
        let repo = self.resolve_repo().ok_or_else(|| {
            KernelError::Module("还没配置云端仓库：设置 → 云端仓库（Gitee / GitHub 通用）".into())
        })?;
        if repo.token.trim().is_empty() {
            return Err(KernelError::Module("还没填访问令牌：设置 → 云端仓库".into()));
        }

        let (clips, tags) = self.export_snapshot()?;
        let pending_deleted = self.pending_deleted()?;
        if clips.is_empty() && pending_deleted.is_empty() {
            return Err(KernelError::Module(
                "本地还没有剪藏可回写（先「刷新」从远端拉一次）".into(),
            ));
        }
        let dir = sync_dir_of(&repo.path);
        let mut days = Self::build_daily_payloads(&clips);

        let listing = repo.list_dir(&dir)?;
        let remote: HashMap<String, String> = listing
            .into_iter()
            .filter(|e| !e.is_dir && (is_day_file(&e.name) || is_config_file(&e.name)))
            .map(|e| (e.name, e.sha))
            .collect();

        // 删除的剪藏：如果当天已经没有其它剪藏，也要写一个 clips=[] 的日期文件，
        // 否则远端那一天还留着旧文件，下次刷新会把它复活
        let mut deleted_days: Vec<String> = pending_deleted.iter().map(|(_, d)| d.clone()).collect();
        deleted_days.sort();
        deleted_days.dedup();
        for day in &deleted_days {
            let name = format!("{day}.json");
            days.entry(name).or_insert_with(|| {
                serde_json::json!({
                    "app": "clippings",
                    "formatVersion": 1,
                    "kind": "day",
                    "date": day,
                    "clips": [],
                })
            });
        }
        let day_count = days.len();
        if day_count == 0 {
            return Err(KernelError::Module("没有可回写的日期文件".into()));
        }

        // 配置同步文件：标签取本地字典，设置保留上次从远端 config.json 读到的
        let mut files = days;
        files.insert(
            CONFIG_FILE.to_string(),
            serde_json::json!({
                "app": "clippings",
                "formatVersion": 1,
                "kind": "config",
                "tags": tags,
                "settings": self.stored_remote_settings(),
            }),
        );

        let mut created = 0u64;
        let mut updated = 0u64;
        let mut skipped = 0u64;
        let mut bytes = 0usize;
        let mut errors: Vec<String> = Vec::new();
        let mut config_status = "skipped";

        for (name, payload) in &files {
            let is_cfg = is_config_file(name);
            let label = if is_cfg {
                "config".to_string()
            } else {
                name.trim_end_matches(".json").to_string()
            };
            let path = format!("{dir}/{name}");
            let text = serde_json::to_string_pretty(payload)
                .map_err(|e| KernelError::Module(format!("序列化失败：{e}")))?;
            bytes += text.len();
            let message = if is_cfg {
                "clippings ConsoleKit config".to_string()
            } else {
                format!("clippings ConsoleKit {label}")
            };

            if remote.get(name).map(|s| !s.is_empty()).unwrap_or(false) {
                // 远端已有：按语义比较（不比较缩进/键顺序），相同就跳过，避免无意义提交
                let same = repo
                    .fetch_path(&path)
                    .ok()
                    .flatten()
                    .and_then(|(raw, _)| Self::parse_payload_text(&raw).ok())
                    .map(|old| old == *payload)
                    .unwrap_or(false);
                if same {
                    if is_cfg {
                        config_status = "skipped";
                    } else {
                        skipped += 1;
                    }
                    continue;
                }
                match repo.upload_at(&path, &text, &message) {
                    Ok(_) => {
                        if is_cfg {
                            config_status = "updated";
                        } else {
                            updated += 1;
                        }
                    }
                    Err(e) => errors.push(format!("{label}：{e}")),
                }
            } else {
                match repo.upload_at(&path, &text, &message) {
                    Ok(_) => {
                        if is_cfg {
                            config_status = "created";
                        } else {
                            created += 1;
                        }
                    }
                    Err(first) => {
                        // Gitee 偶发：目录列表还没刷出这个文件，POST 报「已存在」；
                        // 重新取到 sha 后用 PUT 自愈一次
                        let healed = repo
                            .fetch_path(&path)
                            .ok()
                            .flatten()
                            .and_then(|(_, sha)| sha)
                            .map(|_| repo.upload_at(&path, &text, &message).is_ok())
                            .unwrap_or(false);
                        if healed {
                            if is_cfg {
                                config_status = "created";
                            } else {
                                created += 1;
                            }
                        } else {
                            errors.push(format!("{label}：{first}"));
                        }
                    }
                }
            }
        }

        if !errors.is_empty() {
            let msg = format!(
                "部分失败（新 {created} / 改 {updated} / 未变 {skipped}）：{}",
                errors.join("；")
            );
            self.log_sync("error", &msg, 0, updated, clips.len() as u64);
            return Err(KernelError::Module(msg));
        }

        // 回写成功后重新列目录算版本指纹（含 config.json），和下次「对比远端」口径一致
        if let Ok(after) = repo.list_dir(&dir) {
            let (_, version) = sync_version(&after);
            let _ = self.set_setting("lastExportAt", &version);
        }

        let count = clips.len() as u64;
        let latest = files
            .keys()
            .rev()
            .find(|n| is_day_file(n))
            .cloned()
            .unwrap_or_default();
        self.log_sync(
            "push",
            &format!(
                "{} · {}/{}（新 {created} / 改 {updated} / 未变 {skipped}）",
                repo.label(),
                dir,
                latest
            ),
            0,
            count,
            count,
        );
        // 回写成功后本地不再有「未回写」标记，删除墓碑也完成了使命
        let _ = self.db.with_conn(|conn| {
            conn.execute("UPDATE clip_items SET synced_at=?1, edited_at=0", [now_millis()])
                .map_err(|e| KernelError::Db(e.to_string()))?;
            conn.execute("DELETE FROM clip_deleted", [])
                .map_err(|e| KernelError::Db(e.to_string()))
        });

        Ok(serde_json::json!({
            "repo": repo.label(),
            "path": format!("{dir}/YYYY-MM-DD.json"),
            "branch": repo.branch,
            "clips": count,
            "days": day_count,
            "created": created,
            "updated": updated,
            "skipped": skipped,
            "config": config_status,
            "deleted": pending_deleted.len(),
            "bytes": bytes,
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
                        "SELECT id, kind, title, summary, source, url, domain, tags, created_at, image_file, read_count, edited_at, note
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
                            "note": r.get::<_, String>(12)?,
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

        let pending_deletes: i64 = self
            .db
            .with_conn(|conn| {
                Ok(conn
                    .query_row("SELECT COUNT(*) FROM clip_deleted", [], |r| r.get(0))
                    .unwrap_or(0))
            })
            .unwrap_or(0);

        Ok(serde_json::json!({
            "items": items,
            "tags": tags,
            "total": all_count,
            "shown": items.len(),
            "pendingDeletes": pending_deletes,
            "remoteConfig": self.remote_config_json(),
            "config": self.config_json(),
            "repoLabel": self.config_json()["repoLabel"].clone(),
            "lastSync": self.last_sync(),
        }))
    }

    fn get(&self, args: &serde_json::Value) -> Result<serde_json::Value, KernelError> {
        let id = str_arg(args, "id")?;
        self.db.with_conn(|conn| {
            conn.query_row(
                "SELECT id, kind, title, summary, source, url, domain, tags, created_at, image_file, read_count, synced_at, note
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
                        "note": r.get::<_, String>(12)?,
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
            wrap("clip_delete", {
                let h = self.handle.clone();
                move |args| h.clip_delete(&args)
            }),
            wrap("tag_set", {
                let h = self.handle.clone();
                move |args| h.tag_set(&args)
            }),
            wrap("clip_note", {
                let h = self.handle.clone();
                move |args| h.clip_note(&args)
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
        static TEST_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let db = Arc::new(KernelDb::open_in_memory().unwrap());
        let bus = Arc::new(EventBus::new());
        // 每个测试独立数据目录：共用同一个 data_dir 时并行跑会抢 config.json（曾偶发 flaky）
        let seq = TEST_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let data = std::env::temp_dir().join(format!("ck-clip-test-{}-{seq}", std::process::id()));
        let _ = std::fs::remove_dir_all(&data);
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

    /// 极简 HTTP mock：可处理多次请求，按 method/path/body 分发；finish 时返回请求记录
    struct MockServer {
        base: String,
        stop: Arc<std::sync::atomic::AtomicBool>,
        join: std::thread::JoinHandle<Vec<String>>,
    }

    impl MockServer {
        fn start<F>(f: F) -> Self
        where
            F: Fn(&str, &str, &str) -> (u16, String) + Send + 'static,
        {
            use std::io::{Read, Write};
            use std::sync::atomic::{AtomicBool, Ordering};
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            listener.set_nonblocking(true).unwrap();
            let addr = listener.local_addr().unwrap();
            let stop = Arc::new(AtomicBool::new(false));
            let stop2 = stop.clone();
            let join = std::thread::spawn(move || {
                let mut seen: Vec<String> = Vec::new();
                while !stop2.load(Ordering::Relaxed) {
                    match listener.accept() {
                        Ok((mut stream, _)) => {
                            // listener 是非阻塞的；部分平台 accept 出的连接会继承非阻塞标志，
                            // read 立刻 WouldBlock 就把连接丢了 → Windows 上客户端报 10053（曾偶发 flaky）。
                            // 显式改回阻塞，并把读超时放宽，别在 CI 高负载时误杀。
                            let _ = stream.set_nonblocking(false);
                            let _ = stream.set_read_timeout(Some(std::time::Duration::from_secs(5)));
                            let mut buf: Vec<u8> = Vec::new();
                            let mut tmp = [0u8; 4096];
                            let mut header_end = None;
                            let mut content_len = 0usize;
                            loop {
                                match stream.read(&mut tmp) {
                                    Ok(0) => break,
                                    Ok(n) => {
                                        buf.extend_from_slice(&tmp[..n]);
                                        if header_end.is_none() {
                                            if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                                                header_end = Some(pos + 4);
                                                let head = String::from_utf8_lossy(&buf[..pos]);
                                                for line in head.lines() {
                                                    let l = line.to_ascii_lowercase();
                                                    if let Some(v) = l.strip_prefix("content-length:") {
                                                        content_len = v.trim().parse().unwrap_or(0);
                                                    }
                                                }
                                            }
                                        }
                                        if let Some(he) = header_end {
                                            if buf.len() >= he + content_len {
                                                break;
                                            }
                                        }
                                    }
                                    Err(_) => break,
                                }
                            }
                            let Some(he) = header_end else { continue };
                            let head = String::from_utf8_lossy(&buf[..he]).to_string();
                            let req_line = head.lines().next().unwrap_or("");
                            let mut it = req_line.split_whitespace();
                            let method = it.next().unwrap_or("").to_string();
                            let target = it.next().unwrap_or("").to_string();
                            let path = target.split('?').next().unwrap_or("").to_string();
                            let body = String::from_utf8_lossy(&buf[he..]).to_string();
                            seen.push(format!("{method} {path}"));
                            let (status, resp) = f(&method, &path, &body);
                            let h = format!(
                                "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                                resp.len()
                            );
                            let _ = stream.write_all(h.as_bytes());
                            let _ = stream.write_all(resp.as_bytes());
                            let _ = stream.flush();
                        }
                        Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                            std::thread::sleep(std::time::Duration::from_millis(5));
                        }
                        Err(_) => break,
                    }
                }
                seen
            });
            Self {
                base: format!("http://{addr}"),
                stop,
                join,
            }
        }

        fn finish(self) -> Vec<String> {
            self.stop.store(true, std::sync::atomic::Ordering::Relaxed);
            self.join.join().unwrap()
        }
    }

    fn b64(text: &str) -> String {
        use base64::Engine as _;
        base64::engine::general_purpose::STANDARD.encode(text.as_bytes())
    }

    /// Gitee Contents API 的单个文件响应
    fn file_json(name: &str, path: &str, sha: &str, text: &str) -> String {
        serde_json::json!({
            "name": name, "path": path, "sha": sha, "type": "file",
            "content": b64(text), "encoding": "base64",
        })
        .to_string()
    }

    fn share_remote(cfg: &ConfigStore, api_base: &str, path: &str) {
        cfg.set_for_shell(
            "remote",
            serde_json::json!({
                "platform": "gitee", "owner": "milay", "repo": "clippings-storage",
                "branch": "master", "token": "tk",
                "clippingsPath": path,
                "apiBase": api_base
            }),
        )
        .unwrap();
    }

    /// 带内存文件表的状态化 mock 远端（目录/读写都支持），用于回写 + 删除的端到端测试
    #[allow(clippy::type_complexity)]
    fn stateful_remote() -> (
        MockServer,
        Arc<std::sync::Mutex<std::collections::BTreeMap<String, String>>>,
    ) {
        let files: Arc<std::sync::Mutex<std::collections::BTreeMap<String, String>>> =
            Arc::new(std::sync::Mutex::new(std::collections::BTreeMap::new()));
        let f2 = files.clone();
        let srv = MockServer::start(move |m, path, body| {
            use base64::Engine as _;
            if path.ends_with("/contents/clippings") && m == "GET" {
                let map = f2.lock().unwrap();
                let arr: Vec<serde_json::Value> = map
                    .iter()
                    .map(|(name, text)| {
                        serde_json::json!({
                            "name": name, "path": format!("clippings/{name}"),
                            "sha": format!("{:016x}", fnv1a64(text.as_bytes())), "type": "file"
                        })
                    })
                    .collect();
                return (200, serde_json::Value::Array(arr).to_string());
            }
            if let Some(rest) = path.split("/contents/clippings/").nth(1) {
                let name = rest.to_string();
                if m == "GET" {
                    let map = f2.lock().unwrap();
                    return match map.get(&name) {
                        Some(text) => (
                            200,
                            file_json(
                                &name,
                                &format!("clippings/{name}"),
                                &format!("{:016x}", fnv1a64(text.as_bytes())),
                                text,
                            ),
                        ),
                        None => (200, "[]".into()),
                    };
                }
                // 模拟 Gitee 的真实规则：已存在的文件用 POST 会 400（更新必须 PUT + sha）
                if m == "POST" && f2.lock().unwrap().contains_key(&name) {
                    return (400, "{\"message\":\"文件名已存在\"}".into());
                }
                if m == "PUT" || m == "POST" {
                    let v: serde_json::Value = serde_json::from_str(body).unwrap();
                    let content = v["content"].as_str().unwrap();
                    let text = String::from_utf8(
                        base64::engine::general_purpose::STANDARD.decode(content).unwrap(),
                    )
                    .unwrap();
                    f2.lock().unwrap().insert(name, text);
                    return (200, "{\"content\":{\"sha\":\"ok\"}}".into());
                }
            }
            (404, "{}".into())
        });
        (srv, files)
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
                || err.contains("远端还没有")
                || err.contains("不是目录"),
            "HTTP 链路应走通并给出可读结论：{err}"
        );
        let _ = std::fs::remove_dir_all(&data);
    }

    /// 端到端（旧布局兼容）：目录里只有旧的整份 backup.json 时回退读它
    #[test]
    fn refresh_against_legacy_backup_json() {
        let (db, module, data, cfg) = setup();
        let h = &module.handle;
        let payload = serde_json::json!({
            "app": "clippings", "formatVersion": 1, "exportedAt": "2026-12-08T09:00:00.000Z",
            "clips": [{
                "id": "c1", "type": "link", "title": "海洋渔业图层组织", "summary": "摘要",
                "source": "公众号", "url": "https://example.com/a", "domain": "mp.weixin.qq.com",
                "tags": ["GIS"], "createdAt": "2026-12-07T10:12:00.000Z",
                "imageFileName": null, "readCount": 3
            }],
            "tags": [{ "name": "GIS", "color": 0, "sort": 0 }], "settings": {}, "images": []
        })
        .to_string();
        let list = serde_json::json!([
            { "name": "backup.json", "path": "clippings/backup.json", "sha": "abc", "type": "file" }
        ])
        .to_string();
        let file = file_json("backup.json", "clippings/backup.json", "abc", &payload);
        let srv = MockServer::start(move |_m, path, _b| {
            if path.ends_with("/contents/clippings") {
                (200, list.clone())
            } else if path.ends_with("/contents/clippings/backup.json") {
                (200, file.clone())
            } else {
                (404, "{}".into())
            }
        });

        // 旧配置写着 clippings/backup.json：应自动取其所在目录 clippings
        share_remote(&cfg, &srv.base, "clippings/backup.json");
        let out = h.refresh().unwrap();
        assert_eq!(out["added"].as_u64(), Some(1));
        assert_eq!(out["total"].as_u64(), Some(1));
        assert_eq!(out["layout"].as_str(), Some("legacy"), "应是兼容旧布局：{out}");
        assert_eq!(h.list(&serde_json::json!({})).unwrap()["items"].as_array().unwrap().len(), 1);
        let last = h.last_sync();
        assert_eq!(last["status"].as_str(), Some("ok"));
        assert_eq!(last["total"].as_i64(), Some(1));

        let _ = db;
        let _ = srv.finish();
        let _ = std::fs::remove_dir_all(&data);
    }

    fn daily(day: &str, clips: serde_json::Value, tags: serde_json::Value) -> String {
        serde_json::json!({
            "app": "clippings", "formatVersion": 1, "kind": "day", "date": day,
            "clips": clips, "tags": tags,
        })
        .to_string()
    }

    /// 新布局：目录下按日期拆分的 YYYY-MM-DD.json → 合并落库；backup.json 被忽略
    #[test]
    fn refresh_reads_daily_files_and_merges() {
        let (db, module, data, cfg) = setup();
        let h = &module.handle;
        let d1 = daily(
            "2026-12-07",
            serde_json::json!([{ "id": "c1", "type": "link", "title": "周一的", "summary": "s1",
                "source": "x", "url": "https://a", "domain": "a", "tags": ["GIS"],
                "createdAt": "2026-12-07T10:00:00.000", "imageFileName": null, "readCount": 1 }]),
            serde_json::json!([{ "name": "GIS", "color": 1, "sort": 0 }]),
        );
        let d2 = daily(
            "2026-12-08",
            serde_json::json!([{ "id": "c2", "type": "text", "title": "周二的", "summary": "s2",
                "source": "", "url": "", "domain": "", "tags": ["GIS", "已完成"],
                "createdAt": "2026-12-08T11:00:00.000", "imageFileName": null, "readCount": 0 }]),
            serde_json::json!([
                { "name": "GIS", "color": 9, "sort": 0 },
                { "name": "已完成", "color": 2, "sort": 1 }
            ]),
        );
        // 旧备份文件还在：必须被忽略
        let stale = serde_json::json!({ "app": "other", "clips": [] }).to_string();
        let bumped = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let b2 = bumped.clone();
        let (d1c, d2c, stale_c) = (d1.clone(), d2.clone(), stale.clone());
        let srv = MockServer::start(move |_m, path, _b| {
            if path.ends_with("/contents/clippings") {
                let sha2 = if b2.load(std::sync::atomic::Ordering::Relaxed) { "s2b" } else { "s2" };
                return (
                    200,
                    serde_json::json!([
                        { "name": "backup.json", "path": "clippings/backup.json", "sha": "old", "type": "file" },
                        { "name": "2026-12-07.json", "path": "clippings/2026-12-07.json", "sha": "s1", "type": "file" },
                        { "name": "2026-12-08.json", "path": "clippings/2026-12-08.json", "sha": sha2, "type": "file" },
                        { "name": "notes.txt", "path": "clippings/notes.txt", "sha": "n1", "type": "file" },
                        { "name": "sub", "path": "clippings/sub", "sha": "d1", "type": "dir" }
                    ])
                    .to_string(),
                );
            }
            if path.ends_with("/contents/clippings/2026-12-07.json") {
                return (200, file_json("2026-12-07.json", "clippings/2026-12-07.json", "s1", &d1c));
            }
            if path.ends_with("/contents/clippings/2026-12-08.json") {
                return (200, file_json("2026-12-08.json", "clippings/2026-12-08.json", "s2", &d2c));
            }
            if path.ends_with("/contents/clippings/backup.json") {
                return (200, file_json("backup.json", "clippings/backup.json", "old", &stale_c));
            }
            (404, "{}".into())
        });

        // 新配置只写目录 clippings
        share_remote(&cfg, &srv.base, "clippings");

        let out = h.refresh().unwrap();
        assert_eq!(out["added"].as_u64(), Some(2), "{out}");
        assert_eq!(out["total"].as_u64(), Some(2));
        assert_eq!(out["layout"].as_str(), Some("daily"));
        assert_eq!(out["dayFiles"].as_u64(), Some(2));

        let list = h.list(&serde_json::json!({})).unwrap();
        assert_eq!(list["items"].as_array().unwrap().len(), 2);
        // 标签按名字去重（GIS 取第一份文件的定义）
        let tags = list["tags"].as_array().unwrap();
        assert_eq!(tags.len(), 2, "{tags:?}");
        assert!(tags.iter().any(|t| t["name"] == "已完成"));

        // 版本没变 → remoteChanged = false
        let d = h.diff_remote().unwrap();
        assert_eq!(d["remoteChanged"], false, "{d}");
        assert_eq!(d["remoteLayout"], "daily");
        assert_eq!(d["remoteDayFiles"], 2);
        assert!(d["remoteExportedAt"].as_str().unwrap().contains("2026-12-08"));

        // 远端多了一个 sha（手机端推送过）→ remoteChanged = true
        bumped.store(true, std::sync::atomic::Ordering::Relaxed);
        let d2 = h.diff_remote().unwrap();
        assert_eq!(d2["remoteChanged"], true, "sha 变了应视为远端有新版本：{d2}");

        let seen = srv.finish();
        assert!(seen.iter().any(|l| l.contains("2026-12-07.json")), "{seen:?}");
        assert!(
            !seen.iter().any(|l| l.ends_with("contents/clippings/backup.json")),
            "旧 backup.json 不该被读：{seen:?}"
        );
        let _ = db;
        let _ = std::fs::remove_dir_all(&data);
    }

    /// 删除：本地立刻移除记墓碑；刷新不复活；回写把当天文件改成空（或去掉该条）并清墓碑
    #[test]
    fn delete_tombstone_hides_until_push_and_clears() {
        let (db, module, data, cfg) = setup();
        let h = &module.handle;
        h.apply_payload(&serde_json::json!({
            "app": "clippings", "formatVersion": 1, "exportedAt": "2026-12-08T00:00:00.000Z",
            "clips": [
                { "id": "c1", "type": "link", "title": "要删的", "summary": "", "source": "", "url": "",
                  "domain": "a", "tags": [], "createdAt": "2026-12-07T10:00:00.000", "imageFileName": null, "readCount": 0 },
                { "id": "c2", "type": "text", "title": "留下的", "summary": "", "source": "", "url": "",
                  "domain": "", "tags": [], "createdAt": "2026-12-08T11:00:00.000", "imageFileName": null, "readCount": 0 }
            ],
            "tags": [{ "name": "GIS", "color": 1, "sort": 0 }], "settings": {}, "images": []
        }))
        .unwrap();
        let (srv, files) = stateful_remote();
        share_remote(&cfg, &srv.base, "clippings/backup.json");

        // 先推一次：远端两天文件 + config.json 都有
        let first = h.push_remote().unwrap();
        assert_eq!(first["created"].as_u64(), Some(2), "{first}");
        assert_eq!(first["config"], "created", "{first}");
        assert_eq!(files.lock().unwrap().len(), 3, "2 个日期文件 + config.json");

        // 删除 c1
        let del = h.clip_delete(&serde_json::json!({ "id": "c1" })).unwrap();
        assert_eq!(del["day"], "2026-12-07");
        let l1 = h.list(&serde_json::json!({})).unwrap();
        assert_eq!(l1["items"].as_array().unwrap().len(), 1);
        assert_eq!(l1["pendingDeletes"].as_i64(), Some(1));

        // 此刻刷新（远端还有 c1）：墓碑过滤 → 不复活
        let rf = h.refresh().unwrap();
        assert_eq!(rf["total"].as_u64(), Some(1), "{rf}");
        let l2 = h.list(&serde_json::json!({})).unwrap();
        assert_eq!(l2["items"].as_array().unwrap().len(), 1);
        assert_eq!(l2["pendingDeletes"].as_i64(), Some(1), "回写前墓碑仍在");

        // 回写：12-07 写入 clips=[]，12-08 内容没变跳过
        let pushed = h.push_remote().unwrap();
        assert_eq!(pushed["deleted"].as_u64(), Some(1), "{pushed}");
        assert_eq!(pushed["updated"].as_u64(), Some(1), "只有 12-07 需要改：{pushed}");
        assert_eq!(pushed["skipped"].as_u64(), Some(1), "{pushed}");
        assert_eq!(pushed["config"], "skipped", "标签没变，config 也不该重写：{pushed}");
        {
            let map = files.lock().unwrap();
            let day7: serde_json::Value =
                serde_json::from_str(map.get("2026-12-07.json").unwrap()).unwrap();
            assert_eq!(day7["clips"].as_array().unwrap().len(), 0, "删空的日期文件应写成空：{day7}");
            assert_eq!(day7["date"], "2026-12-07");
            assert!(day7.get("tags").is_none(), "v1.6.12 起日期文件不带 tags");
        }
        // 墓碑清掉，再刷新依然是 1 条
        let l3 = h.list(&serde_json::json!({})).unwrap();
        assert_eq!(l3["pendingDeletes"].as_i64(), Some(0));
        h.refresh().unwrap();
        assert_eq!(
            h.list(&serde_json::json!({})).unwrap()["items"]
                .as_array()
                .unwrap()
                .len(),
            1
        );

        // 删不存在的要报错
        let err = h.clip_delete(&serde_json::json!({ "id": "nope" })).unwrap_err();
        assert!(err.to_string().contains("没有这条剪藏"), "{err}");
        let _ = db;
        let _ = srv.finish();
        let _ = std::fs::remove_dir_all(&data);
    }

    /// 回写：按日期拆分上传；内容没变的日期跳过（不产生无意义提交）
    #[test]
    fn push_writes_daily_files_and_skips_unchanged() {
        let (db, module, data, cfg) = setup();
        let h = &module.handle;
        // 本地两条：不同日期
        h.apply_payload(&serde_json::json!({
            "app": "clippings", "formatVersion": 1, "exportedAt": "2026-12-08T00:00:00.000Z",
            "clips": [
                { "id": "c1", "type": "link", "title": "一", "summary": "", "source": "", "url": "",
                  "domain": "a", "tags": ["GIS"], "createdAt": "2026-12-07T10:00:00.000", "imageFileName": null, "readCount": 0 },
                { "id": "c2", "type": "text", "title": "二", "summary": "", "source": "", "url": "",
                  "domain": "", "tags": [], "createdAt": "2026-12-08T11:00:00.000", "imageFileName": null, "readCount": 0 }
            ],
            "tags": [{ "name": "GIS", "color": 1, "sort": 0 }], "settings": {}, "images": []
        }))
        .unwrap();

        // 内存里的「远端目录」
        let files: Arc<std::sync::Mutex<BTreeMap<String, String>>> =
            Arc::new(std::sync::Mutex::new(BTreeMap::new()));
        let f2 = files.clone();
        let srv = MockServer::start(move |m, path, body| {
            use base64::Engine as _;
            if path.ends_with("/contents/clippings") && m == "GET" {
                let map = f2.lock().unwrap();
                let arr: Vec<serde_json::Value> = map
                    .iter()
                    .map(|(name, text)| {
                        serde_json::json!({ "name": name, "path": format!("clippings/{name}"),
                            "sha": format!("{:016x}", fnv1a64(text.as_bytes())), "type": "file" })
                    })
                    .collect();
                return (200, serde_json::Value::Array(arr).to_string());
            }
            if let Some(rest) = path.split("/contents/clippings/").nth(1) {
                let name = rest.to_string();
                if m == "GET" {
                    let map = f2.lock().unwrap();
                    return match map.get(&name) {
                        Some(text) => (
                            200,
                            file_json(&name, &format!("clippings/{name}"),
                                &format!("{:016x}", fnv1a64(text.as_bytes())), text),
                        ),
                        // Gitee 对不存在的文件返回 200 + []
                        None => (200, "[]".into()),
                    };
                }
                if m == "PUT" || m == "POST" {
                    let v: serde_json::Value = serde_json::from_str(body).unwrap();
                    let content = v["content"].as_str().unwrap();
                    let text = String::from_utf8(
                        base64::engine::general_purpose::STANDARD.decode(content).unwrap(),
                    )
                    .unwrap();
                    f2.lock().unwrap().insert(name, text);
                    return (200, "{\"content\":{\"sha\":\"ok\"}}".into());
                }
            }
            (404, "{}".into())
        });
        share_remote(&cfg, &srv.base, "clippings");

        let first = h.push_remote().unwrap();
        assert_eq!(first["created"].as_u64(), Some(2), "两天都是新建：{first}");
        assert_eq!(first["updated"].as_u64(), Some(0));
        assert_eq!(first["skipped"].as_u64(), Some(0));
        assert_eq!(first["days"].as_u64(), Some(2));
        assert_eq!(first["config"], "created", "config.json 一并新建：{first}");

        {
            let map = files.lock().unwrap();
            assert_eq!(map.len(), 3, "2 天 + config.json");
            let day1: serde_json::Value = serde_json::from_str(map.get("2026-12-07.json").unwrap()).unwrap();
            assert_eq!(day1["kind"], "day");
            assert_eq!(day1["date"], "2026-12-07");
            assert_eq!(day1["clips"].as_array().unwrap().len(), 1);
            assert!(day1.get("tags").is_none(), "日期文件只放内容，不再带 tags");
            assert!(day1.get("exportedAt").is_none(), "日期文件不该带易变的 exportedAt");
            let cfg: serde_json::Value = serde_json::from_str(map.get("config.json").unwrap()).unwrap();
            assert_eq!(cfg["kind"], "config");
            assert_eq!(cfg["tags"].as_array().unwrap().len(), 1);
            assert_eq!(cfg["tags"][0]["name"], "GIS");
            assert!(cfg["settings"].is_object(), "config 带 settings 对象：{cfg}");
        }

        // 再推一次：语义相同 → 全部跳过（含 config），不再发写请求
        let second = h.push_remote().unwrap();
        assert_eq!(second["skipped"].as_u64(), Some(2), "{second}");
        assert_eq!(second["created"].as_u64(), Some(0));
        assert_eq!(second["updated"].as_u64(), Some(0));
        assert_eq!(second["config"], "skipped", "{second}");

        let seen = srv.finish();
        let writes = seen.iter().filter(|l| l.starts_with("POST") || l.starts_with("PUT")).count();
        assert_eq!(writes, 3, "第一次推送两次日期 + 一次 config：{seen:?}");
        let _ = db;
        let _ = std::fs::remove_dir_all(&data);
    }

    /// 新布局 v1.6.12：标签与设置来自 config.json（日期文件不再带 tags）
    #[test]
    fn refresh_reads_config_tags_and_settings() {
        let (db, module, data, cfg) = setup();
        let h = &module.handle;
        // 日期文件只有 clips，没有 tags
        let day = serde_json::json!({
            "app": "clippings", "formatVersion": 1, "kind": "day", "date": "2026-12-16",
            "clips": [{ "id": "c1", "type": "link", "title": "带配置的", "summary": "", "source": "",
                "url": "", "domain": "a", "tags": ["配置标签"], "createdAt": "2026-12-16T10:00:00.000",
                "imageFileName": null, "readCount": 0 }]
        })
        .to_string();
        let conf = serde_json::json!({
            "app": "clippings", "formatVersion": 1, "kind": "config",
            "tags": [
                { "name": "配置标签", "color": 123, "sort": 5 },
                { "name": "另一标签", "color": 456, "sort": 6 }
            ],
            "settings": {
                "themeMode": "dark", "exportFormat": "txt",
                "exportGroup": false, "exportImages": true, "fetchMetadata": false
            }
        })
        .to_string();
        let (day_c, conf_c) = (day.clone(), conf.clone());
        let srv = MockServer::start(move |_m, path, _b| {
            if path.ends_with("/contents/clippings") {
                return (
                    200,
                    serde_json::json!([
                        { "name": "2026-12-16.json", "path": "clippings/2026-12-16.json", "sha": "d1", "type": "file" },
                        { "name": "config.json", "path": "clippings/config.json", "sha": "cfg1", "type": "file" }
                    ])
                    .to_string(),
                );
            }
            if path.ends_with("/contents/clippings/2026-12-16.json") {
                return (200, file_json("2026-12-16.json", "clippings/2026-12-16.json", "d1", &day_c));
            }
            if path.ends_with("/contents/clippings/config.json") {
                return (200, file_json("config.json", "clippings/config.json", "cfg1", &conf_c));
            }
            (404, "{}".into())
        });
        share_remote(&cfg, &srv.base, "clippings");

        let out = h.refresh().unwrap();
        assert_eq!(out["total"].as_u64(), Some(1), "{out}");
        assert_eq!(out["layout"].as_str(), Some("daily"));
        assert_eq!(out["dayFiles"].as_u64(), Some(1), "config.json 不算日期文件");

        let list = h.list(&serde_json::json!({})).unwrap();
        // 标签字典以 config.json 为准（颜色/排序来自 config）
        let tags = list["tags"].as_array().unwrap();
        assert_eq!(tags.len(), 2, "{tags:?}");
        let t0 = tags.iter().find(|t| t["name"] == "配置标签").unwrap();
        assert_eq!(t0["color"].as_i64(), Some(123));
        assert_eq!(t0["sort"].as_i64(), Some(5));
        // 配置信息落库并返回界面
        let rc = &list["remoteConfig"];
        assert_eq!(rc["hasConfig"], true, "{rc}");
        assert_eq!(rc["settings"]["themeMode"], "dark");
        assert_eq!(rc["settings"]["exportFormat"], "txt");
        assert_eq!(rc["settings"]["exportGroup"], false);
        assert_eq!(rc["settings"]["fetchMetadata"], false);
        assert!(rc["updatedAt"].as_i64().unwrap_or(0) > 0);
        // 条目的标签照常落库
        assert_eq!(list["items"][0]["tags"][0], "配置标签");

        // 版本指纹覆盖 config.json：只改 config 的 sha → remoteChanged=true
        let d = h.diff_remote().unwrap();
        assert_eq!(d["remoteChanged"], false, "{d}");
        let _ = db;
        let _ = srv.finish();
        let _ = std::fs::remove_dir_all(&data);
    }

    /// 回写 config.json：标签变化时更新它，但保留上次读到的远端设置
    #[test]
    fn push_preserves_remote_settings_and_updates_config() {
        let (db, module, data, cfg) = setup();
        let h = &module.handle;
        h.apply_payload(&serde_json::json!({
            "app": "clippings", "formatVersion": 1, "exportedAt": "2026-12-16T00:00:00.000Z",
            "_config": true,
            "clips": [{ "id": "c1", "type": "link", "title": "一", "summary": "", "source": "", "url": "",
                "domain": "a", "tags": ["GIS"], "createdAt": "2026-12-16T10:00:00.000",
                "imageFileName": null, "readCount": 0 }],
            "tags": [{ "name": "GIS", "color": 1, "sort": 0 }],
            "settings": { "themeMode": "dark", "exportFormat": "txt", "exportGroup": false },
            "images": []
        }))
        .unwrap();
        let (srv, files) = stateful_remote();
        share_remote(&cfg, &srv.base, "clippings");

        let first = h.push_remote().unwrap();
        assert_eq!(first["config"], "created", "{first}");
        {
            let cfg_text = files.lock().unwrap().get("config.json").cloned().unwrap();
            let cfg_v: serde_json::Value = serde_json::from_str(&cfg_text).unwrap();
            assert_eq!(cfg_v["settings"]["themeMode"], "dark", "首次回写就应保留读到的设置：{cfg_v}");
            assert_eq!(cfg_v["settings"]["exportFormat"], "txt");
            assert_eq!(cfg_v["tags"].as_array().unwrap().len(), 1);
        }

        // 改标签 → 日期文件与 config.json 都要更新（已有 config 走 PUT，mock 对 POST 已存在会 400）
        h.tag_set(&serde_json::json!({ "id": "c1", "tags": ["GIS", "新标签"] }))
            .unwrap();
        let second = h.push_remote().unwrap();
        assert_eq!(second["config"], "updated", "{second}");
        assert_eq!(second["updated"].as_u64(), Some(1), "当天文件也变了：{second}");
        {
            let cfg_text = files.lock().unwrap().get("config.json").cloned().unwrap();
            let cfg_v: serde_json::Value = serde_json::from_str(&cfg_text).unwrap();
            let names: Vec<&str> = cfg_v["tags"]
                .as_array()
                .unwrap()
                .iter()
                .filter_map(|t| t["name"].as_str())
                .collect();
            assert!(names.contains(&"GIS") && names.contains(&"新标签"), "{names:?}");
            assert_eq!(cfg_v["settings"]["themeMode"], "dark", "更新标签不能冲掉设置：{cfg_v}");
            assert_eq!(cfg_v["settings"]["exportGroup"], false);
        }
        let _ = db;
        let _ = srv.finish();
        let _ = std::fs::remove_dir_all(&data);
    }

    /// 纯函数：目录换算 / 日期文件名 / 按天分组

    #[test]
    fn daily_layout_helpers() {
        assert_eq!(sync_dir_of("clippings/backup.json"), "clippings");
        assert_eq!(sync_dir_of("clippings"), "clippings");
        assert_eq!(sync_dir_of("/a/b/"), "a/b");
        assert_eq!(sync_dir_of(""), "clippings");
        assert!(is_day_file("2026-12-16.json"));
        assert!(!is_day_file("backup.json"));
        assert!(!is_day_file("2026-1-1.json"));
        assert!(!is_day_file("2026-12-16.json.bak"));

        let clips = vec![
            serde_json::json!({ "id": "a", "createdAt": "2026-12-07T10:00:00.000" }),
            serde_json::json!({ "id": "b", "createdAt": "2026-12-07T23:59:59.000" }),
            serde_json::json!({ "id": "c", "createdAt": "2026-12-08T00:00:01.000" }),
            serde_json::json!({ "id": "d", "createdAt": "" }),
        ];
        let days = ClippingsHandle::build_daily_payloads(&clips);
        assert_eq!(days.len(), 3);
        assert_eq!(days["2026-12-07.json"]["clips"].as_array().unwrap().len(), 2);
        assert_eq!(days["2026-12-08.json"]["clips"].as_array().unwrap().len(), 1);
        assert_eq!(days["1970-01-01.json"]["clips"].as_array().unwrap().len(), 1);
        for (name, p) in &days {
            assert_eq!(p["kind"], "day");
            assert!(p.get("tags").is_none(), "日期文件不再带 tags：{name}");
            assert!(p.get("exportedAt").is_none());
        }
        // 文件名识别
        assert!(is_config_file("config.json"));
        assert!(!is_config_file("backup.json"));
        assert!(!is_day_file("config.json"));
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
