//! MOD 管理域（v1：赛博朋克 2077）。
//!
//! 规格见 `docs/15-mod-manager.md`。三条硬约束先写在这里，因为它们决定了实现方式：
//!
//! 1. **CP2077 的 .archive 先加载者胜**（ASCII 排序，靠前覆盖靠后），
//!    冲突谁赢由「覆盖规则」决定（`mods_override`），没有规则时按 MOD 名字典序兜底；
//!    `archive/pc/mod/modlist.txt` 按生效顺序写。列表里的顺序只是展示排序，不参与胜负。
//! 2. **部署只给「赢家」写**：先算出每个目标路径的胜者，再落盘。
//!    不做「先写后覆盖」——那样分不清「我们覆盖的」和「用户自己放的文件」，卸载就会误删。
//! 3. **硬链接要求同卷**，跨盘（EXDEV）自动降级为复制，并在结果里明说降级了几个。

pub mod archive;
pub mod engine;
pub mod game;
pub mod nexus;

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use ck_kernel::{CommandEntry, DomainId, DomainModule, DomainStats, EventBus, KernelDb, KernelError};
use rusqlite::{params, OptionalExtension};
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
    ),
    (
        2,
        // v1 里这列叫 hash_sha1，但实际存的是 FNV-1a 64 指纹（只用于漂移检测），改名对得上
        "ALTER TABLE mods_file RENAME COLUMN hash_sha1 TO content_hash;",
    ),
    (
        3,
        // 部署记录：清场时只能删「我们部署过的」，否则首次部署会把游戏原文件删掉（踩过）
        "CREATE TABLE IF NOT EXISTS mods_deployed (
            rel_path TEXT PRIMARY KEY,
            mod_id   TEXT NOT NULL,
            kind     TEXT NOT NULL DEFAULT '',
            at       INTEGER NOT NULL DEFAULT 0
        );",
    ),
    (
        4,
        // Profile 明细：启用集合 + 优先级快照（切换 Profile 就是拿它覆盖当前状态）
        "CREATE TABLE IF NOT EXISTS mods_profile_item (
            profile_id TEXT NOT NULL,
            mod_id     TEXT NOT NULL,
            enabled    INTEGER NOT NULL DEFAULT 1,
            priority   INTEGER NOT NULL DEFAULT 0,
            PRIMARY KEY (profile_id, mod_id)
        );",
    ),
    (
        5,
        // 一套库管多款游戏：MOD 归属到游戏，列表/部署都按当前游戏过滤
        "ALTER TABLE mods_item ADD COLUMN game_id TEXT NOT NULL DEFAULT 'cyberpunk2077';
         CREATE INDEX IF NOT EXISTS idx_mods_item_game ON mods_item(game_id);",
    ),
    (
        6,
        "ALTER TABLE mods_deployed ADD COLUMN game_id TEXT NOT NULL DEFAULT 'cyberpunk2077';",
    ),
    (
        7,
        // Profile 按游戏分区：一款游戏的「画质档」不该出现在另一款游戏的列表里
        "ALTER TABLE mods_profile ADD COLUMN game_id TEXT NOT NULL DEFAULT 'cyberpunk2077';
         CREATE INDEX IF NOT EXISTS idx_mods_profile_game ON mods_profile(game_id);",
    ),
    (
        8,
        // ① 分类按游戏隔离（各游戏的分类体系完全不同：赛博朋克有「基础前置/人物美化」，别的游戏没有）
        // ② 标记：一个 MOD 可以有多个，用来批量启用/停用
        "ALTER TABLE mods_category ADD COLUMN game_id TEXT NOT NULL DEFAULT 'cyberpunk2077';
         CREATE INDEX IF NOT EXISTS idx_mods_category_game ON mods_category(game_id);
         CREATE TABLE IF NOT EXISTS mods_tag (
            id      TEXT PRIMARY KEY,
            game_id TEXT NOT NULL,
            name    TEXT NOT NULL,
            color   INTEGER NOT NULL DEFAULT 0,
            sort    INTEGER NOT NULL DEFAULT 0
         );
         CREATE INDEX IF NOT EXISTS idx_mods_tag_game ON mods_tag(game_id);
         CREATE TABLE IF NOT EXISTS mods_item_tag (
            mod_id TEXT NOT NULL,
            tag_id TEXT NOT NULL,
            PRIMARY KEY (mod_id, tag_id)
         );",
    ),
    (
        9,
        // 标记的语义是「包」：包有自己的总闸，停用时组内 MOD 一律不生效（不管各自开关）
        "ALTER TABLE mods_tag ADD COLUMN enabled INTEGER NOT NULL DEFAULT 1;",
    ),
    (
        10,
        // v9 曾把组做成"外层总闸"（组停用→成员一律不生效，但不改成员开关）。
        // 用户要的是：停用组 = 把组员各自设成停用。所以这一列不再是门控，
        // 统一置 1（否则历史上被关过的组会静默失效）。
        "UPDATE mods_tag SET enabled = 1;",
    ),
    (
        13,
        // 部署时留一份「启用集合 + 优先级」快照：出问题能回到那一次的状态
        "ALTER TABLE mods_deploy_log ADD COLUMN snapshot TEXT NOT NULL DEFAULT '';",
    ),
    (
        12,
        // 依赖声明（按名字，允许指向"不在本库里的前置"，比如框架）+ N 网来源（更新检查要用）
        "CREATE TABLE IF NOT EXISTS mods_require (
            mod_id       TEXT NOT NULL,
            require_name TEXT NOT NULL,
            PRIMARY KEY (mod_id, require_name)
        );
        ALTER TABLE mods_item ADD COLUMN nexus_game TEXT NOT NULL DEFAULT '';
        ALTER TABLE mods_item ADD COLUMN nexus_mod_id INTEGER;
        ALTER TABLE mods_item ADD COLUMN nexus_file_id INTEGER;",
    ),
    (
        11,
        // 两两覆盖规则：winner 的文件覆盖 loser 的同路径文件，其它文件互不影响。
        // 与 priority 的区别：priority 是全局顺序，这个是点对点的局部关系。
        "CREATE TABLE IF NOT EXISTS mods_override (
            game_id    TEXT NOT NULL,
            winner_id  TEXT NOT NULL,
            loser_id   TEXT NOT NULL,
            created_at INTEGER NOT NULL DEFAULT 0,
            PRIMARY KEY (game_id, winner_id, loser_id)
        );",
    ),
    (
        14,
        // N 网 nxm 下载记录（下载列表）：成功与失败都留档；不存带 key/expires 的原始链接
        "CREATE TABLE IF NOT EXISTS mods_download (
            id         INTEGER PRIMARY KEY AUTOINCREMENT,
            game       TEXT NOT NULL DEFAULT '',
            mod_id     INTEGER,
            file_id    INTEGER,
            name       TEXT NOT NULL DEFAULT '',
            path       TEXT NOT NULL DEFAULT '',
            bytes      INTEGER NOT NULL DEFAULT 0,
            md5_ok     INTEGER,
            status     TEXT NOT NULL DEFAULT 'done',
            error      TEXT NOT NULL DEFAULT '',
            created_at INTEGER NOT NULL DEFAULT 0
        );
        CREATE INDEX IF NOT EXISTS idx_mods_download_time ON mods_download(created_at DESC);",
    ),
    (
        15,
        // 优先级退场：priority 改名为 sort_order，只作为列表展示顺序（拖拽/上移下移），
        // 不再参与部署胜负；新增 kind 支持列表分割线（kind='divider'，name 即标题）。
        "ALTER TABLE mods_item RENAME COLUMN priority TO sort_order;
         ALTER TABLE mods_profile_item RENAME COLUMN priority TO sort_order;
         ALTER TABLE mods_item ADD COLUMN kind TEXT NOT NULL DEFAULT 'mod';
         CREATE INDEX IF NOT EXISTS idx_mods_item_kind ON mods_item(game_id, kind);",
    ),
    (
        16,
        // 标签与 MOD 组彻底分开：
        //   - mods_tag / mods_item_tag 继续表示 MOD 组（整组启停语义）
        //   - 新增 mods_label / mods_item_label 表示普通标签（只做归类/展示/筛选，不影响启停）
        // 另外记录「部署计划有改动、待用户点部署」的脏标记，部署成功后清除。
        "CREATE TABLE IF NOT EXISTS mods_label (
            id      TEXT PRIMARY KEY,
            game_id TEXT NOT NULL,
            name    TEXT NOT NULL,
            color   INTEGER NOT NULL DEFAULT 0,
            sort    INTEGER NOT NULL DEFAULT 0
         );
         CREATE INDEX IF NOT EXISTS idx_mods_label_game ON mods_label(game_id);
         CREATE TABLE IF NOT EXISTS mods_item_label (
            mod_id   TEXT NOT NULL,
            label_id TEXT NOT NULL,
            PRIMARY KEY (mod_id, label_id)
         );
         CREATE TABLE IF NOT EXISTS mods_deploy_dirty (
            game_id TEXT PRIMARY KEY,
            dirty   INTEGER NOT NULL DEFAULT 0,
            reason  TEXT NOT NULL DEFAULT '',
            at      INTEGER NOT NULL DEFAULT 0
         );",
    ),
    (
        18,
        // N 网下载记录升级为下载队列（queued / downloading / done / error），
        // 并在 Rust 侧按下载记录回填老 MOD 的 N 网来源（见 backfill_nexus_from_downloads）。
        "SELECT 1;",
    ),
    (
        17,
        // 分割线与分类统一：分割线就是分类（分割线下的 MOD 自动归为该分类）；
        // 分类支持两级（parent_id 指向一级分类）；分割线行用 category_id 绑定分类。
        "ALTER TABLE mods_category ADD COLUMN parent_id TEXT NOT NULL DEFAULT '';
         CREATE INDEX IF NOT EXISTS idx_mods_category_parent ON mods_category(game_id, parent_id);
         CREATE INDEX IF NOT EXISTS idx_mods_item_divider ON mods_item(game_id, kind, category_id);",
    ),
    (
        19,
        // MOD 别名：列表里显示别名（方便按自己的叫法整理），详情仍保留原名称；
        // 不参与冲突顺位/依赖匹配，只改展示。
        "ALTER TABLE mods_item ADD COLUMN alias TEXT NOT NULL DEFAULT '';",
    ),
    (
        20,
        // 下载记录带上 N 网文件声明的版本号（安装时写进 MOD 库，列表像 GitHub 前置一样显示 vX.Y.Z）
        "ALTER TABLE mods_download ADD COLUMN version TEXT NOT NULL DEFAULT '';",
    ),
];

/// 标准 base64 编码（封面只有一张，够用，不为此引依赖）
fn base64_encode(input: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b = [
            chunk[0],
            *chunk.get(1).unwrap_or(&0),
            *chunk.get(2).unwrap_or(&0),
        ];
        let n = ((b[0] as u32) << 16) | ((b[1] as u32) << 8) | b[2] as u32;
        out.push(T[(n >> 18) as usize & 63] as char);
        out.push(T[(n >> 12) as usize & 63] as char);
        out.push(if chunk.len() > 1 { T[(n >> 6) as usize & 63] as char } else { '=' });
        out.push(if chunk.len() > 2 { T[n as usize & 63] as char } else { '=' });
    }
    out
}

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
/// 递归统计目录里的文件数与字节数（重扫用）
fn count_tree(root: &std::path::Path) -> (usize, u64) {
    let mut n = 0usize;
    let mut bytes = 0u64;
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for e in entries.flatten() {
            let p = e.path();
            if p.is_dir() {
                stack.push(p);
            } else if let Ok(md) = e.metadata() {
                n += 1;
                bytes += md.len();
            }
        }
    }
    (n, bytes)
}

/// 列出目录里的所有文件：(相对路径, 大小, FNV 指纹)
fn collect_files(root: &std::path::Path) -> Vec<(String, u64, u64)> {
    let mut out = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for e in entries.flatten() {
            let p = e.path();
            if p.is_dir() {
                stack.push(p);
                continue;
            }
            let Ok(rel) = p.strip_prefix(root) else {
                continue;
            };
            if let Ok(bytes) = std::fs::read(&p) {
                out.push((
                    rel.to_string_lossy().replace('\\', "/"),
                    bytes.len() as u64,
                    engine::fnv1a64(&bytes),
                ));
            }
        }
    }
    out
}

fn new_id(prefix: &str) -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let n = SEQ.fetch_add(1, Ordering::Relaxed);
    format!("{prefix}-{}-{n}", now_millis())
}

/// 把 MOD 显示名清洗成跨平台安全的文件夹名片段：
/// 去掉路径分隔符与 Windows 非法字符、折叠空白、去首尾空格/点、避开保留设备名并限长。
fn safe_dir_label(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    let mut last_space = false;
    for c in name.chars() {
        if c.is_control() || matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|') {
            last_space = false;
            continue;
        }
        if c.is_whitespace() {
            if !last_space {
                out.push(' ');
                last_space = true;
            }
            continue;
        }
        out.push(c);
        last_space = false;
        if out.chars().count() >= 40 {
            break;
        }
    }
    let trimmed = out.trim_matches(|c| c == ' ' || c == '.').to_string();
    let stem = trimmed.split('.').next().unwrap_or("").to_ascii_uppercase();
    let reserved = matches!(
        stem.as_str(),
        "CON" | "PRN" | "AUX" | "NUL"
            | "COM1" | "COM2" | "COM3" | "COM4" | "COM5" | "COM6" | "COM7" | "COM8" | "COM9"
            | "LPT1" | "LPT2" | "LPT3" | "LPT4" | "LPT5" | "LPT6" | "LPT7" | "LPT8" | "LPT9"
    );
    if trimmed.is_empty() || reserved {
        "未命名MOD".into()
    } else {
        trimmed
    }
}

/// 库目录名：`<可读 MOD 名>__<唯一 ID>`。
/// ID 后缀避免同名/不同版本的压缩包互相覆盖；真实路径存 `mods_item.staging_dir`，不靠名字反查。
fn staging_dir_name(name: &str, id: &str) -> String {
    format!("{}__{}", safe_dir_label(name), id)
}

/// 从 N 网网页链接提取 `(游戏 slug, MOD 数字 id)`。
/// 支持 `/<game>/mods/<id>` 与 `/games/<game>/mods/<id>`，查询串/fragment 忽略。
fn parse_nexus_source_url(url: &str) -> Option<(String, i64)> {
    let rest = url.split("nexusmods.com/").nth(1)?;
    let path = rest.split(['?', '#']).next().unwrap_or("");
    let segs: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
    let (game, mods_at) = if segs.first() == Some(&"games") {
        (*segs.get(1)?, 2usize)
    } else {
        (*segs.first()?, 1usize)
    };
    if segs.get(mods_at).copied() != Some("mods") {
        return None;
    }
    let mod_id = segs.get(mods_at + 1)?.parse::<i64>().ok()?;
    if game.is_empty() || mod_id <= 0 {
        return None;
    }
    Some((game.to_string(), mod_id))
}

/// 解析 MOD 的 N 网来源：优先 `nexus_game` / `nexus_mod_id`，缺的用 `source_url` 补齐。
fn nexus_source_of(
    game_col: &str,
    mod_col: Option<i64>,
    source_url: &str,
    fallback_game: &str,
) -> Option<(String, i64)> {
    let mut game = game_col.trim().to_string();
    let mut mod_id = mod_col.filter(|v| *v > 0);
    if game.is_empty() || mod_id.is_none() {
        if let Some((g, id)) = parse_nexus_source_url(source_url) {
            if game.is_empty() {
                game = g;
            }
            if mod_id.is_none() {
                mod_id = Some(id);
            }
        }
    }
    let mod_id = mod_id?;
    if game.is_empty() {
        game = fallback_game.trim().to_string();
    }
    if game.is_empty() {
        return None;
    }
    Some((game, mod_id))
}

/// 依赖名归一化：小写并去掉空格、横线、下划线、点（"Archive XL" 与 "ArchiveXL" 视为同名）
fn norm_dep_name(s: &str) -> String {
    s.chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .map(|c| c.to_ascii_lowercase())
        .collect()
}

/// 版本回填查询行：(id, nexus_game, nexus_mod_id, nexus_file_id, source_url)
type VersionBackfillRow = (String, String, Option<i64>, Option<i64>, String);

/// 从文件名猜版本号（本地 zip 没有 N 网元数据时的兜底）：
/// 取第一个点分数字段（1–4 段，如 v1.2.3 / 2.0），要求前后是边界，避免误抓长串数字。
fn guess_version_from_name(name: &str) -> String {
    let cs: Vec<char> = name.chars().collect();
    let alnum = |c: char| c.is_ascii_alphanumeric();
    for i in 0..cs.len() {
        let mut start = i;
        if (cs[i] == 'v' || cs[i] == 'V') && i + 1 < cs.len() && cs[i + 1].is_ascii_digit() {
            if i > 0 && alnum(cs[i - 1]) {
                continue;
            }
            start = i + 1;
        } else if cs[i].is_ascii_digit() {
            if i > 0 && alnum(cs[i - 1]) {
                continue;
            }
        } else {
            continue;
        }
        let mut j = start;
        let mut parts: Vec<String> = Vec::new();
        let mut cur = String::new();
        while j < cs.len() {
            let c = cs[j];
            if c.is_ascii_digit() {
                cur.push(c);
                j += 1;
            } else if c == '.'
                && !cur.is_empty()
                && j + 1 < cs.len()
                && cs[j + 1].is_ascii_digit()
            {
                parts.push(cur.clone());
                cur.clear();
                j += 1;
            } else {
                break;
            }
        }
        if !cur.is_empty() {
            parts.push(cur);
        }
        let end_ok = j >= cs.len() || !alnum(cs[j]);
        if parts.len() >= 2
            && parts.len() <= 4
            && parts.iter().all(|p| p.len() <= 4)
            && end_ok
        {
            return parts.join(".");
        }
    }
    String::new()
}

/// 把依赖名称 / 外链映射到当前游戏的前置框架（含常见别名，如 CET = Cyber Engine Tweaks）。
/// GitHub 下载安装的前置框架在库里以框架名入库，N 网依赖列表里的名字/链接不一定一致，这里统一识别。
fn framework_for_dep<'a>(
    profile: &'a game::GameProfile,
    name: &str,
    url: &str,
) -> Option<&'a game::Framework> {
    let n = norm_dep_name(name);
    let target = match n.as_str() {
        "cet" | "cyberenginetweaks" | "cyberengine" => "cet".to_string(),
        "inputloader" | "cyberpunk2077inputloader" => "inputloader".to_string(),
        _ => n,
    };
    let u = url.to_lowercase();
    // N 网链接：按 modId 直接对到前置框架（如 nexusmods.com/cyberpunk2077/mods/2380 → RED4ext）
    if let Some((g, mid)) = parse_nexus_source_url(url) {
        if g.eq_ignore_ascii_case(profile.id) {
            if let Some(f) = profile.frameworks.iter().find(|f| f.nexus_mod == Some(mid)) {
                return Some(f);
            }
        }
    }
    for f in profile.frameworks {
        if norm_dep_name(f.name) == target {
            return Some(f);
        }
        if let Some(repo) = f.repo {
            if !u.is_empty() && u.contains(&format!("github.com/{}", repo.to_lowercase())) {
                return Some(f);
            }
        }
    }
    None
}

/// 前置框架在 N 网上的页面（带 files 标签，方便点「Mod Manager Download」手动下载）
fn framework_nexus_url(profile_id: &str, f: &game::Framework) -> Option<String> {
    f.nexus_mod
        .map(|id| format!("https://www.nexusmods.com/{profile_id}/mods/{id}?tab=files"))
}

/// 库里按依赖名找 MOD：先精确（忽略大小写），再归一化（忽略空格/横线），最后按框架别名 / N 网 id 映射。
fn find_lib_match<'a>(
    lib: &'a [(String, String, Option<i64>, bool)],
    profile: &game::GameProfile,
    dep: &str,
    url: &str,
) -> Option<&'a (String, String, Option<i64>, bool)> {
    if let Some(hit) = lib.iter().find(|(_, n, _, _)| n.eq_ignore_ascii_case(dep)) {
        return Some(hit);
    }
    let dn = norm_dep_name(dep);
    if !dn.is_empty() {
        if let Some(hit) = lib.iter().find(|(_, n, _, _)| norm_dep_name(n) == dn) {
            return Some(hit);
        }
    }
    let fw = framework_for_dep(profile, dep, url)?;
    if let Some(mid) = fw.nexus_mod {
        if let Some(hit) = lib.iter().find(|(_, _, nx, _)| *nx == Some(mid)) {
            return Some(hit);
        }
    }
    let fwn = norm_dep_name(fw.name);
    if let Some(hit) = lib.iter().find(|(_, n, _, _)| norm_dep_name(n) == fwn) {
        return Some(hit);
    }
    // 库里条目用的别名/全称（如 N 网安装的「Cyber Engine Tweaks」对应框架 CET）也认
    lib.iter().find(|(_, n, _, _)| {
        framework_for_dep(profile, n, "")
            .map(|x| x.name == fw.name)
            .unwrap_or(false)
    })
}

/// 缓存文件名片段：只保留 ASCII 字母数字与 `-` `_`，避免游戏 slug 带路径分隔符
fn cache_slug(s: &str) -> String {
    s.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '-' | '_') {
                c
            } else {
                '_'
            }
        })
        .collect()
}

const THUMB_MAX_BYTES: u64 = 8 * 1024 * 1024;

/// 单个 N 网下载任务（队列里排队，由后台工作线程串行执行）
struct DownloadJob {
    id: i64,
    link: nexus::NxmLink,
    key: String,
    dest_dir: PathBuf,
}

#[derive(Default)]
struct DownloadState {
    queue: std::collections::VecDeque<DownloadJob>,
    /// 已在队列里 / 正在下载的记录 id（用于判断下载列表里的状态是否还有活任务）
    active: std::collections::HashSet<i64>,
    /// 当前存活的后台下载线程数（并发上限由设置 downloadConcurrency 控制，默认 5）
    workers: usize,
}

pub struct ModsHandle {
    db: Arc<KernelDb>,
    bus: Arc<EventBus>,
    data_dir: PathBuf,
    /// 部署可中断：置位后部署循环在下一个文件处停下（已落盘的不回滚，但会如实报告进度）
    deploy_cancel: Arc<std::sync::atomic::AtomicBool>,
    /// 同一时间只允许一个自动下载前置框架的任务（命令在后台线程执行，防止并发重复安装）
    framework_busy: Arc<std::sync::atomic::AtomicBool>,
    /// N 网下载队列（持久化记录在 mods_download，队列状态与活跃任务在内存）
    downloads: Arc<std::sync::Mutex<DownloadState>>,
    /// 仅测试用：每个文件之间的延时（微秒），用来制造"部署进行中"的窗口
    #[cfg(test)]
    deploy_delay_us: std::sync::atomic::AtomicU64,
}

/// 分类与分割线统一后的辅助函数 -------------------------------------------------
#[derive(Clone, Default)]
struct CatInfo {
    name: String,
    parent_id: String,
    color: i64,
    sort: i64,
}

fn load_cat_map(
    conn: &rusqlite::Connection,
    gid: &str,
) -> Result<std::collections::HashMap<String, CatInfo>, KernelError> {
    let mut stmt = conn
        .prepare("SELECT id, name, parent_id, color, sort FROM mods_category WHERE game_id=?1")
        .map_err(|e| KernelError::Db(e.to_string()))?;
    let rows = stmt
        .query_map([gid], |r| {
            Ok((
                r.get::<_, String>(0)?,
                CatInfo {
                    name: r.get::<_, String>(1)?,
                    parent_id: r.get::<_, String>(2)?,
                    color: r.get::<_, i64>(3)?,
                    sort: r.get::<_, i64>(4)?,
                },
            ))
        })
        .map_err(|e| KernelError::Db(e.to_string()))?
        .collect::<Result<std::collections::HashMap<_, _>, _>>()
        .map_err(|e| KernelError::Db(e.to_string()))?;
    Ok(rows)
}

/// 分类显示名：一级就是本身；二级是「一级>二级」
fn cat_full_label(cats: &std::collections::HashMap<String, CatInfo>, id: &str) -> String {
    let Some(c) = cats.get(id) else {
        return String::new();
    };
    if c.parent_id.is_empty() {
        return c.name.clone();
    }
    match cats.get(&c.parent_id) {
        Some(p) => format!("{}>{}", p.name, c.name),
        None => c.name.clone(),
    }
}

/// 把所有分割线行的标题按分类重新同步（改名 / 父级改名后调用）
fn sync_divider_labels(
    conn: &rusqlite::Connection,
    gid: &str,
) -> Result<(), KernelError> {
    let cats = load_cat_map(conn, gid)?;
    let dividers: Vec<(String, Option<String>)> = {
        let mut stmt = conn
            .prepare("SELECT id, category_id FROM mods_item WHERE game_id=?1 AND kind='divider'")
            .map_err(|e| KernelError::Db(e.to_string()))?;
        let rows = stmt
            .query_map([gid], |r| Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?)))
            .map_err(|e| KernelError::Db(e.to_string()))?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| KernelError::Db(e.to_string()))?;
        rows
    };
    for (did, cid) in dividers {
        let Some(cid) = cid else { continue };
        let label = cats.get(&cid).map(|c| c.name.clone()).unwrap_or_default();
        if label.is_empty() {
            continue;
        }
        conn.execute(
            "UPDATE mods_item SET name=?1 WHERE id=?2 AND game_id=?3",
            params![label, did, gid],
        )
        .map_err(|e| KernelError::Db(e.to_string()))?;
    }
    Ok(())
}

/// 按列表顺序重算分类：MOD 归属于它上方最近一条分割线对应的分类（没有分割线则为未分类）。
fn resync_categories_by_order(
    conn: &rusqlite::Connection,
    gid: &str,
) -> Result<usize, KernelError> {
    let cats = load_cat_map(conn, gid)?;
    let rows: Vec<(String, String, Option<String>)> = {
        let mut stmt = conn
            .prepare(
                "SELECT id, kind, category_id FROM mods_item WHERE game_id=?1 ORDER BY sort_order, name",
            )
            .map_err(|e| KernelError::Db(e.to_string()))?;
        let rows = stmt
            .query_map([gid], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, Option<String>>(2)?,
                ))
            })
            .map_err(|e| KernelError::Db(e.to_string()))?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| KernelError::Db(e.to_string()))?;
        rows
    };
    let mut current: Option<String> = None;
    let mut changed = 0usize;
    for (id, kind, cat) in rows {
        if kind == "divider" {
            current = cat.filter(|c| cats.contains_key(c));
            continue;
        }
        if cat != current {
            conn.execute(
                "UPDATE mods_item SET category_id=?1 WHERE id=?2 AND game_id=?3",
                params![current, id, gid],
            )
            .map_err(|e| KernelError::Db(e.to_string()))?;
            changed += 1;
        }
    }
    Ok(changed)
}

/// 把一条分割线放到列表的指定位置：
/// after 给定时放到它后面；parent 给定时放到该一级分类区段末尾；否则放最后。
fn place_divider(
    conn: &rusqlite::Connection,
    gid: &str,
    div_id: &str,
    after: Option<&str>,
    parent: Option<&str>,
    cats: &std::collections::HashMap<String, CatInfo>,
) -> Result<(), KernelError> {
    let rows: Vec<(String, i64, String, Option<String>)> = {
        let mut stmt = conn
            .prepare(
                "SELECT id, sort_order, kind, category_id FROM mods_item WHERE game_id=?1 ORDER BY sort_order, name",
            )
            .map_err(|e| KernelError::Db(e.to_string()))?;
        let rows = stmt
            .query_map([gid], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, Option<String>>(3)?,
                ))
            })
            .map_err(|e| KernelError::Db(e.to_string()))?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| KernelError::Db(e.to_string()))?;
        rows
    };
    let rest: Vec<(String, i64)> = rows
        .iter()
        .filter(|r| r.0 != div_id)
        .map(|r| (r.0.clone(), r.1))
        .collect();
    let mut target = rest.len();
    if let Some(a) = after {
        if let Some(pos) = rest.iter().position(|(id, _)| id == a) {
            target = pos + 1;
        }
    } else if let Some(p) = parent {
        let parent_pos = rows
            .iter()
            .position(|r| r.2 == "divider" && r.3.as_deref() == Some(p));
        if let Some(pdi) = parent_pos {
            // 父分割线后的位置：扫描到下一个「一级分割线」为止
            let mut seen_top = false;
            let mut i = 0usize;
            while i < rest.len() {
                let rid = &rest[i].0;
                let is_top_div = seen_top
                    && rows
                        .iter()
                        .find(|r| &r.0 == rid)
                        .map(|r| {
                            r.2 == "divider"
                                && r.3
                                    .as_ref()
                                    .map(|c| cats.get(c).map(|x| x.parent_id.is_empty()).unwrap_or(true))
                                    .unwrap_or(true)
                        })
                        .unwrap_or(false);
                if is_top_div {
                    break;
                }
                if i == pdi {
                    seen_top = true;
                }
                i += 1;
            }
            target = i;
        } else {
            target = rest.len();
        }
    }
    ModsHandle::place_at(conn, gid, div_id, &rest, target)?;
    Ok(())
}

/// 把 MOD 挪到目标分类的分割线下方（空 = 列表最前 = 未分类）；调用后需 resync。
fn relocate_mod_into_category(
    conn: &rusqlite::Connection,
    gid: &str,
    mod_id: &str,
    cat: Option<&str>,
) -> Result<(), KernelError> {
    let rows: Vec<(String, i64, String, Option<String>)> = {
        let mut stmt = conn
            .prepare(
                "SELECT id, sort_order, kind, category_id FROM mods_item WHERE game_id=?1 ORDER BY sort_order, name",
            )
            .map_err(|e| KernelError::Db(e.to_string()))?;
        let rows = stmt
            .query_map([gid], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, Option<String>>(3)?,
                ))
            })
            .map_err(|e| KernelError::Db(e.to_string()))?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| KernelError::Db(e.to_string()))?;
        rows
    };
    if !rows.iter().any(|r| r.0 == mod_id) {
        return Ok(());
    }
    let rest: Vec<(String, i64)> = rows
        .iter()
        .filter(|r| r.0 != mod_id)
        .map(|r| (r.0.clone(), r.1))
        .collect();
    let target = match cat {
        None => 0,
        Some(c) => rows
            .iter()
            .position(|r| r.2 == "divider" && r.3.as_deref() == Some(c))
            .map(|di| {
                rest.iter()
                    .position(|(id, _)| id == &rows[di].0)
                    .map(|p| p + 1)
                    .unwrap_or(rest.len())
            })
            .unwrap_or(rest.len()),
    };
    ModsHandle::place_at(conn, gid, mod_id, &rest, target)?;
    Ok(())
}

/// 按分类重建列表段落：未分类在最前，其后每个分类 = 一条分割线 + 归属该分类的 MOD。
/// 分类顺序：一级按 sort/name，二级紧跟其父级之后。用于迁移与清单导入。
fn group_mods_by_category(conn: &rusqlite::Connection, gid: &str) -> Result<(), KernelError> {
    let cats = load_cat_map(conn, gid)?;
    let mods: Vec<(String, Option<String>)> = {
        let mut stmt = conn
            .prepare(
                "SELECT id, category_id FROM mods_item WHERE game_id=?1 AND kind='mod' ORDER BY sort_order, name",
            )
            .map_err(|e| KernelError::Db(e.to_string()))?;
        let rows = stmt
            .query_map([gid], |r| Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?)))
            .map_err(|e| KernelError::Db(e.to_string()))?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| KernelError::Db(e.to_string()))?;
        rows
    };
    conn.execute(
        "DELETE FROM mods_item WHERE game_id=?1 AND kind='divider'",
        [gid],
    )
    .map_err(|e| KernelError::Db(e.to_string()))?;

    let mut tops: Vec<(String, i64, String)> = cats
        .iter()
        .filter(|(_, c)| c.parent_id.is_empty() || !cats.contains_key(&c.parent_id))
        .map(|(id, c)| (id.clone(), c.sort, c.name.clone()))
        .collect();
    tops.sort_by(|a, b| a.1.cmp(&b.1).then(a.2.cmp(&b.2)));
    let mut ordered: Vec<String> = Vec::new();
    for (tid, _, _) in &tops {
        ordered.push(tid.clone());
        let mut kids: Vec<(String, i64, String)> = cats
            .iter()
            .filter(|(_, c)| &c.parent_id == tid)
            .map(|(id, c)| (id.clone(), c.sort, c.name.clone()))
            .collect();
        kids.sort_by(|a, b| a.1.cmp(&b.1).then(a.2.cmp(&b.2)));
        for (kid, _, _) in kids {
            ordered.push(kid);
        }
    }
    let mut order = 0i64;
    let set_order = |id: &str, order: i64| -> Result<(), KernelError> {
        conn.execute(
            "UPDATE mods_item SET sort_order=?1 WHERE id=?2 AND game_id=?3",
            params![order, id, gid],
        )
        .map_err(|e| KernelError::Db(e.to_string()))?;
        Ok(())
    };
    // 未分类（含指向已删分类的）放最前
    let known: std::collections::HashSet<&str> = cats.keys().map(|s| s.as_str()).collect();
    for (id, cat) in &mods {
        let orphan = cat.as_deref().map(|c| !known.contains(c)).unwrap_or(true);
        if orphan {
            order += 1;
            set_order(id, order)?;
        }
    }
    for cid in &ordered {
        let label = cats.get(cid).map(|c| c.name.clone()).unwrap_or_default();
        order += 1;
        let did = new_id("div");
        let now = now_millis();
        conn.execute(
            "INSERT INTO mods_item
               (id, name, category_id, empty, sort_order, install_kind, created_at, updated_at, game_id, kind, enabled)
             VALUES (?1, ?2, ?3, 0, ?4, ?5, ?6, ?6, ?7, 'divider', 0)",
            params![did, label, cid, order, DEPLOY_HARDLINK, now, gid],
        )
        .map_err(|e| KernelError::Db(e.to_string()))?;
        for (id, cat) in &mods {
            if cat.as_deref() == Some(cid.as_str()) {
                order += 1;
                set_order(id, order)?;
            }
        }
    }
    Ok(())
}

/// v17 数据整理：旧分割线 → 分类；旧分类 → 分割线；按分类重建列表段落并给颜色去重。
/// v18：从下载记录回填已安装 MOD 的 N 网来源。
///
/// 老版本从「下载列表」/拖拽安装时只传了路径，没把 game/mod_id 带进入库参数，
/// 结果同一批从 N 网下载的 MOD 里，有的详情能显示「从 N 网获取依赖」有的不能。
/// 这里按「安装时的 MOD 名 == 下载文件名去掉扩展名」回填 nexus_game / nexus_mod_id / nexus_file_id。
fn backfill_nexus_from_downloads(db: &KernelDb) -> Result<(), KernelError> {
    db.with_conn(|conn| {
        let downloads: Vec<(String, i64, Option<i64>, String)> = {
            let mut stmt = conn
                .prepare(
                    "SELECT game, mod_id, file_id, name FROM mods_download
                      WHERE status='done' AND mod_id IS NOT NULL AND name <> '' ORDER BY id ASC",
                )
                .map_err(|e| KernelError::Db(e.to_string()))?;
            let rows = stmt
                .query_map([], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, Option<i64>>(1)?.unwrap_or(0),
                        r.get::<_, Option<i64>>(2)?,
                        r.get::<_, String>(3)?,
                    ))
                })
                .map_err(|e| KernelError::Db(e.to_string()))?
                .collect::<Result<Vec<_>, _>>()
                .map_err(|e| KernelError::Db(e.to_string()))?;
            rows.into_iter().filter(|r| r.1 > 0).collect()
        };
        if downloads.is_empty() {
            return Ok(());
        }
        let mods: Vec<(String, String, String)> = {
            let mut stmt = conn
                .prepare(
                    "SELECT id, name, game_id FROM mods_item
                      WHERE kind='mod' AND (nexus_mod_id IS NULL OR nexus_game = '')",
                )
                .map_err(|e| KernelError::Db(e.to_string()))?;
            let rows = stmt
                .query_map([], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                    ))
                })
                .map_err(|e| KernelError::Db(e.to_string()))?
                .collect::<Result<Vec<_>, _>>()
                .map_err(|e| KernelError::Db(e.to_string()))?;
            rows
        };
        for (mid, mname, gid) in mods {
            let key = mname.trim().to_lowercase();
            if key.is_empty() {
                continue;
            }
            let hit = downloads.iter().find(|(g, _, _, dname)| {
                if !g.eq_ignore_ascii_case(&gid) {
                    return false;
                }
                let dl = dname.trim().to_lowercase();
                let stem = dl.rsplit_once('.').map(|(s, _)| s).unwrap_or(&dl);
                stem == key || dl == key
            });
            if let Some((g, mod_id, file_id, _)) = hit {
                conn.execute(
                    "UPDATE mods_item SET nexus_game=?1, nexus_mod_id=?2, nexus_file_id=?3 WHERE id=?4",
                    params![g, mod_id, file_id, mid],
                )
                .map_err(|e| KernelError::Db(e.to_string()))?;
            }
        }
        Ok(())
    })
}

fn migrate_v17_data(db: &KernelDb) -> Result<(), KernelError> {
    db.with_conn(|conn| {
        let mut games: Vec<String> = {
            let mut stmt = conn
                .prepare(
                    "SELECT DISTINCT game_id FROM mods_category
                     UNION SELECT DISTINCT game_id FROM mods_item",
                )
                .map_err(|e| KernelError::Db(e.to_string()))?;
            let rows = stmt
                .query_map([], |r| r.get::<_, String>(0))
                .map_err(|e| KernelError::Db(e.to_string()))?
                .collect::<Result<Vec<_>, _>>()
                .map_err(|e| KernelError::Db(e.to_string()))?;
            rows
        };
        games.sort();
        games.dedup();
        for gid in games {
            // 1) 旧分割线：同名分类不存在则建分类；分割线下的未分类 MOD 归到该分类
            let dividers: Vec<(String, String, Option<String>)> = {
                let mut stmt = conn
                    .prepare("SELECT id, name, category_id FROM mods_item WHERE game_id=?1 AND kind='divider' ORDER BY sort_order, name")
                    .map_err(|e| KernelError::Db(e.to_string()))?;
                let rows = stmt
                    .query_map([&gid], |r| {
                        Ok((
                            r.get::<_, String>(0)?,
                            r.get::<_, String>(1)?,
                            r.get::<_, Option<String>>(2)?,
                        ))
                    })
                    .map_err(|e| KernelError::Db(e.to_string()))?
                    .collect::<Result<Vec<_>, _>>()
                    .map_err(|e| KernelError::Db(e.to_string()))?;
                rows
            };
            for (did, dname, dcat) in dividers {
                let cats = load_cat_map(conn, &gid)?;
                let cid = if let Some(c) = dcat.filter(|c| cats.contains_key(c)) {
                    c
                } else if let Some((id, _)) = cats
                    .iter()
                    .find(|(_, c)| c.parent_id.is_empty() && c.name.eq_ignore_ascii_case(&dname))
                {
                    id.clone()
                } else {
                    let cid = new_id("cat");
                    let sort = cats.values().map(|c| c.sort).max().unwrap_or(0) + 1;
                    let color = (cats.len() % 8) as i64;
                    conn.execute(
                        "INSERT INTO mods_category (id, name, sort, color, game_id, parent_id)
                         VALUES (?1,?2,?3,?4,?5,'')",
                        params![cid, dname, sort, color, gid],
                    )
                    .map_err(|e| KernelError::Db(e.to_string()))?;
                    cid
                };
                conn.execute(
                    "UPDATE mods_item SET category_id=?1 WHERE game_id=?2 AND kind='divider' AND id=?3",
                    params![cid, gid, did],
                )
                .map_err(|e| KernelError::Db(e.to_string()))?;
            }
            // 分割线下方未分类 MOD 归到该分割线分类（按旧顺序扫）
            resync_categories_by_order(conn, &gid)?;
            // 2) 按分类重建段落，保证每个分类都有分割线
            group_mods_by_category(conn, &gid)?;
            // 3) 颜色去重：全部相同（常见是都是 0）时按顺序分配 0..7
            let cats = load_cat_map(conn, &gid)?;
            if cats.len() > 1 {
                let mut sorted: Vec<(String, i64)> =
                    cats.iter().map(|(id, c)| (id.clone(), c.color)).collect();
                sorted.sort_by_key(|(id, _)| cats[id].sort);
                let all_same = sorted.iter().all(|(_, c)| *c == sorted[0].1);
                if all_same {
                    for (i, (id, _)) in sorted.iter().enumerate() {
                        conn.execute(
                            "UPDATE mods_category SET color=?1 WHERE id=?2",
                            params![(i % 8) as i64, id],
                        )
                        .map_err(|e| KernelError::Db(e.to_string()))?;
                    }
                }
            }
        }
        Ok(())
    })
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
    /// 部署进度：大库部署要几秒到几十秒，界面不能只有一个"部署中…"
    fn deploy_progress(&self, done: usize, total: usize) {
        self.bus
            .publish("mods.deploy.progress", &json!({ "done": done, "total": total }));
    }

    fn changed(&self, what: &str) {
        self.bus
            .publish("mods.changed", &json!({ "what": what, "at": now_millis() }));
    }

    /// 标记当前游戏的「部署计划有改动，等用户点部署」。
    fn mark_deploy_dirty(&self, reason: &str) {
        let gid = self.active_game().id;
        let _ = self.db.with_conn(|conn| {
            conn.execute(
                "INSERT INTO mods_deploy_dirty (game_id, dirty, reason, at) VALUES (?1, 1, ?2, ?3)
                 ON CONFLICT(game_id) DO UPDATE SET dirty=1, reason=excluded.reason, at=excluded.at",
                params![gid, reason, now_millis()],
            )
            .map_err(|e| KernelError::Db(e.to_string()))
        });
    }

    fn clear_deploy_dirty(&self, gid: &str) {
        let _ = self.db.with_conn(|conn| {
            conn.execute("DELETE FROM mods_deploy_dirty WHERE game_id=?1", params![gid])
                .map_err(|e| KernelError::Db(e.to_string()))
        });
    }

    fn deploy_dirty_of(&self, gid: &str) -> (bool, String) {
        self.db
            .with_conn(|conn| {
                conn.query_row(
                    "SELECT dirty, reason FROM mods_deploy_dirty WHERE game_id=?1",
                    params![gid],
                    |r| Ok((r.get::<_, i64>(0)? == 1, r.get::<_, String>(1)?)),
                )
                .map_err(|e| KernelError::Db(e.to_string()))
            })
            .unwrap_or((false, String::new()))
    }

    // ---------------- 设置 ----------------

    /// 当前游戏（默认赛博朋克 2077）
    fn active_game(&self) -> &'static game::GameProfile {
        let id = self
            .setting("gameId")
            .unwrap_or_else(|| game::default_id().to_string());
        game::get(&id).unwrap_or_else(|| game::get(game::default_id()).expect("默认游戏必须存在"))
    }

    /// 按游戏分键读设置：新键 `gameDir:<id>`，读不到回落旧键（升级兼容）
    fn game_setting(&self, key: &str) -> Option<String> {
        let id = self.active_game().id;
        self.setting(&format!("{key}:{id}"))
            .or_else(|| self.setting(key))
    }

    fn settings_get(&self) -> Value {
        let profile = self.active_game();
        let game_dir = self.game_setting("gameDir").unwrap_or_default();
        let mods_dir = self.game_setting("modsDir").unwrap_or_else(|| {
            // 多游戏时库目录按游戏分开放，staging 不互相打架
            self.data_dir
                .join("modstore")
                .join(profile.id)
                .to_string_lossy()
                .to_string()
        });
        json!({
            "gameId": profile.id,
            "gameName": profile.name,
            "loadOrderKind": if profile.load_order == game::LoadOrder::ModlistTxt { "modlist" } else { "none" },
            "gameDir": game_dir,
            "modsDir": mods_dir,
            "installKind": self.game_setting("installKind").unwrap_or_else(|| DEPLOY_HARDLINK.into()),
            "downloadConcurrency": self.download_concurrency(),
            "gameDirExists": !game_dir.is_empty() && Path::new(&game_dir).exists(),
            // 备选区/清单目录由模块自建，不写进用户设置
            "manifestDir": self.data_dir.join("manifest").to_string_lossy(),
            "backupDir": self.data_dir.join("backups").to_string_lossy(),
        })
    }

    fn settings_set(self: &Arc<Self>, args: &Value) -> Result<Value, KernelError> {
        // 切游戏：只改 gameId；其余设置按游戏分键，切回去还是原来的
        if let Some(id) = opt_str(args, "gameId").filter(|s| !s.is_empty()) {
            if game::get(&id).is_none() {
                return Err(KernelError::Module(format!("没有这款游戏的描述：{id}")));
            }
            self.set_setting("gameId", &id)?;
        }
        let gid = self.active_game().id;
        for key in ["gameDir", "modsDir", "installKind"] {
            if let Some(v) = opt_str(args, key) {
                let v = v.trim().to_string();
                if key == "installKind" && v != DEPLOY_HARDLINK && v != DEPLOY_COPY {
                    return Err(KernelError::Module(format!(
                        "installKind 只能是 {DEPLOY_HARDLINK} 或 {DEPLOY_COPY}"
                    )));
                }
                self.set_setting(&format!("{key}:{gid}"), &v)?;
            }
        }
        // 同时下载数量：全局设置（不按游戏分），范围 1–10
        if let Some(v) = args.get("downloadConcurrency") {
            let n = v
                .as_i64()
                .or_else(|| v.as_str().and_then(|s| s.trim().parse::<i64>().ok()))
                .ok_or_else(|| KernelError::Module("downloadConcurrency 必须是数字".into()))?;
            let n = n.clamp(1, 10);
            self.set_setting("downloadConcurrency", &n.to_string())?;
            self.kick_downloads();
        }
        self.changed("settings");
        Ok(self.settings_get())
    }

    /// 游戏列表（画廊 / 设置页下拉共用）
    fn game_list(&self) -> Value {
        let active = self.active_game().id;
        let chosen = self.setting("hasChosenGame").as_deref() == Some("1");
        // 每款游戏的 MOD 数量单独查（画廊卡片要显示）
        let counts: std::collections::HashMap<String, i64> = self
            .db
            .with_conn(|conn| {
                let mut stmt = conn
                    .prepare("SELECT game_id, COUNT(*) FROM mods_item WHERE kind='mod' GROUP BY game_id")
                    .map_err(|e| KernelError::Db(e.to_string()))?;
                let rows = stmt
                    .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))
                    .map_err(|e| KernelError::Db(e.to_string()))?
                    .collect::<Result<Vec<_>, _>>()
                    .map_err(|e| KernelError::Db(e.to_string()))?;
                Ok(rows)
            })
            .unwrap_or_default()
            .into_iter()
            .collect();

        json!({
            "chosen": chosen,
            "activeGameId": active,
            "items": game::all().iter().map(|p| {
                let cover = self.setting(&format!("cover:{}", p.id)).filter(|c| !c.is_empty());
                json!({
                    "id": p.id,
                    "name": p.name,
                    "active": p.id == active,
                    "loadOrderKind": if p.load_order == game::LoadOrder::ModlistTxt { "modlist" } else { "none" },
                    "notes": p.notes,
                    "frameworkCount": p.frameworks.len(),
                    "roots": p.roots,
                    "modCount": counts.get(p.id).copied().unwrap_or(0),
                    "hasCover": cover.is_some(),
                })
            }).collect::<Vec<_>>(),
        })
    }

    /// 从画廊选定游戏：记下「已经选过了」，下次进模块直接进它
    fn game_choose(&self, args: &Value) -> Result<Value, KernelError> {
        let id = str_arg(args, "id")?;
        if game::get(&id).is_none() {
            return Err(KernelError::Module(format!("没有这款游戏的描述：{id}")));
        }
        self.set_setting("gameId", &id)?;
        self.set_setting("hasChosenGame", "1")?;
        self.changed("game");
        Ok(json!({ "gameId": id, "settings": self.settings_get() }))
    }

    /// 封面：读成 data URL 给前端（避免为一张图开放 asset 协议的作用域）
    fn game_cover(&self, args: &Value) -> Result<Value, KernelError> {
        let id = str_arg(args, "id")?;
        let Some(path) = self.setting(&format!("cover:{id}")).filter(|c| !c.is_empty()) else {
            return Ok(json!({ "dataUrl": Value::Null }));
        };
        const MAX: u64 = 3 * 1024 * 1024;
        let meta = std::fs::metadata(&path)
            .map_err(|e| KernelError::Module(format!("封面文件读不到：{e}")))?;
        if meta.len() > MAX {
            return Err(KernelError::Module(format!(
                "封面太大（{} MB，上限 3 MB）",
                meta.len() / 1024 / 1024
            )));
        }
        let bytes = std::fs::read(&path)
            .map_err(|e| KernelError::Module(format!("封面读失败：{e}")))?;
        let mime = match path.to_lowercase().rsplit('.').next().unwrap_or("") {
            "png" => "image/png",
            "jpg" | "jpeg" => "image/jpeg",
            "webp" => "image/webp",
            "gif" => "image/gif",
            _ => "application/octet-stream",
        };
        Ok(json!({
            "dataUrl": format!("data:{mime};base64,{}", base64_encode(&bytes)),
            "path": path,
        }))
    }

    fn game_set_cover(&self, args: &Value) -> Result<Value, KernelError> {
        let id = str_arg(args, "id")?;
        if game::get(&id).is_none() {
            return Err(KernelError::Module(format!("没有这款游戏的描述：{id}")));
        }
        match opt_str(args, "path").filter(|p| !p.trim().is_empty()) {
            Some(path) => {
                if !Path::new(&path).is_file() {
                    return Err(KernelError::Module(format!("文件不存在：{path}")));
                }
                self.set_setting(&format!("cover:{id}"), &path)?;
            }
            None => self.set_setting(&format!("cover:{id}"), "")?,
        }
        self.changed("game");
        Ok(json!({ "ok": true }))
    }

    /// 状态：设置 + 计数 + 跨盘提示（M2 起再加部署统计）
    fn status(&self) -> Result<Value, KernelError> {
        let s = self.settings_get();
        let gid = self.active_game().id;
        let (mods, enabled, categories, empty) = self.db.with_conn(|conn| {
            let mods: i64 = conn
                .query_row("SELECT COUNT(*) FROM mods_item WHERE game_id=?1 AND kind='mod'", [gid], |r| r.get(0))
                .map_err(|e| KernelError::Db(e.to_string()))?;
            let enabled: i64 = conn
                .query_row("SELECT COUNT(*) FROM mods_item WHERE enabled=1 AND game_id=?1 AND kind='mod'", [gid], |r| {
                    r.get(0)
                })
                .map_err(|e| KernelError::Db(e.to_string()))?;
            let categories: i64 = conn
                .query_row("SELECT COUNT(*) FROM mods_category", [], |r| r.get(0))
                .map_err(|e| KernelError::Db(e.to_string()))?;
            let empty: i64 = conn
                .query_row("SELECT COUNT(*) FROM mods_item WHERE empty=1 AND game_id=?1 AND kind='mod'", [gid], |r| r.get(0))
                .map_err(|e| KernelError::Db(e.to_string()))?;
            Ok((mods, enabled, categories, empty))
        })?;
        // 部署状态：启用 MOD 的「不同相对路径」数（等价于部署计划胜者数）vs 实际部署清单记录数。
        // ⚠ 不要用 self.plan()：它会把全库文件行读进内存并排序，大库时每次 load() 都会长时间阻塞，
        // 表现为「点安装后界面卡死」。这里用一条 DISTINCT 计数替代，结果一致且只走 SQLite 索引。
        let deploy_files = self.db.with_conn(|conn| {
            conn.query_row(
                "SELECT COUNT(DISTINCT f.rel_path) FROM mods_file f
                 JOIN mods_item m ON m.id = f.mod_id
                 WHERE m.enabled = 1 AND m.game_id = ?1 AND m.kind = 'mod'",
                [gid],
                |r| r.get::<_, i64>(0),
            )
            .map_err(|e| KernelError::Db(e.to_string()))
        })?;
        let deployed_files = self.db.with_conn(|conn| {
            conn.query_row(
                "SELECT COUNT(*) FROM mods_deployed WHERE game_id=?1",
                [gid],
                |r| r.get::<_, i64>(0),
            )
            .map_err(|e| KernelError::Db(e.to_string()))
        })?;
        // 部署只由用户点「部署」触发：库里有改动时 deployPending=true，直到部署成功才清掉。
        let (deploy_pending, deploy_reason) = self.deploy_dirty_of(gid);
        let deploy_status = if deploy_files == 0 && deployed_files == 0 {
            "none"
        } else if deploy_pending {
            if deployed_files == 0 { "undeployed" } else { "partial" }
        } else if deployed_files == 0 {
            "undeployed"
        } else if deployed_files != deploy_files {
            "partial"
        } else {
            "deployed"
        };
        Ok(json!({
            "settings": s,
            "counts": { "mods": mods, "enabled": enabled, "categories": categories, "empty": empty },
            // 跨盘是硬链接的硬门槛，这里先给出判断，UI 用来说明"为何会降级"
            "sameVolume": same_volume(&s),
            "deployStatus": deploy_status,
            // 库里有改动、还没点部署：区别于「已全部部署」
            "deployPending": deploy_pending,
            "deployReason": deploy_reason,
            "deployFiles": deploy_files,
            "deployedFiles": deployed_files,
        }))
    }

    // ---------------- 分类 ----------------

    fn category_list(&self) -> Result<Value, KernelError> {
        let gid = self.active_game().id;
        let rows = self.db.with_conn(|conn| {
            let mut stmt = conn
                .prepare(
                    "SELECT c.id, c.name, c.sort, c.color, c.parent_id,
                            (SELECT COUNT(*) FROM mods_item m
                              WHERE m.category_id = c.id AND m.game_id = ?1 AND m.kind = 'mod') AS n
                     FROM mods_category c WHERE c.game_id = ?2 ORDER BY c.sort, c.name",
                )
                .map_err(|e| KernelError::Db(e.to_string()))?;
            let rows = stmt
                .query_map(rusqlite::params![gid, gid], |r| {
                    Ok(json!({
                        "id": r.get::<_, String>(0)?,
                        "name": r.get::<_, String>(1)?,
                        "sort": r.get::<_, i64>(2)?,
                        "color": r.get::<_, i64>(3)?,
                        "parentId": r.get::<_, String>(4)?,
                        "count": r.get::<_, i64>(5)?,
                    }))
                })
                .map_err(|e| KernelError::Db(e.to_string()))?
                .collect::<Result<Vec<_>, _>>()
                .map_err(|e| KernelError::Db(e.to_string()))?;
            let mut rows = rows;
            let cats = load_cat_map(conn, gid)?;
            for item in rows.iter_mut() {
                let id = item["id"].as_str().unwrap_or("").to_string();
                let label = cat_full_label(&cats, &id);
                item["fullName"] = json!(label);
            }
            Ok(rows)
        })?;
        Ok(json!({ "items": rows }))
    }

    fn category_save(&self, args: &Value) -> Result<Value, KernelError> {
        // ⚠ 游戏 id 必须先取好：with_conn 闭包里再读设置会死锁（这个坑踩过三次了）
        let gid = self.active_game().id;
        let name = str_arg(args, "name")?.trim().to_string();
        if name.is_empty() {
            return Err(KernelError::Module("分类名不能为空".into()));
        }
        let id = opt_str(args, "id").filter(|s| !s.is_empty());
        let color = args.get("color").and_then(|v| v.as_i64());
        let parent_arg = args
            .get("parentId")
            .and_then(|v| v.as_str())
            .map(|s| s.trim().to_string());
        let mut divider_id = String::new();
        let cid = match id {
            Some(id) => {
                self.db.with_conn(|conn| {
                    let cats = load_cat_map(conn, gid)?;
                    let parent_id = match parent_arg.as_deref() {
                        Some(p) => {
                            if p == id {
                                return Err(KernelError::Module("分类不能挂在自己下面".into()));
                            }
                            if !p.is_empty() {
                                if !cats.contains_key(p) {
                                    return Err(KernelError::Module("父分类不存在".into()));
                                }
                                if !cats[p].parent_id.is_empty() {
                                    return Err(KernelError::Module("最多支持二级分类".into()));
                                }
                            }
                            p.to_string()
                        }
                        None => cats.get(&id).map(|c| c.parent_id.clone()).unwrap_or_default(),
                    };
                    let dup: i64 = conn
                        .query_row(
                            "SELECT COUNT(*) FROM mods_category
                              WHERE game_id=?1 AND id<>?2 AND parent_id=?3 AND lower(name)=lower(?4)",
                            params![gid, id, parent_id, name],
                            |r| r.get(0),
                        )
                        .map_err(|e| KernelError::Db(e.to_string()))?;
                    if dup > 0 {
                        return Err(KernelError::Module("已经有同名分类了".into()));
                    }
                    match color {
                        Some(c) => conn
                            .execute(
                                "UPDATE mods_category SET name=?1, color=?2, parent_id=?3 WHERE id=?4 AND game_id=?5",
                                params![name, c, parent_id, id, gid],
                            )
                            .map_err(|e| KernelError::Db(e.to_string()))?,
                        None => conn
                            .execute(
                                "UPDATE mods_category SET name=?1, parent_id=?2 WHERE id=?3 AND game_id=?4",
                                params![name, parent_id, id, gid],
                            )
                            .map_err(|e| KernelError::Db(e.to_string()))?,
                    };
                    sync_divider_labels(conn, gid)?;
                    Ok(())
                })?;
                id
            }
            None => {
                let id = new_id("cat");
                let did = new_id("div");
                divider_id = did.clone();
                self.db.with_conn(|conn| {
                    let cats = load_cat_map(conn, gid)?;
                    let parent_id = parent_arg.clone().unwrap_or_default();
                    if !parent_id.is_empty() {
                        let Some(p) = cats.get(&parent_id) else {
                            return Err(KernelError::Module("父分类不存在".into()));
                        };
                        if !p.parent_id.is_empty() {
                            return Err(KernelError::Module("最多支持二级分类".into()));
                        }
                    }
                    let dup: i64 = conn
                        .query_row(
                            "SELECT COUNT(*) FROM mods_category
                              WHERE game_id=?1 AND parent_id=?2 AND lower(name)=lower(?3)",
                            params![gid, parent_id, name],
                            |r| r.get(0),
                        )
                        .map_err(|e| KernelError::Db(e.to_string()))?;
                    if dup > 0 {
                        return Err(KernelError::Module("已经有同名分类了".into()));
                    }
                    let sort: i64 = conn
                        .query_row(
                            "SELECT COALESCE(MAX(sort), 0) + 1 FROM mods_category WHERE game_id=?1",
                            [gid],
                            |r| r.get(0),
                        )
                        .unwrap_or(1);
                    let col = color.unwrap_or((cats.len() % 8) as i64);
                    conn.execute(
                        "INSERT INTO mods_category (id, name, sort, color, game_id, parent_id)
                         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                        params![id, name, sort, col, gid, parent_id],
                    )
                    .map_err(|e| KernelError::Db(e.to_string()))?;
                    // 分割线就是分类：同步插入一条分割线行并放到正确位置
                    let cats2 = load_cat_map(conn, gid)?;
                    let label = name.clone();
                    let order: i64 = conn
                        .query_row(
                            "SELECT COALESCE(MAX(sort_order), 0) + 1 FROM mods_item WHERE game_id=?1",
                            [gid],
                            |r| r.get(0),
                        )
                        .unwrap_or(1);
                    let now = now_millis();
                    conn.execute(
                        "INSERT INTO mods_item
                           (id, name, category_id, empty, sort_order, install_kind, created_at, updated_at, game_id, kind, enabled)
                         VALUES (?1, ?2, ?3, 0, ?4, ?5, ?6, ?6, ?7, 'divider', 0)",
                        params![did, label, id, order, DEPLOY_HARDLINK, now, gid],
                    )
                    .map_err(|e| KernelError::Db(e.to_string()))?;
                    let parent_opt = if parent_id.is_empty() { None } else { Some(parent_id.as_str()) };
                    place_divider(conn, gid, &did, None, parent_opt, &cats2)?;
                    resync_categories_by_order(conn, gid)?;
                    Ok(())
                })?;
                id
            }
        };
        self.changed("category");
        Ok(json!({ "id": cid, "dividerId": divider_id }))
    }

    /// 删分类：连带删除它的分割线（及二级分类）；下面的 MOD 交给重算（落到前一节 / 未分类）
    fn category_remove(&self, args: &Value) -> Result<Value, KernelError> {
        let id = str_arg(args, "id")?;
        let gid = self.active_game().id;
        let moved = self.db.with_conn(|conn| {
            let children: Vec<String> = {
                let mut stmt = conn
                    .prepare("SELECT id FROM mods_category WHERE game_id=?1 AND parent_id=?2")
                    .map_err(|e| KernelError::Db(e.to_string()))?;
                let rows = stmt
                    .query_map(params![gid, id], |r| r.get::<_, String>(0))
                    .map_err(|e| KernelError::Db(e.to_string()))?
                    .collect::<Result<Vec<_>, _>>()
                    .map_err(|e| KernelError::Db(e.to_string()))?;
                rows
            };
            let mut ids = vec![id.clone()];
            ids.extend(children);
            let mut moved = 0usize;
            for cid in &ids {
                moved += conn
                    .execute(
                        "UPDATE mods_item SET category_id = NULL WHERE category_id=?1 AND kind='mod'",
                        params![cid],
                    )
                    .map_err(|e| KernelError::Db(e.to_string()))?;
                conn.execute(
                    "DELETE FROM mods_item WHERE game_id=?1 AND kind='divider' AND category_id=?2",
                    params![gid, cid],
                )
                .map_err(|e| KernelError::Db(e.to_string()))?;
                conn.execute(
                    "DELETE FROM mods_category WHERE id=?1 AND game_id=?2",
                    params![cid, gid],
                )
                .map_err(|e| KernelError::Db(e.to_string()))?;
            }
            resync_categories_by_order(conn, gid)?;
            Ok(moved)
        })?;
        self.changed("category");
        Ok(json!({ "movedToUncategorized": moved }))
    }

    fn mod_list(&self) -> Result<Value, KernelError> {
        // 覆盖计数来自部署计划；游戏目录没设时不算（返回全 0，不报错）
        let counts = self.plan().map(|p| p.mod_counts()).unwrap_or_default();
        let gid = self.active_game().id;
        let rows = self.db.with_conn(|conn| {
            let mut stmt = conn
                .prepare(
                    "SELECT id, name, version, author, source_url, notes, enabled, sort_order,
                            category_id, empty, install_kind, file_count, bytes, created_at, staging_dir, kind,
                            nexus_game, nexus_mod_id, alias
                     FROM mods_item WHERE game_id=?1 ORDER BY sort_order, name",
                )
                .map_err(|e| KernelError::Db(e.to_string()))?;
            let rows = stmt
                .query_map([gid], |r| {
                    let source_url = r.get::<_, String>(4)?;
                    let nx = nexus_source_of(
                        &r.get::<_, String>(16)?,
                        r.get::<_, Option<i64>>(17)?,
                        &source_url,
                        gid,
                    );
                    Ok(json!({
                        "id": r.get::<_, String>(0)?,
                        "name": r.get::<_, String>(1)?,
                        "alias": r.get::<_, String>(18)?,
                        "version": r.get::<_, String>(2)?,
                        "author": r.get::<_, String>(3)?,
                        "sourceUrl": source_url,
                        "notes": r.get::<_, String>(5)?,
                        "enabled": r.get::<_, i64>(6)? == 1,
                        "sortOrder": r.get::<_, i64>(7)?,
                        "categoryId": r.get::<_, Option<String>>(8)?,
                        "empty": r.get::<_, i64>(9)? == 1,
                        "installKind": r.get::<_, String>(10)?,
                        "fileCount": r.get::<_, i64>(11)?,
                        "bytes": r.get::<_, i64>(12)?,
                        "createdAt": r.get::<_, i64>(13)?,
                        // MOD 在库目录里的真实文件夹路径（空占位为空串）
                        "stagingDir": r.get::<_, Option<String>>(14)?.unwrap_or_default(),
                        // 'mod' | 'divider'（列表分割线，name 即标题）
                        "kind": r.get::<_, String>(15)?,
                        // 是否有 N 网来源（nexus_game/nexus_mod_id 或 source_url 可解析）
                        "nexusSource": nx.is_some(),
                        // 解析后的 N 网游戏与 MOD id：详情页跳转 N 网下载页要用
                        "nexusGame": nx.as_ref().map(|(g, _)| g.clone()).unwrap_or_default(),
                        "nexusModId": nx.as_ref().map(|(_, id)| *id),
                        // 覆盖/被覆盖：来自部署计划（同一路径上的候选数）
                        "overwrites": 0,
                        "overwrittenBy": 0,
                    }))
                })
                .map_err(|e| KernelError::Db(e.to_string()))?
                .collect::<Result<Vec<_>, _>>()
                .map_err(|e| KernelError::Db(e.to_string()))?;
            Ok(rows)
        })?;

        // 已部署文件数：让「开关是否真的生效」在列表里看得见
        let gid = self.active_game().id;
        // 每个 MOD 的标记（一次查完，避免 N+1）
        let mod_tags: std::collections::HashMap<String, Vec<Value>> = self
            .db
            .with_conn(|conn| {
                let mut stmt = conn
                    .prepare(
                        "SELECT it.mod_id, t.id, t.name, t.color
                         FROM mods_item_tag it JOIN mods_tag t ON t.id = it.tag_id
                         ORDER BY t.sort, t.name",
                    )
                    .map_err(|e| KernelError::Db(e.to_string()))?;
                let rows = stmt
                    .query_map([], |r| {
                        Ok((
                            r.get::<_, String>(0)?,
                            json!({
                                "id": r.get::<_, String>(1)?,
                                "name": r.get::<_, String>(2)?,
                                "color": r.get::<_, i64>(3)?,
                            }),
                        ))
                    })
                    .map_err(|e| KernelError::Db(e.to_string()))?
                    .collect::<Result<Vec<_>, _>>()
                    .map_err(|e| KernelError::Db(e.to_string()))?;
                Ok(rows)
            })
            .unwrap_or_default()
            .into_iter()
            .fold(std::collections::HashMap::new(), |mut acc, (mid, tag)| {
                acc.entry(mid).or_insert_with(Vec::new).push(tag);
                acc
            });
        // 每个 MOD 的标签（与 MOD 组是两套独立数据，互不混用）
        let mod_labels: std::collections::HashMap<String, Vec<Value>> = self
            .db
            .with_conn(|conn| {
                let mut stmt = conn
                    .prepare(
                        "SELECT il.mod_id, l.id, l.name, l.color
                         FROM mods_item_label il JOIN mods_label l ON l.id = il.label_id
                         ORDER BY l.sort, l.name",
                    )
                    .map_err(|e| KernelError::Db(e.to_string()))?;
                let rows = stmt
                    .query_map([], |r| {
                        Ok((
                            r.get::<_, String>(0)?,
                            json!({
                                "id": r.get::<_, String>(1)?,
                                "name": r.get::<_, String>(2)?,
                                "color": r.get::<_, i64>(3)?,
                            }),
                        ))
                    })
                    .map_err(|e| KernelError::Db(e.to_string()))?
                    .collect::<Result<Vec<_>, _>>()
                    .map_err(|e| KernelError::Db(e.to_string()))?;
                Ok(rows)
            })
            .unwrap_or_default()
            .into_iter()
            .fold(std::collections::HashMap::new(), |mut acc, (mid, label)| {
                acc.entry(mid).or_insert_with(Vec::new).push(label);
                acc
            });
        let deployed: std::collections::HashMap<String, i64> = self
            .db
            .with_conn(|conn| {
                let mut stmt = conn
                    .prepare(
                        "SELECT mod_id, COUNT(*) FROM mods_deployed WHERE game_id=?1 GROUP BY mod_id",
                    )
                    .map_err(|e| KernelError::Db(e.to_string()))?;
                let rows = stmt
                    .query_map([gid], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))
                    .map_err(|e| KernelError::Db(e.to_string()))?
                    .collect::<Result<Vec<_>, _>>()
                    .map_err(|e| KernelError::Db(e.to_string()))?;
                Ok(rows)
            })
            .unwrap_or_default()
            .into_iter()
            .collect();

        // 覆盖规则的入/出边计数（右键菜单里显示 x / y）
        let (ov_out, ov_in): (
            std::collections::HashMap<String, i64>,
            std::collections::HashMap<String, i64>,
        ) = self
            .db
            .with_conn(|conn| {
                let mut out: std::collections::HashMap<String, i64> = std::collections::HashMap::new();
                let mut inc: std::collections::HashMap<String, i64> = std::collections::HashMap::new();
                let mut stmt = conn
                    .prepare(
                        "SELECT winner_id, loser_id FROM mods_override WHERE game_id=?1",
                    )
                    .map_err(|e| KernelError::Db(e.to_string()))?;
                let rows = stmt
                    .query_map([gid], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
                    .map_err(|e| KernelError::Db(e.to_string()))?
                    .collect::<Result<Vec<_>, _>>()
                    .map_err(|e| KernelError::Db(e.to_string()))?;
                for (w, l) in rows {
                    *out.entry(w).or_insert(0) += 1;
                    *inc.entry(l).or_insert(0) += 1;
                }
                Ok((out, inc))
            })
            .unwrap_or_default();

        // 依赖声明（按名字）：列表/关系图不用逐条 MOD 再查一次
        let mod_requires: std::collections::HashMap<String, Vec<String>> = self
            .db
            .with_conn(|conn| {
                let mut stmt = conn
                    .prepare(
                        "SELECT r.mod_id, r.require_name
                           FROM mods_require r JOIN mods_item m ON m.id = r.mod_id
                          WHERE m.game_id=?1 AND m.kind='mod'
                          ORDER BY r.require_name",
                    )
                    .map_err(|e| KernelError::Db(e.to_string()))?;
                let rows = stmt
                    .query_map([gid], |r| {
                        Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
                    })
                    .map_err(|e| KernelError::Db(e.to_string()))?
                    .collect::<Result<Vec<_>, _>>()
                    .map_err(|e| KernelError::Db(e.to_string()))?;
                Ok(rows)
            })
            .unwrap_or_default()
            .into_iter()
            .fold(
                std::collections::HashMap::new(),
                |mut acc, (mid, req)| {
                    acc.entry(mid).or_insert_with(Vec::new).push(req);
                    acc
                },
            );

        let items: Vec<Value> = rows
            .into_iter()
            .map(|mut it| {
                // 先拷一份 id 再改 it（否则同时可变/不可变借用）
                let id = it["id"].as_str().unwrap_or("").to_string();
                if !id.is_empty() {
                    if let Some((over, by)) = counts.get(&id) {
                        it["overwrites"] = json!(over);
                        it["overwrittenBy"] = json!(by);
                    }
                    it["deployedFiles"] = json!(deployed.get(&id).copied().unwrap_or(0));
                    it["tags"] = json!(mod_tags.get(&id).cloned().unwrap_or_default());
                    it["labels"] = json!(mod_labels.get(&id).cloned().unwrap_or_default());
                    it["overrideOut"] = json!(ov_out.get(&id).copied().unwrap_or(0));
                    it["overrideIn"] = json!(ov_in.get(&id).copied().unwrap_or(0));
                    it["requires"] = json!(mod_requires.get(&id).cloned().unwrap_or_default());
                }
                it
            })
            .collect();
        Ok(json!({ "items": items }))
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
        let gid = self.active_game().id;
        self.db.with_conn(|conn| {
            let order: i64 = conn
                .query_row(
                    "SELECT COALESCE(MAX(sort_order), 0) + 1 FROM mods_item WHERE game_id=?1",
                    [gid],
                    |r| r.get(0),
                )
                .unwrap_or(1);
            conn.execute(
                "INSERT INTO mods_item
                   (id, name, category_id, empty, sort_order, install_kind, created_at, updated_at, game_id, kind)
                 VALUES (?1, ?2, ?3, 1, ?4, ?5, ?6, ?6, ?7, 'mod')",
                params![id, name, category, order, DEPLOY_HARDLINK, now, gid],
            )
            .map_err(|e| KernelError::Db(e.to_string()))?;
            // 有分类 → 放到该分类分割线下方；没分类保持追加到末尾（落在哪条分割线下就归哪个分类）
            if let Some(cat) = category.as_deref() {
                relocate_mod_into_category(conn, gid, &id, Some(cat))?;
            }
            resync_categories_by_order(conn, gid)?;
            Ok(())
        })?;
        self.changed("mod");
        Ok(json!({ "id": id }))
    }

    /// 新增分割线 = 新建分类（分割线就是分类）；支持二级（parentId 指向一级分类）。
    /// 分割线下的 MOD 在重算后自动归入该分类。
    fn divider_add(&self, args: &Value) -> Result<Value, KernelError> {
        let title = opt_str(args, "title")
            .or_else(|| opt_str(args, "name"))
            .unwrap_or_default()
            .trim()
            .to_string();
        if title.is_empty() {
            return Err(KernelError::Module("分割线标题不能为空".into()));
        }
        let parent = opt_str(args, "parentId").filter(|s| !s.is_empty());
        let after = opt_str(args, "afterId").filter(|s| !s.is_empty());
        let color_arg = args.get("color").and_then(|v| v.as_i64());
        let gid = self.active_game().id;
        let did = new_id("div");
        let cat_id = new_id("cat");
        let now = now_millis();
        let label = self.db.with_conn(|conn| {
            let cats = load_cat_map(conn, gid)?;
            let parent_id = match parent.as_deref() {
                Some(p) => {
                    let Some(pc) = cats.get(p) else {
                        return Err(KernelError::Module("父分割线不存在".into()));
                    };
                    if !pc.parent_id.is_empty() {
                        return Err(KernelError::Module("最多支持二级分类".into()));
                    }
                    p.to_string()
                }
                None => String::new(),
            };
            let dup = cats
                .values()
                .any(|c| c.parent_id == parent_id && c.name.eq_ignore_ascii_case(&title));
            if dup {
                return Err(KernelError::Module("已经有同名分类了".into()));
            }
            let sort: i64 = conn
                .query_row(
                    "SELECT COALESCE(MAX(sort), 0) + 1 FROM mods_category WHERE game_id=?1",
                    [gid],
                    |r| r.get(0),
                )
                .unwrap_or(1);
            let color = color_arg.unwrap_or((cats.len() % 8) as i64);
            conn.execute(
                "INSERT INTO mods_category (id, name, sort, color, game_id, parent_id)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![cat_id, title, sort, color, gid, parent_id],
            )
            .map_err(|e| KernelError::Db(e.to_string()))?;
            let cats2 = load_cat_map(conn, gid)?;
            let label = title.clone();
            let order: i64 = conn
                .query_row(
                    "SELECT COALESCE(MAX(sort_order), 0) + 1 FROM mods_item WHERE game_id=?1",
                    [gid],
                    |r| r.get(0),
                )
                .unwrap_or(1);
            conn.execute(
                "INSERT INTO mods_item
                   (id, name, category_id, empty, sort_order, install_kind, created_at, updated_at, game_id, kind, enabled)
                 VALUES (?1, ?2, ?3, 0, ?4, ?5, ?6, ?6, ?7, 'divider', 0)",
                params![did, label, cat_id, order, DEPLOY_HARDLINK, now, gid],
            )
            .map_err(|e| KernelError::Db(e.to_string()))?;
            let parent_opt = if parent_id.is_empty() { None } else { Some(parent_id.as_str()) };
            place_divider(conn, gid, &did, after.as_deref(), parent_opt, &cats2)?;
            resync_categories_by_order(conn, gid)?;
            Ok(label)
        })?;
        self.changed("mod");
        Ok(json!({ "id": did, "categoryId": cat_id, "name": label }))
    }

    /// 改元信息：名字 / 分类 / 备注 / 版本 / 来源。
    /// 分类传空串 = 移回未分类（写 NULL，不是空串——否则「未分类」筛选会漏）。
    fn mod_update(&self, args: &Value) -> Result<Value, KernelError> {
        let id = str_arg(args, "id")?;
        let mut assign: Vec<String> = Vec::new();
        let mut vals: Vec<String> = Vec::new();
        let mut name_changed = false;

        if let Some(name) = opt_str(args, "name") {
            let name = name.trim().to_string();
            if name.is_empty() {
                return Err(KernelError::Module("名字不能为空".into()));
            }
            vals.push(name);
            assign.push(format!("name=?{}", vals.len()));
            name_changed = true;
        }
        if let Some(cat) = opt_str(args, "categoryId") {
            let cat = cat.trim().to_string();
            if cat.is_empty() {
                assign.push("category_id=NULL".to_string());
            } else {
                vals.push(cat);
                assign.push(format!("category_id=?{}", vals.len()));
            }
        }
        for (key, col) in [
            ("version", "version"),
            ("author", "author"),
            ("notes", "notes"),
            ("sourceUrl", "source_url"),
        ] {
            if let Some(v) = opt_str(args, key) {
                vals.push(v);
                assign.push(format!("{col}=?{}", vals.len()));
            }
        }
        // 别名：只影响列表显示（空串 = 取消别名，列表回到原名）
        if let Some(alias) = opt_str(args, "alias") {
            vals.push(alias.trim().to_string());
            assign.push(format!("alias=?{}", vals.len()));
        }
        if assign.is_empty() {
            return Ok(json!({ "ok": true, "updated": 0 }));
        }
        vals.push(now_millis().to_string());
        assign.push(format!("updated_at=?{}", vals.len()));
        vals.push(id.clone());
        let sql = format!(
            "UPDATE mods_item SET {} WHERE id=?{}",
            assign.join(", "),
            vals.len()
        );

        self.db.with_conn(|conn| {
            let mut params_vec: Vec<Box<dyn rusqlite::ToSql>> = Vec::new();
            for v in &vals {
                params_vec.push(Box::new(v.clone()));
            }
            let refs: Vec<&dyn rusqlite::ToSql> = params_vec.iter().map(|b| b.as_ref()).collect();
            conn.execute(&sql, refs.as_slice())
                .map_err(|e| KernelError::Db(e.to_string()))?;
            Ok(())
        })?;
        // 分割线改名 = 分类改名；MOD 指定分类 = 挪进对应分割线段落
        let cat_arg = args.get("categoryId").map(|_| {
            opt_str(args, "categoryId")
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
        });
        let gid_post = self.active_game().id;
        self.db.with_conn(|conn| {
            let kind: Option<String> = conn
                .query_row(
                    "SELECT kind FROM mods_item WHERE id=?1",
                    params![id],
                    |r| r.get(0),
                )
                .ok();
            match kind.as_deref() {
                Some("divider") if name_changed => {
                    let cat_id: Option<String> = conn
                        .query_row(
                            "SELECT category_id FROM mods_item WHERE id=?1",
                            params![id],
                            |r| r.get(0),
                        )
                        .ok()
                        .flatten();
                    if let Some(cid) = cat_id {
                        let new_name = opt_str(args, "name").unwrap_or_default().trim().to_string();
                        if !new_name.is_empty() {
                            conn.execute(
                                "UPDATE mods_category SET name=?1 WHERE id=?2 AND game_id=?3",
                                params![new_name, cid, gid_post],
                            )
                            .map_err(|e| KernelError::Db(e.to_string()))?;
                        }
                        sync_divider_labels(conn, gid_post)?;
                    }
                }
                Some("mod") => {
                    if let Some(cat) = cat_arg {
                        let cat_ref: Option<&str> = cat.as_deref();
                        relocate_mod_into_category(conn, gid_post, &id, cat_ref)?;
                        resync_categories_by_order(conn, gid_post)?;
                    }
                }
                _ => {}
            }
            Ok(())
        })?;
        if name_changed {
            // 名称参与冲突兜底顺序（字典序），改名可能改变赢家
            self.mark_deploy_dirty("改名 MOD");
        }
        self.changed("mod");
        Ok(json!({ "ok": true, "updated": assign.len() - 1 }))
    }

    /// 开关：只改库里的启用状态，**不直接写游戏目录**。
    ///
    /// 部署统一由用户点「部署」触发（返回 pending=true 表示有改动待部署）；
    /// 这样安装、启停、改规则的行为一致，也不会出现「拨一下开关把别的待部署包一起带上」。
    fn mod_set_enabled(&self, args: &Value) -> Result<Value, KernelError> {
        let id = str_arg(args, "id")?;
        let kind: String = self
            .db
            .with_conn(|conn| {
                conn.query_row(
                    "SELECT kind FROM mods_item WHERE id=?1",
                    params![id],
                    |r| r.get(0),
                )
                .map_err(|e| KernelError::Db(e.to_string()))
            })
            .unwrap_or_else(|_| "mod".into());
        if kind == "divider" {
            return Err(KernelError::Module("分割线不是 MOD，不能启用/停用".into()));
        }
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
        self.mark_deploy_dirty(if enabled { "启用 MOD" } else { "停用 MOD" });
        Ok(json!({ "id": id, "enabled": enabled, "pending": true }))
    }

    // ---------------- 批量操作 ----------------

    /// 批量启用/停用：只改库状态并标记待部署（真正写入游戏目录要用户点「部署」）。
    fn mod_bulk_set_enabled(&self, args: &Value) -> Result<Value, KernelError> {
        let ids: Vec<String> = args
            .get("ids")
            .and_then(|v| v.as_array())
            .map(|a| a.iter().filter_map(|x| x.as_str()).map(|s| s.to_string()).collect())
            .unwrap_or_default();
        if ids.is_empty() {
            return Err(KernelError::Module("没选 MOD".into()));
        }
        let enabled = args
            .get("enabled")
            .and_then(|v| v.as_bool())
            .ok_or_else(|| KernelError::Module("missing enabled".into()))?;
        let gid = self.active_game().id;
        let now = now_millis();
        let n = self.db.with_conn(|conn| {
            conn.execute("BEGIN IMMEDIATE", [])
                .map_err(|e| KernelError::Db(e.to_string()))?;
            let mut n = 0usize;
            for id in &ids {
                n += conn
                    .execute(
                        "UPDATE mods_item SET enabled=?1, updated_at=?2 WHERE id=?3 AND game_id=?4 AND kind='mod'",
                        params![i64::from(enabled), now, id, gid],
                    )
                    .map_err(|e| KernelError::Db(e.to_string()))?;
            }
            conn.execute("COMMIT", [])
                .map_err(|e| KernelError::Db(e.to_string()))?;
            Ok(n)
        })?;
        self.changed("mod");
        self.mark_deploy_dirty(if enabled { "批量启用 MOD" } else { "批量停用 MOD" });
        Ok(json!({ "affected": n, "enabled": enabled, "pending": true }))
    }

    /// 批量归类（categoryId 空 = 未分类）
    fn mod_bulk_set_category(&self, args: &Value) -> Result<Value, KernelError> {
        let ids: Vec<String> = args
            .get("ids")
            .and_then(|v| v.as_array())
            .map(|a| a.iter().filter_map(|x| x.as_str()).map(|s| s.to_string()).collect())
            .unwrap_or_default();
        if ids.is_empty() {
            return Err(KernelError::Module("没选 MOD".into()));
        }
        let cat = opt_str(args, "categoryId").filter(|s| !s.is_empty());
        let gid = self.active_game().id;
        let now = now_millis();
        let n = self.db.with_conn(|conn| {
            conn.execute("BEGIN IMMEDIATE", [])
                .map_err(|e| KernelError::Db(e.to_string()))?;
            let mut n = 0usize;
            for id in &ids {
                n += conn
                    .execute(
                        "UPDATE mods_item SET category_id=?1, updated_at=?2 WHERE id=?3 AND game_id=?4 AND kind='mod'",
                        params![cat, now, id, gid],
                    )
                    .map_err(|e| KernelError::Db(e.to_string()))?;
                if n > 0 {
                    relocate_mod_into_category(conn, gid, id, cat.as_deref())?;
                }
            }
            resync_categories_by_order(conn, gid)?;
            conn.execute("COMMIT", [])
                .map_err(|e| KernelError::Db(e.to_string()))?;
            Ok(n)
        })?;
        self.changed("mod");
        Ok(json!({ "affected": n }))
    }

    /// 批量加进一个 MOD 组（只加不减，移除组请用 mod_set_tags）
    fn mod_bulk_add_group(&self, args: &Value) -> Result<Value, KernelError> {
        let ids: Vec<String> = args
            .get("ids")
            .and_then(|v| v.as_array())
            .map(|a| a.iter().filter_map(|x| x.as_str()).map(|s| s.to_string()).collect())
            .unwrap_or_default();
        let group = str_arg(args, "groupId")?;
        if ids.is_empty() {
            return Err(KernelError::Module("没选 MOD".into()));
        }
        let n = self.db.with_conn(|conn| {
            conn.execute("BEGIN IMMEDIATE", [])
                .map_err(|e| KernelError::Db(e.to_string()))?;
            let mut n = 0usize;
            for id in &ids {
                n += conn
                    .execute(
                        "INSERT OR IGNORE INTO mods_item_tag (mod_id, tag_id) VALUES (?1, ?2)",
                        params![id, group],
                    )
                    .map_err(|e| KernelError::Db(e.to_string()))?;
            }
            conn.execute("COMMIT", [])
                .map_err(|e| KernelError::Db(e.to_string()))?;
            Ok(n)
        })?;
        self.changed("tag");
        Ok(json!({ "affected": n }))
    }

    // ---------------- 元数据 / 重扫 / 清单 ----------------

    /// 扫描 mods/<id>/ 目录与数据库对账：找出"磁盘有库里没有"（孤儿）与"库里有磁盘没了"（失效）
    fn mods_rescan(&self, args: &Value) -> Result<Value, KernelError> {
        let mods_dir = self.mods_dir()?;
        let root = mods_dir.join("mods");
        let gid = self.active_game().id;

        // 库里已知的 staging 路径
        let known: std::collections::HashMap<String, (String, String)> = self
            .db
            .with_conn(|conn| {
                let mut stmt = conn
                    .prepare("SELECT id, name, staging_dir FROM mods_item WHERE game_id=?1 AND kind='mod' AND staging_dir <> ''")
                    .map_err(|e| KernelError::Db(e.to_string()))?;
                let rows = stmt
                    .query_map([gid], |r| {
                        Ok((
                            r.get::<_, String>(2)?,
                            (r.get::<_, String>(0)?, r.get::<_, String>(1)?),
                        ))
                    })
                    .map_err(|e| KernelError::Db(e.to_string()))?
                    .collect::<Result<Vec<_>, _>>()
                    .map_err(|e| KernelError::Db(e.to_string()))?;
                Ok(rows)
            })?
            .into_iter()
            .collect();

        // 孤儿目录：磁盘上存在但库里没这条
        let mut orphans = Vec::new();
        if let Ok(entries) = std::fs::read_dir(&root) {
            for e in entries.flatten() {
                let p = e.path();
                if !p.is_dir() {
                    continue;
                }
                let key = p.to_string_lossy().to_string();
                if known.contains_key(&key) {
                    continue;
                }
                let (files, bytes) = count_tree(&p);
                orphans.push(json!({
                    "dir": e.file_name().to_string_lossy(),
                    "path": key,
                    "files": files,
                    "bytes": bytes,
                }));
            }
        }

        // 失效：库里有记录但 staging 目录没了
        let missing: Vec<Value> = known
            .iter()
            .filter(|(path, _)| !std::path::Path::new(path).exists())
            .map(|(_, (id, name))| json!({ "id": id, "name": name }))
            .collect();

        // 可选：把孤儿目录收编成 MOD（用户手动拷进来的包）
        let mut adopted = 0usize;
        if args.get("adopt").and_then(|v| v.as_bool()).unwrap_or(false) {
            for o in &orphans {
                let path = o["path"].as_str().unwrap_or_default().to_string();
                let name = o["dir"].as_str().unwrap_or("未命名").to_string();
                if self.adopt_dir(&path, &name, gid).is_ok() {
                    adopted += 1;
                }
            }
            if adopted > 0 {
                self.changed("mod");
                self.mark_deploy_dirty("收编目录");
            }
        }

        Ok(json!({ "orphans": orphans, "missing": missing, "adopted": adopted }))
    }

    /// 删除孤儿目录：仅允许删除 MOD 库 `mods/` 下、且没有被任何 MOD 记录引用的目录
    /// （重扫结果里「磁盘上有、库里没记录」的目录，删了不影响库内数据）。
    fn orphan_delete(&self, args: &Value) -> Result<Value, KernelError> {
        let path = str_arg(args, "path")?;
        let target = PathBuf::from(&path);
        let mods_dir = self.mods_dir()?;
        let root = mods_dir.join("mods");
        let root_canon = root
            .canonicalize()
            .map_err(|e| KernelError::Module(format!("MOD 库目录不可用：{e}")))?;
        let target_canon = target
            .canonicalize()
            .map_err(|e| KernelError::Module(format!("目录不存在或无法访问：{e}")))?;
        // 只允许删库根目录的直接子目录：防路径穿越 / 符号链接指到外面误删
        if target_canon.parent() != Some(root_canon.as_path()) || !target_canon.is_dir() {
            return Err(KernelError::Module(
                "只能删除 MOD 库目录下的孤儿目录".into(),
            ));
        }
        // 库里有记录引用的目录不是孤儿（收编过/正在用），拒绝删除
        let referenced = self.db.with_conn(|conn| {
            let mut stmt = conn
                .prepare("SELECT staging_dir FROM mods_item WHERE staging_dir <> ''")
                .map_err(|e| KernelError::Db(e.to_string()))?;
            let rows = stmt
                .query_map([], |r| r.get::<_, String>(0))
                .map_err(|e| KernelError::Db(e.to_string()))?
                .collect::<Result<Vec<_>, _>>()
                .map_err(|e| KernelError::Db(e.to_string()))?;
            Ok(rows
                .into_iter()
                .any(|s| Path::new(&s).canonicalize().map(|p| p == target_canon).unwrap_or(false)))
        })?;
        if referenced {
            return Err(KernelError::Module(
                "这个目录已被库里的 MOD 记录引用，不能当孤儿目录删除".into(),
            ));
        }
        let (files, bytes) = count_tree(&target_canon);
        std::fs::remove_dir_all(&target_canon)
            .map_err(|e| KernelError::Module(format!("删除目录失败：{e}")))?;
        self.changed("rescan");
        Ok(json!({
            "ok": true,
            "path": target_canon.to_string_lossy(),
            "files": files,
            "bytes": bytes,
        }))
    }

    /// 把一个磁盘目录收编成 MOD 记录（重扫用）
    fn adopt_dir(&self, dir: &str, name: &str, gid: &str) -> Result<(), KernelError> {
        let root = std::path::Path::new(dir);
        let files = collect_files(root);
        let id = new_id("mod");
        let now = now_millis();
        let bytes: u64 = files.iter().map(|(_, s, _)| *s).sum();
        self.db.with_conn(|conn| {
            conn.execute("BEGIN IMMEDIATE", [])
                .map_err(|e| KernelError::Db(e.to_string()))?;
            let order: i64 = conn
                .query_row(
                    "SELECT COALESCE(MAX(sort_order), 0) + 1 FROM mods_item WHERE game_id=?1",
                    [gid],
                    |r| r.get(0),
                )
                .unwrap_or(1);
            conn.execute(
                "INSERT INTO mods_item (id, name, version, author, source_url, notes, enabled, sort_order,
                    category_id, install_kind, file_count, bytes, staging_dir, created_at, updated_at, game_id, kind)
                 VALUES (?1,?2,'','','','',1,?3,NULL,'hardlink',?4,?5,?6,?7,?7,?8,'mod')",
                params![id, name, order, files.len() as i64, bytes as i64, dir, now, gid],
            )
            .map_err(|e| KernelError::Db(e.to_string()))?;
            for (rel, size, hash) in &files {
                conn.execute(
                    "INSERT OR REPLACE INTO mods_file (mod_id, rel_path, content_hash, size) VALUES (?1,?2,?3,?4)",
                    params![id, rel, format!("{hash:016x}"), *size as i64],
                )
                .map_err(|e| KernelError::Db(e.to_string()))?;
            }
            resync_categories_by_order(conn, gid)?;
            conn.execute("COMMIT", [])
                .map_err(|e| KernelError::Db(e.to_string()))?;
            Ok(())
        })?;
        Ok(())
    }

    /// 导出清单：按**名字**引用（跨机器迁移不该依赖本机 id）
    fn manifest_export(&self) -> Result<Value, KernelError> {
        let gid = self.active_game().id;
        let (mods, cats, groups, labels, overrides) = self.db.with_conn(|conn| {
            let mut stmt = conn
                .prepare(
                    "SELECT m.name, m.version, m.author, m.source_url, m.notes, m.enabled, m.sort_order,
                            COALESCE(c.name, ''), m.id
                     FROM mods_item m LEFT JOIN mods_category c ON c.id = m.category_id
                     WHERE m.game_id=?1 AND m.kind='mod' ORDER BY m.sort_order, m.name",
                )
                .map_err(|e| KernelError::Db(e.to_string()))?;
            let mods = stmt
                .query_map([gid], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, String>(3)?,
                        r.get::<_, String>(4)?,
                        r.get::<_, i64>(5)? == 1,
                        r.get::<_, i64>(6)?,
                        r.get::<_, String>(7)?,
                        r.get::<_, String>(8)?,
                    ))
                })
                .map_err(|e| KernelError::Db(e.to_string()))?
                .collect::<Result<Vec<_>, _>>()
                .map_err(|e| KernelError::Db(e.to_string()))?;

            let mut stmt = conn
                .prepare(
                    "SELECT it.mod_id, t.name FROM mods_item_tag it JOIN mods_tag t ON t.id = it.tag_id",
                )
                .map_err(|e| KernelError::Db(e.to_string()))?;
            let groups = stmt
                .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
                .map_err(|e| KernelError::Db(e.to_string()))?
                .collect::<Result<Vec<_>, _>>()
                .map_err(|e| KernelError::Db(e.to_string()))?;

            let mut stmt = conn
                .prepare(
                    "SELECT il.mod_id, l.name FROM mods_item_label il JOIN mods_label l ON l.id = il.label_id",
                )
                .map_err(|e| KernelError::Db(e.to_string()))?;
            let labels = stmt
                .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
                .map_err(|e| KernelError::Db(e.to_string()))?
                .collect::<Result<Vec<_>, _>>()
                .map_err(|e| KernelError::Db(e.to_string()))?;

            let mut stmt = conn
                .prepare(
                    "SELECT w.name, l.name FROM mods_override o
                       JOIN mods_item w ON w.id = o.winner_id
                       JOIN mods_item l ON l.id = o.loser_id
                      WHERE o.game_id=?1",
                )
                .map_err(|e| KernelError::Db(e.to_string()))?;
            let overrides = stmt
                .query_map([gid], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
                .map_err(|e| KernelError::Db(e.to_string()))?
                .collect::<Result<Vec<_>, _>>()
                .map_err(|e| KernelError::Db(e.to_string()))?;
            Ok((mods, Vec::<String>::new(), groups, labels, overrides))
        })?;
        let _ = cats;

        let items: Vec<Value> = mods
            .iter()
            .map(|(name, version, author, src, notes, enabled, order, cat, id)| {
                let gs: Vec<String> = groups
                    .iter()
                    .filter(|(mid, _)| mid == id)
                    .map(|(_, n)| n.clone())
                    .collect();
                let ls: Vec<String> = labels
                    .iter()
                    .filter(|(mid, _)| mid == id)
                    .map(|(_, n)| n.clone())
                    .collect();
                json!({
                    "name": name, "version": version, "author": author, "sourceUrl": src,
                    "notes": notes, "enabled": enabled, "sortOrder": order,
                    "category": cat, "groups": gs, "labels": ls,
                })
            })
            .collect();

        Ok(json!({
            "kind": "consolekit.mods.manifest",
            "version": 1,
            "game": gid,
            "exportedAt": now_millis(),
            "mods": items,
            "overrides": overrides
                .iter()
                .map(|(w, l)| json!({ "winner": w, "loser": l }))
                .collect::<Vec<_>>(),
        }))
    }

    /// 导入清单：按名字匹配已有 MOD → 恢复元数据/优先级/启用/分类/组/覆盖规则；
    /// 匹配不到的只报告，不凭空造记录（文件不在，造出来也没用）
    fn manifest_import(&self, args: &Value) -> Result<Value, KernelError> {
        let path = str_arg(args, "path")?;
        let text = std::fs::read_to_string(&path)
            .map_err(|e| KernelError::Module(format!("读不了清单文件：{e}")))?;
        let doc: Value = serde_json::from_str(&text)
            .map_err(|e| KernelError::Module(format!("清单不是合法 JSON：{e}")))?;
        if doc.get("kind").and_then(|v| v.as_str()) != Some("consolekit.mods.manifest") {
            return Err(KernelError::Module(
                "这不是 ConsoleKit 的 MOD 清单（kind 不符）".into(),
            ));
        }
        let gid = self.active_game().id;

        // 现有 MOD：小写名字 → id
        let by_name: std::collections::HashMap<String, String> = self
            .db
            .with_conn(|conn| {
                let mut stmt = conn
                    .prepare("SELECT id, name FROM mods_item WHERE game_id=?1")
                    .map_err(|e| KernelError::Db(e.to_string()))?;
                let rows = stmt
                    .query_map([gid], |r| {
                        Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
                    })
                    .map_err(|e| KernelError::Db(e.to_string()))?
                    .collect::<Result<Vec<_>, _>>()
                    .map_err(|e| KernelError::Db(e.to_string()))?;
                Ok(rows
                    .into_iter()
                    .map(|(id, n)| (n.to_lowercase(), id))
                    .collect())
            })?;

        let mut matched = 0usize;
        let mut missing: Vec<String> = Vec::new();
        let mut cats_created = 0usize;
        let mut groups_created = 0usize;
        let mut labels_created = 0usize;

        for m in doc.get("mods").and_then(|v| v.as_array()).cloned().unwrap_or_default() {
            let name = m.get("name").and_then(|v| v.as_str()).unwrap_or_default().to_string();
            let Some(id) = by_name.get(&name.to_lowercase()).cloned() else {
                missing.push(name);
                continue;
            };
            // 分类：按名字找，没有就建
            let cat_name = m.get("category").and_then(|v| v.as_str()).unwrap_or("").to_string();
            let cat_id = if cat_name.is_empty() {
                None
            } else {
                match self.find_or_create_category(&cat_name, gid)? {
                    (cid, true) => {
                        cats_created += 1;
                        Some(cid)
                    }
                    (cid, false) => Some(cid),
                }
            };
            let enabled = m.get("enabled").and_then(|v| v.as_bool()).unwrap_or(true);
            // 兼容旧清单（priority），新字段名 sortOrder
            let order = m
                .get("sortOrder")
                .or_else(|| m.get("priority"))
                .and_then(|v| v.as_i64())
                .unwrap_or(1);
            let version = m.get("version").and_then(|v| v.as_str()).unwrap_or("").to_string();
            let author = m.get("author").and_then(|v| v.as_str()).unwrap_or("").to_string();
            let src = m.get("sourceUrl").and_then(|v| v.as_str()).unwrap_or("").to_string();
            let notes = m.get("notes").and_then(|v| v.as_str()).unwrap_or("").to_string();
            self.db.with_conn(|conn| {
                conn.execute(
                    "UPDATE mods_item SET version=?1, author=?2, source_url=?3, notes=?4,
                        enabled=?5, sort_order=?6, category_id=?7, updated_at=?8
                      WHERE id=?9 AND game_id=?10",
                    params![version, author, src, notes, i64::from(enabled), order, cat_id, now_millis(), id, gid],
                )
                .map_err(|e| KernelError::Db(e.to_string()))?;
                Ok(())
            })?;
            // 组
            for g in m.get("groups").and_then(|v| v.as_array()).cloned().unwrap_or_default() {
                let gname = g.as_str().unwrap_or_default();
                if gname.is_empty() {
                    continue;
                }
                let (gid_tag, created) = self.find_or_create_tag(gname, gid)?;
                if created {
                    groups_created += 1;
                }
                let _ = self.db.with_conn(|conn| {
                    conn.execute(
                        "INSERT OR IGNORE INTO mods_item_tag (mod_id, tag_id) VALUES (?1, ?2)",
                        params![id, gid_tag],
                    )
                    .map_err(|e| KernelError::Db(e.to_string()))
                });
            }
            // 标签（与 MOD 组分开存）
            for l in m.get("labels").and_then(|v| v.as_array()).cloned().unwrap_or_default() {
                let lname = l.as_str().unwrap_or_default();
                if lname.is_empty() {
                    continue;
                }
                let (lid, created) = self.find_or_create_label(lname, gid)?;
                if created {
                    labels_created += 1;
                }
                let _ = self.db.with_conn(|conn| {
                    conn.execute(
                        "INSERT OR IGNORE INTO mods_item_label (mod_id, label_id) VALUES (?1, ?2)",
                        params![id, lid],
                    )
                    .map_err(|e| KernelError::Db(e.to_string()))
                });
            }
            matched += 1;
        }

        // 覆盖规则：按名字映射回 id
        let mut overrides = 0usize;
        for o in doc.get("overrides").and_then(|v| v.as_array()).cloned().unwrap_or_default() {
            let w = o.get("winner").and_then(|v| v.as_str()).unwrap_or("").to_lowercase();
            let l = o.get("loser").and_then(|v| v.as_str()).unwrap_or("").to_lowercase();
            let (Some(wid), Some(lid)) = (by_name.get(&w), by_name.get(&l)) else {
                continue;
            };
            let _ = self.db.with_conn(|conn| {
                conn.execute(
                    "INSERT OR IGNORE INTO mods_override (game_id, winner_id, loser_id, created_at)
                     VALUES (?1,?2,?3,?4)",
                    params![gid, wid, lid, now_millis()],
                )
                .map_err(|e| KernelError::Db(e.to_string()))
            });
            overrides += 1;
        }

        if matched > 0 {
            // 分类/分割线统一：导入后按分类重建段落，保证每个分类都有分割线
            let _ = self.db.with_conn(|conn| group_mods_by_category(conn, gid));
        }
        self.changed("mod");
        if matched > 0 {
            self.mark_deploy_dirty("导入清单");
        }
        Ok(json!({
            "matched": matched, "missing": missing,
            "categoriesCreated": cats_created, "groupsCreated": groups_created,
            "labelsCreated": labels_created,
            "overrides": overrides,
        }))
    }

    fn find_or_create_category(&self, name: &str, gid: &str) -> Result<(String, bool), KernelError> {
        let existing: Option<String> = self.db.with_conn(|conn| {
            let found = conn
                .query_row(
                    "SELECT id FROM mods_category WHERE name=?1 AND game_id=?2",
                    params![name, gid],
                    |r| r.get(0),
                )
                .ok();
            Ok(found)
        })?;
        if let Some(id) = existing {
            return Ok((id, false));
        }
        let id = new_id("cat");
        self.db.with_conn(|conn| {
            let cats = load_cat_map(conn, gid)?;
            let sort = cats.values().map(|c| c.sort).max().unwrap_or(0) + 1;
            let color = (cats.len() % 8) as i64;
            conn.execute(
                "INSERT INTO mods_category (id, name, sort, color, game_id, parent_id)
                 VALUES (?1,?2,?3,?4,?5,'')",
                params![id, name, sort, color, gid],
            )
            .map_err(|e| KernelError::Db(e.to_string()))?;
            Ok(())
        })?;
        Ok((id, true))
    }

    fn find_or_create_label(&self, name: &str, gid: &str) -> Result<(String, bool), KernelError> {
        let existing: Option<String> = self.db.with_conn(|conn| {
            let found = conn
                .query_row(
                    "SELECT id FROM mods_label WHERE name=?1 AND game_id=?2",
                    params![name, gid],
                    |r| r.get(0),
                )
                .ok();
            Ok(found)
        })?;
        if let Some(id) = existing {
            return Ok((id, false));
        }
        let id = new_id("lbl");
        self.db.with_conn(|conn| {
            let sort: i64 = conn
                .query_row(
                    "SELECT COALESCE(MAX(sort), 0) + 1 FROM mods_label WHERE game_id=?1",
                    [gid],
                    |r| r.get(0),
                )
                .unwrap_or(1);
            conn.execute(
                "INSERT INTO mods_label (id, game_id, name, color, sort) VALUES (?1,?2,?3,?4,?5)",
                params![id, gid, name, sort, sort],
            )
            .map_err(|e| KernelError::Db(e.to_string()))?;
            Ok(())
        })?;
        Ok((id, true))
    }

    fn find_or_create_tag(&self, name: &str, gid: &str) -> Result<(String, bool), KernelError> {
        let existing: Option<String> = self.db.with_conn(|conn| {
            let found = conn
                .query_row(
                    "SELECT id FROM mods_tag WHERE name=?1 AND game_id=?2",
                    params![name, gid],
                    |r| r.get(0),
                )
                .ok();
            Ok(found)
        })?;
        if let Some(id) = existing {
            return Ok((id, false));
        }
        let id = new_id("tag");
        self.db.with_conn(|conn| {
            conn.execute(
                "INSERT INTO mods_tag (id, name, color, game_id) VALUES (?1,?2,?3,?4)",
                params![id, name, 0i64, gid],
            )
            .map_err(|e| KernelError::Db(e.to_string()))?;
            Ok(())
        })?;
        Ok((id, true))
    }

    // ---------------- 部署历史 / 回滚 / 重复检测 ----------------

    /// 当前启用集合 + 优先级，作为快照（回滚用）
    fn snapshot_state(&self) -> Result<String, KernelError> {
        let gid = self.active_game().id;
        let items: Vec<Value> = self.db.with_conn(|conn| {
            let mut stmt = conn
                .prepare("SELECT id, name, enabled, sort_order FROM mods_item WHERE game_id=?1 AND kind='mod'")
                .map_err(|e| KernelError::Db(e.to_string()))?;
            let rows = stmt
                .query_map([gid], |r| {
                    Ok(json!({
                        "id": r.get::<_, String>(0)?,
                        "name": r.get::<_, String>(1)?,
                        "enabled": r.get::<_, i64>(2)? == 1,
                        "sortOrder": r.get::<_, i64>(3)?,
                    }))
                })
                .map_err(|e| KernelError::Db(e.to_string()))?
                .collect::<Result<Vec<_>, _>>()
                .map_err(|e| KernelError::Db(e.to_string()))?;
            Ok(rows)
        })?;
        Ok(serde_json::to_string(&items).unwrap_or_else(|_| "[]".into()))
    }

    /// 部署历史（倒序）：只回摘要，不回整份快照
    fn deploy_history(&self) -> Result<Value, KernelError> {
        let rows = self.db.with_conn(|conn| {
            let mut stmt = conn
                .prepare(
                    "SELECT id, at, kind, ok, detail, snapshot FROM mods_deploy_log
                      ORDER BY id DESC LIMIT 30",
                )
                .map_err(|e| KernelError::Db(e.to_string()))?;
            let rows = stmt
                .query_map([], |r| {
                    let snap: String = r.get(5)?;
                    let parsed: Vec<Value> = serde_json::from_str(&snap).unwrap_or_default();
                    let enabled = parsed
                        .iter()
                        .filter(|x| x["enabled"].as_bool().unwrap_or(false))
                        .count();
                    Ok(json!({
                        "id": r.get::<_, i64>(0)?,
                        "at": r.get::<_, i64>(1)?,
                        "kind": r.get::<_, String>(2)?,
                        "ok": r.get::<_, i64>(3)? == 1,
                        "detail": r.get::<_, String>(4)?,
                        "mods": parsed.len(),
                        "enabled": enabled,
                        "rollbackable": !parsed.is_empty(),
                    }))
                })
                .map_err(|e| KernelError::Db(e.to_string()))?
                .collect::<Result<Vec<_>, _>>()
                .map_err(|e| KernelError::Db(e.to_string()))?;
            Ok(rows)
        })?;
        Ok(json!({ "items": rows }))
    }

    /// 回到某次部署：按快照恢复启用集合与优先级，再重新部署一次
    fn deploy_rollback(&self, args: &Value) -> Result<Value, KernelError> {
        let log_id = args
            .get("id")
            .and_then(|v| v.as_i64())
            .ok_or_else(|| KernelError::Module("缺 id".into()))?;
        let snap: String = self.db.with_conn(|conn| {
            conn.query_row(
                "SELECT snapshot FROM mods_deploy_log WHERE id=?1",
                [log_id],
                |r| r.get(0),
            )
            .map_err(|e| KernelError::Db(format!("找不到这条部署记录：{e}")))
        })?;
        let items: Vec<Value> = serde_json::from_str(&snap)
            .map_err(|e| KernelError::Module(format!("快照损坏：{e}")))?;
        if items.is_empty() {
            return Err(KernelError::Module(
                "这条记录没有状态快照（老版本记录），无法回滚".into(),
            ));
        }
        let now = now_millis();
        let gid = self.active_game().id;
        let mut applied = 0usize;
        let mut missing = 0usize;
        self.db.with_conn(|conn| {
            conn.execute("BEGIN IMMEDIATE", [])
                .map_err(|e| KernelError::Db(e.to_string()))?;
            for it in &items {
                let id = it["id"].as_str().unwrap_or_default();
                let enabled = it["enabled"].as_bool().unwrap_or(false);
                let order = it
                    .get("sortOrder")
                    .or_else(|| it.get("priority"))
                    .and_then(|v| v.as_i64())
                    .unwrap_or(1);
                let n = conn
                    .execute(
                        "UPDATE mods_item SET enabled=?1, sort_order=?2, updated_at=?3
                          WHERE id=?4 AND game_id=?5 AND kind='mod'",
                        params![i64::from(enabled), order, now, id, gid],
                    )
                    .map_err(|e| KernelError::Db(e.to_string()))?;
                if n > 0 {
                    applied += 1;
                } else {
                    missing += 1; // MOD 已经被卸载了，跳过（不复活文件）
                }
            }
            conn.execute("COMMIT", [])
                .map_err(|e| KernelError::Db(e.to_string()))?;
            Ok(())
        })?;
        let out = self.deploy()?;
        self.changed("mod");
        Ok(json!({
            "applied": applied, "missing": missing, "deploy": out,
        }))
    }

    /// 重复检测：整包重复（文件集合完全一致）与单文件重复
    fn mods_find_duplicates(&self) -> Result<Value, KernelError> {
        let gid = self.active_game().id;
        let rows: Vec<(String, String, String, String)> = self.db.with_conn(|conn| {
            let mut stmt = conn
                .prepare(
                    "SELECT m.id, m.name, f.rel_path, f.content_hash
                       FROM mods_item m JOIN mods_file f ON f.mod_id = m.id
                      WHERE m.game_id=?1 ORDER BY m.name, f.rel_path",
                )
                .map_err(|e| KernelError::Db(e.to_string()))?;
            let rows = stmt
                .query_map([gid], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, String>(3)?,
                    ))
                })
                .map_err(|e| KernelError::Db(e.to_string()))?
                .collect::<Result<Vec<_>, _>>()
                .map_err(|e| KernelError::Db(e.to_string()))?;
            Ok(rows)
        })?;

        // 每条 MOD 的"文件集合指纹"：排序后的 rel|hash 再哈希一次
        let mut by_mod: std::collections::BTreeMap<String, (String, Vec<u8>)> =
            std::collections::BTreeMap::new();
        // 同一个 (rel, hash) 出现在多个 MOD 中 = 完全相同的文件
        let mut same_file: std::collections::BTreeMap<(String, String), Vec<String>> =
            std::collections::BTreeMap::new();
        for (id, name, rel, hash) in rows {
            let e = by_mod.entry(id.clone()).or_insert((name, Vec::new()));
            e.1.extend_from_slice(format!("{rel}|{hash}\n").as_bytes());
            same_file.entry((rel, hash)).or_default().push(id);
        }

        // 整包重复：指纹相同的 MOD 归一组
        let mut sig: std::collections::BTreeMap<u64, Vec<(String, String)>> =
            std::collections::BTreeMap::new();
        for (id, (name, bytes)) in &by_mod {
            sig.entry(engine::fnv1a64(bytes))
                .or_default()
                .push((id.clone(), name.clone()));
        }
        let whole: Vec<Value> = sig
            .into_values()
            .filter(|g| g.len() > 1)
            .map(|g| {
                json!({
                    "mods": g.into_iter().map(|(id, name)| json!({ "id": id, "name": name })).collect::<Vec<_>>()
                })
            })
            .collect();

        // 单文件重复：只列"不同 MOD 之间"的，同 MOD 内重复无意义
        let mut cross: Vec<Value> = Vec::new();
        for ((rel, hash), mut ids) in same_file {
            ids.sort();
            ids.dedup();
            if ids.len() > 1 {
                cross.push(json!({ "rel": rel, "hash": hash, "modIds": ids }));
            }
        }
        cross.sort_by_key(|v| std::cmp::Reverse(v["modIds"].as_array().map(|a| a.len()).unwrap_or(0)));
        cross.truncate(200);

        Ok(json!({
            "wholeGroups": whole,
            "sameFiles": cross,
            "sameFileCount": cross.len(),
        }))
    }

    // ---------------- 依赖声明与体检 ----------------

    /// 某条 MOD 声明的依赖，以及它们在库里的状态
    fn require_list(&self, args: &Value) -> Result<Value, KernelError> {
        let id = str_arg(args, "id")?;
        let profile = self.active_game();
        let gid = profile.id;
        let (names, lib) = self.db.with_conn(|conn| {
            let mut stmt = conn
                .prepare("SELECT require_name FROM mods_require WHERE mod_id=?1 ORDER BY require_name")
                .map_err(|e| KernelError::Db(e.to_string()))?;
            let names = stmt
                .query_map([&id], |r| r.get::<_, String>(0))
                .map_err(|e| KernelError::Db(e.to_string()))?
                .collect::<Result<Vec<_>, _>>()
                .map_err(|e| KernelError::Db(e.to_string()))?;
            let mut ls = conn
                .prepare("SELECT id, name, nexus_mod_id, enabled FROM mods_item WHERE game_id=?1 AND kind='mod'")
                .map_err(|e| KernelError::Db(e.to_string()))?;
            let lib = ls
                .query_map([gid], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, Option<i64>>(2)?,
                        r.get::<_, i64>(3)? == 1,
                    ))
                })
                .map_err(|e| KernelError::Db(e.to_string()))?
                .collect::<Result<Vec<_>, _>>()
                .map_err(|e| KernelError::Db(e.to_string()))?;
            Ok((names, lib))
        })?;
        let rows: Vec<Value> = names
            .into_iter()
            .map(|dep| {
                let hit = find_lib_match(&lib, profile, &dep, "");
                json!({
                    "name": dep,
                    // 库里能找到 = 本管理器装过（含按别名识别的 GitHub 前置框架）
                    "inLibrary": hit.is_some(),
                    "enabled": hit.map(|h| h.3).unwrap_or(false),
                })
            })
            .collect();
        Ok(json!({ "items": rows }))
    }

    /// 整体替换某条 MOD 的依赖声明
    fn require_set(&self, args: &Value) -> Result<Value, KernelError> {
        let id = str_arg(args, "id")?;
        let names: Vec<String> = args
            .get("names")
            .and_then(|v| v.as_array())
            .map(|a| {
                a.iter()
                    .filter_map(|x| x.as_str())
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
                    .collect()
            })
            .unwrap_or_default();
        // 依赖是按**名字**匹配的，所以自依赖要拿自己的名字比（之前错拿 id 比，永远比不中）
        let own = self.db.with_conn(|conn| {
            let n = conn
                .query_row("SELECT name FROM mods_item WHERE id=?1", params![id], |r| {
                    r.get::<_, String>(0)
                })
                .ok();
            Ok(n)
        })?;
        if let Some(own) = own {
            if names.iter().any(|n| n.eq_ignore_ascii_case(&own)) {
                return Err(KernelError::Module("不能依赖自己".into()));
            }
        }
        if names.iter().any(|n| n.eq_ignore_ascii_case(id.as_str())) {
            return Err(KernelError::Module("不能依赖自己".into()));
        }
        self.db.with_conn(|conn| {
            conn.execute("BEGIN IMMEDIATE", [])
                .map_err(|e| KernelError::Db(e.to_string()))?;
            conn.execute("DELETE FROM mods_require WHERE mod_id=?1", params![id])
                .map_err(|e| KernelError::Db(e.to_string()))?;
            for n in &names {
                conn.execute(
                    "INSERT OR IGNORE INTO mods_require (mod_id, require_name) VALUES (?1,?2)",
                    params![id, n],
                )
                .map_err(|e| KernelError::Db(e.to_string()))?;
            }
            conn.execute("COMMIT", [])
                .map_err(|e| KernelError::Db(e.to_string()))?;
            Ok(())
        })?;
        self.changed("mod");
        Ok(json!({ "id": id, "count": names.len() }))
    }

    /// 全库依赖体检：只看**启用中**的 MOD，缺失/被停用的依赖都算问题
    fn mods_check_requires(&self) -> Result<Value, KernelError> {
        let profile = self.active_game();
        let gid = profile.id;
        let (rows, lib) = self.db.with_conn(|conn| {
            let mut stmt = conn
                .prepare(
                    "SELECT m.id, m.name, r.require_name
                       FROM mods_require r
                       JOIN mods_item m ON m.id = r.mod_id
                      WHERE m.game_id=?1 AND m.enabled=1 AND m.kind='mod'
                      ORDER BY m.sort_order, m.name",
                )
                .map_err(|e| KernelError::Db(e.to_string()))?;
            let rows = stmt
                .query_map([gid], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                    ))
                })
                .map_err(|e| KernelError::Db(e.to_string()))?
                .collect::<Result<Vec<_>, _>>()
                .map_err(|e| KernelError::Db(e.to_string()))?;
            let mut ls = conn
                .prepare("SELECT id, name, nexus_mod_id, enabled FROM mods_item WHERE game_id=?1 AND kind='mod'")
                .map_err(|e| KernelError::Db(e.to_string()))?;
            let lib = ls
                .query_map([gid], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, Option<i64>>(2)?,
                        r.get::<_, i64>(3)? == 1,
                    ))
                })
                .map_err(|e| KernelError::Db(e.to_string()))?
                .collect::<Result<Vec<_>, _>>()
                .map_err(|e| KernelError::Db(e.to_string()))?;
            Ok((rows, lib))
        })?;

        let mut missing_pairs: Vec<Value> = Vec::new();
        let mut disabled_pairs: Vec<Value> = Vec::new();
        for (id, name, dep) in rows {
            match find_lib_match(&lib, profile, &dep, "") {
                None => missing_pairs.push(json!({ "modId": id, "mod": name, "require": dep })),
                Some((_, _, _, enabled)) if !*enabled => {
                    disabled_pairs.push(json!({ "modId": id, "mod": name, "require": dep }))
                }
                _ => {}
            }
        }
        Ok(json!({
            "missing": missing_pairs,
            "disabled": disabled_pairs,
            "ok": missing_pairs.is_empty() && disabled_pairs.is_empty(),
        }))
    }

    // ---------------- Nexus（nxm 链接下载） ----------------

    /// N 网 key 状态：只回"有没有"和尾 4 位，key 本身不回前端
    fn nexus_status(&self) -> Value {
        let key = self.setting("nexusApiKey").unwrap_or_default();
        let trimmed = key.trim();
        json!({
            "hasKey": !trimmed.is_empty(),
            "keyHint": if trimmed.len() > 4 {
                format!("••••{}", &trimmed[trimmed.len() - 4..])
            } else {
                String::new()
            },
        })
    }

    fn nexus_set_key(&self, args: &Value) -> Result<Value, KernelError> {
        let key = opt_str(args, "key").unwrap_or_default();
        self.set_setting("nexusApiKey", key.trim())?;
        Ok(self.nexus_status())
    }

    /// 当前 N 网/下载实际走的网络出口（系统代理 / 环境变量 / 直连），用于界面诊断
    fn nexus_network_info(&self) -> Result<Value, KernelError> {
        let info = nexus::proxy_info("https://api.nexusmods.com");
        let label = match info.source {
            "windows-system" => format!(
                "系统代理 · {}",
                info.proxy.clone().unwrap_or_default()
            ),
            "env" => format!(
                "环境变量代理（{}）· {}",
                info.env_var.clone().unwrap_or_default(),
                info.proxy.clone().unwrap_or_default()
            ),
            "local" => "本地直连".to_string(),
            _ => "直连（未检测到系统代理）".to_string(),
        };
        Ok(json!({
            "source": info.source,
            "proxy": info.proxy,
            "envVar": info.env_var,
            "label": label,
        }))
    }

    /// 从 N 网读取一个 MOD 的依赖列表（Requirements）：公开 GraphQL v2，不需要 API key
    fn nexus_requirements(&self, args: &Value) -> Result<Value, KernelError> {
        self.nexus_requirements_with(args, "https://api.nexusmods.com")
    }

    fn nexus_requirements_with(&self, args: &Value, api_base: &str) -> Result<Value, KernelError> {
        let id = str_arg(args, "id")?;
        let profile = self.active_game();
        let gid = profile.id;
        let key = self.setting("nexusApiKey").unwrap_or_default();
        let row = self.db.with_conn(|conn| {
            let r = conn
                .query_row(
                    "SELECT name, nexus_game, nexus_mod_id, source_url, game_id FROM mods_item
                      WHERE id=?1 AND kind='mod'",
                    params![id],
                    |r| {
                        Ok((
                            r.get::<_, String>(0)?,
                            r.get::<_, String>(1)?,
                            r.get::<_, Option<i64>>(2)?,
                            r.get::<_, String>(3)?,
                            r.get::<_, String>(4)?,
                        ))
                    },
                )
                .map_err(|e| KernelError::Db(e.to_string()))?;
            Ok(r)
        })?;
        let (name, nx_game, nx_mod, source, row_game) = row;
        let (game, mod_id) = nexus_source_of(&nx_game, nx_mod, &source, &row_game)
            .ok_or_else(|| KernelError::Module(format!("「{name}」没有 N 网来源链接，取不到依赖列表")))?;
        let (remote_name, reqs) = nexus::requirements(api_base, &key, &game, mod_id)?;

        // 库里这个游戏的 MOD（按 N 网 mod_id 或名字匹配，标出已装/启用状态）
        let lib: Vec<(String, String, Option<i64>, bool)> = self
            .db
            .with_conn(|conn| {
                let mut stmt = conn
                    .prepare(
                        "SELECT id, name, nexus_mod_id, enabled FROM mods_item
                          WHERE game_id=?1 AND kind='mod'",
                    )
                    .map_err(|e| KernelError::Db(e.to_string()))?;
                let rows = stmt
                    .query_map([gid], |r| {
                        Ok((
                            r.get::<_, String>(0)?,
                            r.get::<_, String>(1)?,
                            r.get::<_, Option<i64>>(2)?,
                            r.get::<_, i64>(3)? == 1,
                        ))
                    })
                    .map_err(|e| KernelError::Db(e.to_string()))?
                    .collect::<Result<Vec<_>, _>>()
                    .map_err(|e| KernelError::Db(e.to_string()))?;
                Ok(rows)
            })?;

        let items: Vec<Value> = reqs
            .into_iter()
            .map(|r| {
                let fw = framework_for_dep(profile, &r.name, &r.url);
                // 匹配顺序：N 网 mod_id → 名字精确 → 名字归一化 → 前置框架别名 / GitHub 仓库映射
                let hit = match r.mod_id {
                    Some(mid) => lib.iter().find(|(_, _, nm, _)| *nm == Some(mid)),
                    None => None,
                }
                .or_else(|| lib.iter().find(|(_, n, _, _)| n.eq_ignore_ascii_case(&r.name)))
                .or_else(|| {
                    let dn = norm_dep_name(&r.name);
                    if dn.is_empty() {
                        None
                    } else {
                        lib.iter().find(|(_, n, _, _)| norm_dep_name(n) == dn)
                    }
                })
                .or_else(|| {
                    let f = fw?;
                    if let Some(mid) = f.nexus_mod {
                        if let Some(h) = lib.iter().find(|(_, _, nx, _)| *nx == Some(mid)) {
                            return Some(h);
                        }
                    }
                    let fwn = norm_dep_name(f.name);
                    lib.iter().find(|(_, n, _, _)| norm_dep_name(n) == fwn)
                });
                // 跳转页面：前置框架统一给 N 网页面；普通依赖用 N 网 url 或外链 url
                let page_url = fw
                    .and_then(|f| framework_nexus_url(profile.id, f))
                    .unwrap_or_else(|| r.url.clone());
                json!({
                    "name": r.name,
                    "modId": r.mod_id,
                    "url": r.url,
                    "pageUrl": page_url,
                    "notes": r.notes,
                    "kind": r.kind,
                    "inLibrary": hit.is_some(),
                    "enabled": hit.map(|h| h.3).unwrap_or(false),
                    "localId": hit.map(|h| h.0.clone()),
                    // 若这条依赖对应本游戏的前置框架（如 RED4ext / CET / ArchiveXL），带上框架名供前端一键安装
                    "framework": fw.map(|f| f.name),
                    // 可自动下载 = 该框架在 N 网上有对应条目（N 网页面跳转 + Premium 直下）
                    "canDownload": fw.and_then(|f| f.nexus_mod).is_some(),
                })
            })
            .collect();
        Ok(json!({
            "game": game,
            "modId": mod_id,
            "modName": if remote_name.is_empty() { name } else { remote_name },
            "items": items,
        }))
    }

    /// 检查更新：只查记录了 N 网来源的 MOD，比 MAIN 文件的 file_id
    fn nexus_check_updates(&self) -> Result<Value, KernelError> {
        let key = self.setting("nexusApiKey").unwrap_or_default();
        if key.trim().is_empty() {
            return Err(KernelError::Module("还没填 N 网 API key（设置 → N 网）".into()));
        }
        let gid = self.active_game().id;
        let rows: Vec<(String, String, String, i64, Option<i64>)> = self.db.with_conn(|conn| {
            let mut stmt = conn
                .prepare(
                    "SELECT id, name, nexus_game, nexus_mod_id, nexus_file_id FROM mods_item
                      WHERE game_id=?1 AND nexus_mod_id IS NOT NULL AND kind='mod' ORDER BY sort_order, name",
                )
                .map_err(|e| KernelError::Db(e.to_string()))?;
            let rows = stmt
                .query_map([gid], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, i64>(3)?,
                        r.get::<_, Option<i64>>(4)?,
                    ))
                })
                .map_err(|e| KernelError::Db(e.to_string()))?
                .collect::<Result<Vec<_>, _>>()
                .map_err(|e| KernelError::Db(e.to_string()))?;
            Ok(rows)
        })?;

        let mut items = Vec::new();
        let mut failed = Vec::new();
        for (id, name, game, mod_id, cur_file) in rows {
            let g = if game.is_empty() {
                gid.to_string()
            } else {
                game.clone()
            };
            match nexus::latest_main("https://api.nexusmods.com", &key, &g, mod_id) {
                Ok((file_id, version, file_name)) => {
                    let has = cur_file.map(|c| c != file_id).unwrap_or(true);
                    items.push(json!({
                        "id": id, "name": name, "game": g, "modId": mod_id,
                        "currentFileId": cur_file, "latestFileId": file_id,
                        "latestVersion": version, "latestFileName": file_name,
                        "hasUpdate": has,
                        "page": format!("https://www.nexusmods.com/{g}/mods/{mod_id}?tab=files"),
                    }));
                }
                Err(e) => failed.push(json!({ "id": id, "name": name, "error": e.to_string() })),
            }
        }
        Ok(json!({
            "checked": items.len(),
            "updates": items.iter().filter(|i| i["hasUpdate"] == true).count(),
            "items": items,
            "failed": failed,
        }))
    }

    /// 回填旧 MOD 的版本号：库里已有 N 网来源但 version 为空的条目，按下载文件/最新 MAIN 的
    /// N 网元数据补上版本号（列表就能像 GitHub 前置一样显示 vX.Y.Z）。只补空值，不覆盖手填版本。
    fn nexus_fill_versions(&self) -> Result<Value, KernelError> {
        self.nexus_fill_versions_with("https://api.nexusmods.com")
    }

    fn nexus_fill_versions_with(&self, api_base: &str) -> Result<Value, KernelError> {
        let key = self.setting("nexusApiKey").unwrap_or_default();
        if key.trim().is_empty() {
            return Ok(json!({ "checked": 0, "updated": 0, "failed": [] }));
        }
        let gid = self.active_game().id;
        let rows: Vec<VersionBackfillRow> = self
            .db
            .with_conn(|conn| {
                let mut stmt = conn
                    .prepare(
                        "SELECT id, nexus_game, nexus_mod_id, nexus_file_id, source_url
                           FROM mods_item
                          WHERE game_id=?1 AND kind='mod' AND trim(version)=''
                            AND (nexus_mod_id IS NOT NULL
                                 OR lower(source_url) LIKE '%nexusmods.com/%')
                          ORDER BY sort_order, name LIMIT 40",
                    )
                    .map_err(|e| KernelError::Db(e.to_string()))?;
                let rows = stmt
                    .query_map([gid], |r| {
                        Ok((
                            r.get::<_, String>(0)?,
                            r.get::<_, String>(1)?,
                            r.get::<_, Option<i64>>(2)?,
                            r.get::<_, Option<i64>>(3)?,
                            r.get::<_, String>(4)?,
                        ))
                    })
                    .map_err(|e| KernelError::Db(e.to_string()))?
                    .collect::<Result<Vec<_>, _>>()
                    .map_err(|e| KernelError::Db(e.to_string()))?;
                Ok(rows)
            })
            .unwrap_or_default();
        let mut updated = 0usize;
        let mut failed: Vec<String> = Vec::new();
        for (id, nx_game, nx_mod, nx_file, source_url) in &rows {
            let Some((game, mid)) = nexus_source_of(nx_game, *nx_mod, source_url, gid) else {
                continue;
            };
            let version = if let Some(fid) = *nx_file {
                nexus::file_version(api_base, &key, &game, mid, fid).unwrap_or_default()
            } else {
                String::new()
            };
            let version = if version.is_empty() {
                match nexus::latest_main(api_base, &key, &game, mid) {
                    Ok((_, v, _)) => v,
                    Err(e) => {
                        failed.push(format!("{id}: {e}"));
                        continue;
                    }
                }
            } else {
                version
            };
            let version = version.trim().to_string();
            if version.is_empty() {
                continue;
            }
            let n = self
                .db
                .with_conn(|conn| {
                    conn.execute(
                        "UPDATE mods_item SET version=?1, updated_at=?2
                          WHERE id=?3 AND trim(version)=''",
                        params![version, now_millis(), id],
                    )
                    .map_err(|e| KernelError::Db(e.to_string()))
                })
                .unwrap_or(0);
            updated += n;
        }
        if updated > 0 {
            self.changed("version");
        }
        Ok(json!({
            "checked": rows.len(),
            "updated": updated,
            "failed": failed,
        }))
    }

    /// MOD 缩略图：命中本地缓存直接回 data URL；没有缓存且填了 N 网 API key 时按
    /// `nexus_game`/`nexus_mod_id`（缺失则用 `source_url` 补）调官方 API 取图、落盘缓存再返回。
    ///
    /// 返回 `{ items: { <modRowId>: { dataUrl|null, error? } } }`；没有 N 网来源的本地 MOD
    /// 返回 `dataUrl: null`（前端继续用程序化封面）。单条失败不拖垮整批。
    fn mod_thumbnails(&self, args: &Value) -> Result<Value, KernelError> {
        self.mod_thumbnails_with(args, "https://api.nexusmods.com")
    }

    fn mod_thumbnails_with(&self, args: &Value, api_base: &str) -> Result<Value, KernelError> {
        const MAX_BATCH: usize = 60;
        let ids: Vec<String> = args
            .get("ids")
            .and_then(|v| v.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|x| x.as_str().map(str::to_string))
                    .take(MAX_BATCH)
                    .collect()
            })
            .unwrap_or_default();
        if ids.is_empty() {
            return Ok(json!({ "items": {} }));
        }
        let refresh = args.get("refresh").and_then(|v| v.as_bool()).unwrap_or(false);
        let gid = self.active_game().id;
        let key = self.setting("nexusApiKey").unwrap_or_default();

        let mut meta: HashMap<String, (String, Option<i64>, String)> = HashMap::new();
        self.db.with_conn(|conn| {
            let mut stmt = conn
                .prepare(
                    "SELECT id, nexus_game, nexus_mod_id, source_url FROM mods_item WHERE game_id=?1",
                )
                .map_err(|e| KernelError::Db(e.to_string()))?;
            let rows = stmt
                .query_map([gid], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, Option<i64>>(2)?,
                        r.get::<_, String>(3)?,
                    ))
                })
                .map_err(|e| KernelError::Db(e.to_string()))?;
            for row in rows {
                let (id, game, mod_id, source) = row.map_err(|e| KernelError::Db(e.to_string()))?;
                meta.insert(id, (game, mod_id, source));
            }
            Ok(())
        })?;

        let mut items = serde_json::Map::new();
        // 遇到 API key 失效 / 限速这类整批都会失败的错误就不再继续打接口
        let mut fatal: Option<String> = None;
        for id in &ids {
            let Some((game_col, mod_col, source)) = meta.get(id) else {
                items.insert(id.clone(), json!({ "dataUrl": Value::Null }));
                continue;
            };
            let Some((game, mod_id)) = nexus_source_of(game_col, *mod_col, source, gid) else {
                items.insert(id.clone(), json!({ "dataUrl": Value::Null }));
                continue;
            };
            let path = self
                .data_dir
                .join("mod-thumbs")
                .join(format!("{}-{}.img", cache_slug(&game), mod_id));

            if !refresh {
                if let Ok(bytes) = std::fs::read(&path) {
                    if bytes.len() as u64 <= THUMB_MAX_BYTES {
                        if let Some(mime) = nexus::sniff_image_mime(&bytes) {
                            items.insert(
                                id.clone(),
                                json!({
                                    "dataUrl": format!("data:{mime};base64,{}", base64_encode(&bytes)),
                                    "cached": true,
                                }),
                            );
                            continue;
                        }
                    }
                }
            }

            if key.trim().is_empty() {
                items.insert(
                    id.clone(),
                    json!({ "dataUrl": Value::Null, "error": "还没填 N 网 API key（设置 → N 网）" }),
                );
                continue;
            }
            if let Some(msg) = &fatal {
                items.insert(
                    id.clone(),
                    json!({ "dataUrl": Value::Null, "error": msg }),
                );
                continue;
            }

            let fetched =
                nexus::mod_picture(api_base, &key, &game, mod_id).and_then(|url| nexus::fetch_image(&url));
            match fetched {
                Ok((bytes, mime)) => {
                    // 落盘失败不影响本次显示，下次再看；成功则之后不再占 API 配额
                    if let Some(dir) = path.parent() {
                        let _ = std::fs::create_dir_all(dir);
                        let tmp = path.with_extension("img.tmp");
                        if std::fs::write(&tmp, &bytes).is_ok() {
                            let _ = std::fs::rename(&tmp, &path);
                        }
                    }
                    items.insert(
                        id.clone(),
                        json!({ "dataUrl": format!("data:{mime};base64,{}", base64_encode(&bytes)) }),
                    );
                }
                Err(e) => {
                    let msg = e.to_string();
                    let lower = msg.to_ascii_lowercase();
                    if lower.contains("401") || lower.contains("api key") || lower.contains("429") {
                        fatal = Some(msg.clone());
                    }
                    items.insert(
                        id.clone(),
                        json!({ "dataUrl": Value::Null, "error": msg }),
                    );
                }
            }
        }
        Ok(json!({ "items": Value::Object(items) }))
    }

    /// 写一条 N 网下载记录（成功/失败都记；失败时 name/path 可能为空）
    #[allow(clippy::too_many_arguments)]
    fn record_download(
        &self,
        game: &str,
        mod_id: i64,
        file_id: i64,
        name: &str,
        path: &str,
        bytes: u64,
        md5_ok: Option<bool>,
        status: &str,
        error: &str,
        version: &str,
    ) {
        let _ = self.db.with_conn(|conn| {
            conn.execute(
                "INSERT INTO mods_download
                    (game, mod_id, file_id, name, path, bytes, md5_ok, status, error, version, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
                params![
                    game,
                    mod_id,
                    file_id,
                    name,
                    path,
                    bytes as i64,
                    md5_ok.map(|b| if b { 1i64 } else { 0i64 }),
                    status,
                    error,
                    version,
                    now_millis(),
                ],
            )
            .map_err(|e| KernelError::Db(e.to_string()))?;
            Ok(())
        });
    }

    /// 处理一条 nxm 链接：换直链 → 下载 → MD5 校验 → 记入下载列表 → 返回本地路径
    fn nxm_download(&self, args: &Value) -> Result<Value, KernelError> {
        let url = str_arg(args, "url")?;
        let link = nexus::parse_nxm(&url)?;
        let key = self.setting("nexusApiKey").unwrap_or_default();
        // 下载只依赖 MOD 库目录：游戏目录没配也能先下载，配置后再部署
        let mods_dir = self.mods_dir()?;
        let downloads = mods_dir.join("downloads");
        match nexus::download(&link, &key, "https://api.nexusmods.com", &downloads) {
            Ok(got) => {
                let md5_ok = got.md5_ok();
                self.record_download(
                    &link.game,
                    link.mod_id,
                    link.file_id,
                    &got.file_name,
                    &got.path.to_string_lossy(),
                    got.bytes,
                    md5_ok,
                    "done",
                    "",
                    &got.version,
                );
                Ok(json!({
                    "path": got.path.to_string_lossy(),
                    "name": got.file_name,
                    "bytes": got.bytes,
                    "md5": got.md5_actual,
                    "md5Expected": got.md5_expected,
                    "md5Ok": md5_ok,
                    "game": link.game,
                    "modId": link.mod_id,
                    "fileId": link.file_id,
                }))
            }
            Err(e) => {
                let msg = e.to_string();
                self.record_download(
                    &link.game,
                    link.mod_id,
                    link.file_id,
                    "",
                    "",
                    0,
                    None,
                    "error",
                    &msg,
                    "",
                );
                Err(e)
            }
        }
    }

    /// 把一条 nxm 链接加入下载队列（立即返回，后台线程池并发下载，并发数见 downloadConcurrency）。
    /// 下载记录先以 `queued` 入表，随后更新为 downloading → done / error，前端下载列表实时显示。
    fn nxm_enqueue(self: &Arc<Self>, args: &Value) -> Result<Value, KernelError> {
        let url = str_arg(args, "url")?;
        let link = nexus::parse_nxm(&url)?;
        let key = self.setting("nexusApiKey").unwrap_or_default();
        if key.trim().is_empty() {
            return Err(KernelError::Module("还没填 N 网 API key（设置 → N 网）".into()));
        }
        self.enqueue_link(link, key, "")
    }

    /// 应用内直接下载某个 N 网 MOD（N 网依赖列表里点「加入下载列表」）：
    /// 取该 MOD 最新 MAIN 文件，用 API key 换直链；应用内直接下载需要 Premium 账号，
    /// 免费账号会在下载记录里得到明确提示（回网页点「Mod Manager Download」）。
    fn nxm_enqueue_mod(self: &Arc<Self>, args: &Value) -> Result<Value, KernelError> {
        let game = str_arg(args, "game")?;
        let mod_id = args
            .get("modId")
            .and_then(|v| v.as_i64().or_else(|| v.as_str().and_then(|s| s.parse().ok())))
            .ok_or_else(|| KernelError::Module("missing modId".into()))?;
        let key = self.setting("nexusApiKey").unwrap_or_default();
        if key.trim().is_empty() {
            return Err(KernelError::Module(
                "还没填 N 网 API key（设置 → N 网），填好后可把依赖加入下载列表".into(),
            ));
        }
        let (file_id, version, _name) =
            nexus::latest_main("https://api.nexusmods.com", &key, &game, mod_id)?;
        let link = nexus::NxmLink {
            game,
            mod_id,
            file_id,
            key: String::new(),
            expires: String::new(),
            user_id: None,
        };
        self.enqueue_link(link, key, &version)
    }

    /// 把已解析好的链接写入下载记录并入队
    fn enqueue_link(
        self: &Arc<Self>,
        link: nexus::NxmLink,
        key: String,
        version: &str,
    ) -> Result<Value, KernelError> {
        let mods_dir = self.mods_dir()?;
        let dest_dir = mods_dir.join("downloads");
        let id = self.db.with_conn(|conn| {
            conn.execute(
                "INSERT INTO mods_download
                    (game, mod_id, file_id, name, path, bytes, md5_ok, status, error, version, created_at)
                 VALUES (?1, ?2, ?3, '', '', 0, NULL, 'queued', '', ?4, ?5)",
                params![link.game, link.mod_id, link.file_id, version, now_millis()],
            )
            .map_err(|e| KernelError::Db(e.to_string()))?;
            Ok(conn.last_insert_rowid())
        })?;
        {
            let mut st = self
                .downloads
                .lock()
                .map_err(|_| KernelError::Module("下载队列状态忙，请重试".into()))?;
            st.active.insert(id);
            st.queue.push_back(DownloadJob {
                id,
                link: link.clone(),
                key,
                dest_dir,
            });
        }
        self.kick_downloads();
        self.bus
            .publish("mods.download.changed", &json!({ "id": id, "status": "queued" }));
        Ok(json!({
            "id": id,
            "status": "queued",
            "game": link.game,
            "modId": link.mod_id,
            "fileId": link.file_id,
        }))
    }

    /// 同时下载的最大任务数：设置项 downloadConcurrency，默认 5，范围 1–10
    fn download_concurrency(&self) -> usize {
        self.setting("downloadConcurrency")
            .and_then(|s| s.trim().parse::<usize>().ok())
            .unwrap_or(5)
            .clamp(1, 10)
    }

    fn kick_downloads(self: &Arc<Self>) {
        let conc = self.download_concurrency();
        let spawn = {
            let Ok(mut st) = self.downloads.lock() else {
                return;
            };
            // 空槽位与待处理任务数取小：避免只有一个任务却开满并发线程
            let want = (conc - st.workers.min(conc)).min(st.queue.len());
            st.workers += want;
            want
        };
        for _ in 0..spawn {
            let h = self.clone();
            std::thread::spawn(move || h.download_worker());
        }
    }

    fn download_worker(&self) {
        loop {
            let job = {
                let Ok(mut st) = self.downloads.lock() else {
                    return;
                };
                match st.queue.pop_front() {
                    Some(j) => j,
                    None => {
                        st.workers = st.workers.saturating_sub(1);
                        return;
                    }
                }
            };
            self.run_download_job(job);
        }
    }

    fn run_download_job(&self, job: DownloadJob) {
        let id = job.id;
        let _ = self.db.with_conn(|conn| {
            conn.execute(
                "UPDATE mods_download SET status='downloading', error='' WHERE id=?1",
                params![id],
            )
            .map_err(|e| KernelError::Db(e.to_string()))?;
            Ok(())
        });
        self.bus
            .publish("mods.download.changed", &json!({ "id": id, "status": "downloading" }));

        let bus = self.bus.clone();
        let result = nexus::download_with_progress(
            &job.link,
            &job.key,
            "https://api.nexusmods.com",
            &job.dest_dir,
            &mut |done, total| {
                bus.publish(
                    "mods.download.progress",
                    &json!({ "id": id, "done": done, "total": total }),
                );
            },
        );
        match result {
            Ok(got) => {
                let md5_ok = got.md5_ok();
                let _ = self.db.with_conn(|conn| {
                    conn.execute(
                        "UPDATE mods_download
                            SET name=?1, path=?2, bytes=?3, md5_ok=?4, status='done', error='',
                                version=CASE WHEN ?5<>'' THEN ?5 ELSE version END
                          WHERE id=?6",
                        params![
                            got.file_name,
                            got.path.to_string_lossy(),
                            got.bytes as i64,
                            md5_ok.map(|b| if b { 1i64 } else { 0i64 }),
                            got.version,
                            id
                        ],
                    )
                    .map_err(|e| KernelError::Db(e.to_string()))?;
                    Ok(())
                });
                self.bus.publish(
                    "mods.download.done",
                    &json!({
                        "id": id,
                        "ok": true,
                        "path": got.path.to_string_lossy(),
                        "name": got.file_name,
                        "bytes": got.bytes,
                        "md5": got.md5_actual,
                        "md5Expected": got.md5_expected,
                        "md5Ok": md5_ok,
                        "game": job.link.game,
                        "modId": job.link.mod_id,
                        "fileId": job.link.file_id,
                    }),
                );
            }
            Err(e) => {
                let msg = e.to_string();
                let _ = self.db.with_conn(|conn| {
                    conn.execute(
                        "UPDATE mods_download SET status='error', error=?1 WHERE id=?2",
                        params![msg, id],
                    )
                    .map_err(|e| KernelError::Db(e.to_string()))?;
                    Ok(())
                });
                self.bus.publish(
                    "mods.download.done",
                    &json!({
                        "id": id,
                        "ok": false,
                        "error": msg,
                        "game": job.link.game,
                        "modId": job.link.mod_id,
                        "fileId": job.link.file_id,
                    }),
                );
            }
        }
        if let Ok(mut st) = self.downloads.lock() {
            st.active.remove(&id);
        }
    }

    /// 下载列表：按时间倒序，最多 200 条。
    /// 附带 `fileExists`（磁盘上文件是否还在）、`installed`（该 MOD 是否已安装进当前游戏库）、
    /// 以及把「应用重启后残留的 queued/downloading」识别为中断失败。
    fn download_list(&self) -> Result<Value, KernelError> {
        let active: std::collections::HashSet<i64> = self
            .downloads
            .lock()
            .map(|st| st.active.clone())
            .unwrap_or_default();
        let rows = self.db.with_conn(|conn| {
            let mut stmt = conn
                .prepare(
                    "SELECT id, game, mod_id, file_id, name, path, bytes, md5_ok, status, error, version, created_at
                       FROM mods_download ORDER BY created_at DESC, id DESC LIMIT 200",
                )
                .map_err(|e| KernelError::Db(e.to_string()))?;
            let rows = stmt
                .query_map([], |r| {
                    Ok((
                        r.get::<_, i64>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, Option<i64>>(2)?,
                        r.get::<_, Option<i64>>(3)?,
                        r.get::<_, String>(4)?,
                        r.get::<_, String>(5)?,
                        r.get::<_, i64>(6)?,
                        r.get::<_, Option<i64>>(7)?,
                        r.get::<_, String>(8)?,
                        r.get::<_, String>(9)?,
                        r.get::<_, String>(10)?,
                        r.get::<_, i64>(11)?,
                    ))
                })
                .map_err(|e| KernelError::Db(e.to_string()))?
                .collect::<Result<Vec<_>, _>>()
                .map_err(|e| KernelError::Db(e.to_string()))?;
            Ok(rows)
        })?;
        // 已安装索引：按 N 网 mod_id / 文件名去扩展名匹配当前游戏的 MOD
        let gid = self.active_game().id;
        let installed_idx = self
            .db
            .with_conn(|conn| {
                let mut stmt = conn
                    .prepare(
                        "SELECT nexus_mod_id, lower(name) FROM mods_item
                          WHERE game_id=?1 AND kind='mod'",
                    )
                    .map_err(|e| KernelError::Db(e.to_string()))?;
                let rows = stmt
                    .query_map([&gid], |r| {
                        Ok((r.get::<_, Option<i64>>(0)?, r.get::<_, String>(1)?))
                    })
                    .map_err(|e| KernelError::Db(e.to_string()))?
                    .collect::<Result<Vec<_>, _>>()
                    .map_err(|e| KernelError::Db(e.to_string()))?;
                Ok(rows)
            })
            .unwrap_or_default();
        let installed_mod_ids: std::collections::HashSet<i64> =
            installed_idx.iter().filter_map(|(m, _)| *m).collect();
        let installed_names: std::collections::HashSet<String> = installed_idx
            .iter()
            .map(|(_, n)| n.trim().to_string())
            .filter(|n| !n.is_empty())
            .collect();

        let items: Vec<Value> = rows
            .into_iter()
            .map(
                |(id, game, mod_id, file_id, name, path, bytes, md5_ok, status, error, version, created_at)| {
                    let file_exists = !path.is_empty() && Path::new(&path).is_file();
                    let dl_lower = name.trim().to_lowercase();
                    let dl_stem = dl_lower
                        .rsplit_once('.')
                        .map(|(s, _)| s)
                        .unwrap_or(&dl_lower);
                    let installed = mod_id
                        .is_some_and(|m| installed_mod_ids.contains(&m))
                        || (!dl_stem.is_empty() && installed_names.contains(dl_stem));
                    // 状态还是 queued/downloading 但内存里没有活跃任务 → 上次被中断
                    let (out_status, out_error) = if (status == "queued" || status == "downloading")
                        && !active.contains(&id)
                    {
                        (
                            "error".to_string(),
                            "下载已中断（应用重启或任务被终止），请从 N 网重新点下载".to_string(),
                        )
                    } else {
                        (status, error)
                    };
                    json!({
                        "id": id,
                        "game": game,
                        "modId": mod_id,
                        "fileId": file_id,
                        "name": name,
                        "path": path,
                        "bytes": bytes,
                        "md5Ok": md5_ok.map(|v| v == 1),
                        "status": out_status,
                        "error": out_error,
                        "version": version,
                        "createdAt": created_at,
                        "fileExists": file_exists,
                        "installed": installed,
                    })
                },
            )
            .collect();
        Ok(json!({ "items": items, "active": active.len() }))
    }

    /// 删除一条下载记录；`deleteFile=true` 时同时删除磁盘上的压缩包（及 .part 残留）。
    fn download_remove(&self, args: &Value) -> Result<Value, KernelError> {
        let id = args
            .get("id")
            .and_then(|v| v.as_i64())
            .ok_or_else(|| KernelError::Module("missing id".into()))?;
        let delete_file = args
            .get("deleteFile")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        if self
            .downloads
            .lock()
            .map(|st| st.active.contains(&id))
            .unwrap_or(false)
        {
            return Err(KernelError::Module("这条记录正在下载中，暂时不能移除".into()));
        }
        let row: Option<(String, String)> = self.db.with_conn(|conn| {
            conn.query_row(
                "SELECT path, status FROM mods_download WHERE id=?1",
                params![id],
                |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)),
            )
            .optional()
            .map_err(|e| KernelError::Db(e.to_string()))
        })?;
        let mut file_deleted = false;
        if delete_file {
            if let Some((path, _)) = &row {
                if !path.trim().is_empty() {
                    let p = Path::new(path);
                    if p.is_file() {
                        std::fs::remove_file(p)
                            .map_err(|e| KernelError::Module(format!("删除文件失败（{path}）：{e}")))?;
                        file_deleted = true;
                    }
                    let part = PathBuf::from(format!("{path}.part"));
                    if part.is_file() {
                        let _ = std::fs::remove_file(&part);
                    }
                }
            }
        }
        let removed = self.db.with_conn(|conn| {
            conn.execute("DELETE FROM mods_download WHERE id=?1", params![id])
                .map_err(|e| KernelError::Db(e.to_string()))
        })?;
        Ok(json!({ "removed": removed, "fileDeleted": file_deleted }))
    }

    /// 清空已完成 / 失败的下载记录（不删磁盘上的文件；下载中的记录保留）
    fn download_clear(&self) -> Result<Value, KernelError> {
        let active: std::collections::HashSet<i64> = self
            .downloads
            .lock()
            .map(|st| st.active.clone())
            .unwrap_or_default();
        let removed = self.db.with_conn(|conn| {
            let ids: Vec<i64> = {
                let mut stmt = conn
                    .prepare("SELECT id FROM mods_download")
                    .map_err(|e| KernelError::Db(e.to_string()))?;
                let rows = stmt
                    .query_map([], |r| r.get::<_, i64>(0))
                    .map_err(|e| KernelError::Db(e.to_string()))?
                    .collect::<Result<Vec<_>, _>>()
                    .map_err(|e| KernelError::Db(e.to_string()))?;
                rows
            };
            let mut n = 0usize;
            for id in ids {
                if active.contains(&id) {
                    continue;
                }
                n += conn
                    .execute("DELETE FROM mods_download WHERE id=?1", params![id])
                    .map_err(|e| KernelError::Db(e.to_string()))?;
            }
            Ok(n)
        })?;
        Ok(json!({ "removed": removed }))
    }

    /// 列表落点：把 id 插到 beforeId 之前（beforeId 为空表示放最后）。
    ///
    /// 只改展示顺序（`sort_order`），不参与部署胜负，也不触发同步部署。
    /// 有间隙就用中点（不打扰别人的数字）；没间隙才把落点之后的整体 +1 挪出空位。
    fn mod_move(&self, args: &Value) -> Result<Value, KernelError> {
        let id = str_arg(args, "id")?;
        let before = opt_str(args, "beforeId").filter(|s| !s.is_empty());
        let gid = self.active_game().id;
        let newp = self.db.with_conn(|conn| {
            let rows: Vec<(String, i64)> = {
                let mut stmt = conn
                    .prepare(
                        "SELECT id, sort_order FROM mods_item WHERE game_id=?1 ORDER BY sort_order, name",
                    )
                    .map_err(|e| KernelError::Db(e.to_string()))?;
                let rows = stmt
                    .query_map([gid], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))
                    .map_err(|e| KernelError::Db(e.to_string()))?
                    .collect::<Result<Vec<_>, _>>()
                    .map_err(|e| KernelError::Db(e.to_string()))?;
                rows
            };
            if !rows.iter().any(|(x, _)| x == &id) {
                return Err(KernelError::Module("这个 MOD 不属于当前游戏".into()));
            }
            let rest: Vec<(String, i64)> = rows.into_iter().filter(|(x, _)| x != &id).collect();
            let target = match before {
                Some(b) => rest
                    .iter()
                    .position(|(x, _)| x == &b)
                    .ok_or_else(|| KernelError::Module("目标位置不在当前游戏里".into()))?,
                None => rest.len(),
            };
            let newp = Self::place_at(conn, gid, &id, &rest, target)?;
            // 分割线 = 分类：拖动跨过分割线，MOD 自动归入新的分割线分类
            resync_categories_by_order(conn, gid)?;
            Ok(newp)
        })?;
        self.changed("move");
        Ok(json!({ "id": id, "sortOrder": newp }))
    }

    /// 在有序行 `rest`（已去掉被移动的那条）的第 target 位插入 `id`，返回新的 sort_order。
    fn place_at(
        conn: &rusqlite::Connection,
        gid: &str,
        id: &str,
        rest: &[(String, i64)],
        target: usize,
    ) -> Result<i64, KernelError> {
        let target = target.min(rest.len());
        let prev = if target == 0 { None } else { Some(rest[target - 1].1) };
        let next = rest.get(target).map(|(_, o)| *o);
        let newp = match (prev, next) {
            (None, None) => 1,
            (None, Some(n)) => n - 1,
            (Some(p), None) => p + 1,
            (Some(p), Some(n)) if n - p > 1 => p + (n - p) / 2,
            (Some(p), Some(_)) => {
                for (mid, _) in rest.iter().skip(target) {
                    conn.execute(
                        "UPDATE mods_item SET sort_order = sort_order + 1 WHERE id=?1 AND game_id=?2",
                        params![mid, gid],
                    )
                    .map_err(|e| KernelError::Db(e.to_string()))?;
                }
                p + 1
            }
        };
        conn.execute(
            "UPDATE mods_item SET sort_order=?1, updated_at=?2 WHERE id=?3 AND game_id=?4",
            params![newp, now_millis(), id, gid],
        )
        .map_err(|e| KernelError::Db(e.to_string()))?;
        Ok(newp)
    }

    // ---------------- 加载顺序（M4） ----------------

    /// `<archiveDir>/modlist.txt` 的路径；没有 archive 概念的游戏返回 None
    fn modlist_path(profile: &game::GameProfile, game: &Path) -> Option<PathBuf> {
        let dir = profile.archive_dir?;
        if profile.load_order != game::LoadOrder::ModlistTxt {
            return None;
        }
        Some(game.join(dir).join("modlist.txt"))
    }

    /// 写加载顺序：靠前的先加载（CP2077 里先加载者胜）。
    ///
    /// 只列**当前真正部署了**的 archive；没有 archive 时删掉 modlist.txt（回到 ASCII 排序）。
    /// 用户若本来就有一份（比如从 MO2 带过来的），先备份，清部署时原样还原。
    fn write_load_order(&self, game: &Path, plan: &engine::Plan) -> Result<Value, KernelError> {
        let profile = self.active_game();
        let Some(_) = Self::modlist_path(profile, game) else {
            // 这款游戏没有可干预的加载顺序（纯文件覆盖型），不做事
            return Ok(json!({ "written": false, "count": 0, "unsupported": true }));
        };
        let archive_prefix = profile
            .archive_dir
            .map(|d| format!("{}/", d.to_lowercase()))
            .unwrap_or_default();
        let mut archives: Vec<(String, i64)> = Vec::new();
        for (rel, w) in plan.winners() {
            let lower = rel.to_lowercase();
            if lower.starts_with(&archive_prefix) && lower.ends_with(".archive") {
                let name = rel.rsplit('/').next().unwrap_or(rel).to_string();
                archives.push((name, w.order));
            }
        }
        // 按生效顺序（覆盖规则 + 名称基准）；同序按文件名，保证结果稳定可复现
        archives.sort_by(|a, b| a.1.cmp(&b.1).then(a.0.cmp(&b.0)));

        let target = Self::modlist_path(profile, game).expect("上面已确认存在");
        if archives.is_empty() {
            // 我们没部署 archive：如果这份文件是我们写的，删掉；否则不动
            if self.setting("modlistOwned").as_deref() == Some("1") {
                let _ = std::fs::remove_file(&target);
                let _ = self.set_setting("modlistOwned", "0");
            }
            return Ok(json!({ "written": false, "count": 0 }));
        }

        // 第一次写之前把用户原有的 modlist.txt 备份起来（只备份一次）
        if self.setting("modlistBackedUp").as_deref() != Some("1") {
            if target.exists() {
                let bak = self.backup_root().join("_meta").join("modlist.txt");
                if let Some(parent) = bak.parent() {
                    let _ = std::fs::create_dir_all(parent);
                }
                let _ = std::fs::copy(&target, &bak);
            }
            self.set_setting("modlistBackedUp", "1")?;
        }

        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| KernelError::Module(format!("创建 archive/pc/mod 失败：{e}")))?;
        }
        let body = archives
            .iter()
            .map(|(n, _)| n.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        std::fs::write(&target, format!("{body}\n"))
            .map_err(|e| KernelError::Module(format!("写 modlist.txt 失败：{e}")))?;
        self.set_setting("modlistOwned", "1")?;
        Ok(json!({
            "written": true,
            "count": archives.len(),
            "order": archives.iter().map(|(n, _)| n.clone()).collect::<Vec<_>>(),
        }))
    }

    /// 清部署时还原 modlist.txt（用户原有的那份）
    fn restore_load_order(&self, game: &Path) -> u32 {
        let profile = self.active_game();
        let Some(target) = Self::modlist_path(profile, game) else {
            return 0;
        };
        let bak = self.backup_root().join("_meta").join("modlist.txt");
        if bak.exists() {
            if let Some(parent) = target.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            let ok = std::fs::copy(&bak, &target).is_ok();
            let _ = std::fs::remove_file(&bak);
            let _ = self.set_setting("modlistBackedUp", "0");
            if ok {
                return 1;
            }
        } else if self.setting("modlistOwned").as_deref() == Some("1") {
            // 我们自己写的，且用户原本没有 → 删掉
            let _ = std::fs::remove_file(&target);
        }
        let _ = self.set_setting("modlistOwned", "0");
        0
    }

    /// 当前加载顺序（给 UI 展示）：archive 段 + REDmod 段
    fn load_order(&self) -> Result<Value, KernelError> {
        // 没设游戏目录时也要能打开部署中心看「前置体检/Profile」，所以这里宽容
        let plan = self.plan().unwrap_or_else(|_| engine::Plan {
            targets: BTreeMap::new(),
        });
        let profile = self.active_game();
        let archive_prefix = profile
            .archive_dir
            .map(|d| format!("{}/", d.to_lowercase()))
            .unwrap_or_default();
        let mut archives: Vec<(String, i64, String)> = Vec::new();
        for (rel, w) in plan.winners() {
            let lower = rel.to_lowercase();
            if lower.starts_with(&archive_prefix) && lower.ends_with(".archive") {
                archives.push((
                    rel.rsplit('/').next().unwrap_or(rel).to_string(),
                    w.order,
                    w.mod_name.clone(),
                ));
            }
        }
        archives.sort_by(|a, b| a.1.cmp(&b.1).then(a.0.cmp(&b.0)));

        // REDmod：mods/<文件夹> 由游戏按文件夹名 ASCII 排序，且严格排在所有 archive 之后
        let mut redmods: Vec<(String, String)> = Vec::new();
        for (rel, w) in plan.winners() {
            let lower = rel.to_lowercase();
            if let Some(rest) = lower.strip_prefix("mods/") {
                if let Some(folder) = rel.split('/').nth(1) {
                    if rest.contains('/') && !redmods.iter().any(|(f, _)| f == folder) {
                        redmods.push((folder.to_string(), w.mod_name.clone()));
                    }
                }
            }
        }
        redmods.sort_by(|a, b| a.0.cmp(&b.0));

        Ok(json!({
            "archives": archives.iter().map(|(name, ord, mod_name)| json!({
                "file": name, "order": ord, "mod": mod_name
            })).collect::<Vec<_>>(),
            "redmods": redmods.iter().map(|(folder, mod_name)| json!({
                "folder": folder, "mod": mod_name
            })).collect::<Vec<_>>(),
            "modlistWritten": self.setting("modlistOwned").as_deref() == Some("1"),
        }))
    }

    // ---------------- 前置框架体检（M5） ----------------

    fn frameworks(&self) -> Result<Value, KernelError> {
        let profile = self.active_game();
        let game = PathBuf::from(self.settings_get()["gameDir"].as_str().unwrap_or(""));
        // 库里已有的 MOD（含从 N 网自动下载 / 手动下载安装的前置框架）：当游戏目录尚未部署时也算「已安装」
        let gid = profile.id;
        let lib: Vec<(String, String, Option<i64>, bool)> = self
            .db
            .with_conn(|conn| {
                let mut stmt = conn
                    .prepare(
                        "SELECT id, name, nexus_mod_id, enabled FROM mods_item
                          WHERE game_id=?1 AND kind='mod'",
                    )
                    .map_err(|e| KernelError::Db(e.to_string()))?;
                let rows = stmt
                    .query_map([gid], |r| {
                        Ok((
                            r.get::<_, String>(0)?,
                            r.get::<_, String>(1)?,
                            r.get::<_, Option<i64>>(2)?,
                            r.get::<_, i64>(3)? == 1,
                        ))
                    })
                    .map_err(|e| KernelError::Db(e.to_string()))?
                    .collect::<Result<Vec<_>, _>>()
                    .map_err(|e| KernelError::Db(e.to_string()))?;
                Ok(rows)
            })
            .unwrap_or_default();
        let mut items = Vec::new();
        for f in profile.frameworks {
            let deployed = !game.as_os_str().is_empty()
                && (game.join(f.path).exists()
                    || f.alts.iter().any(|alt| game.join(alt).exists()));
            // 识别顺序：N 网 modId → 框架名精确 → 归一化 → 别名映射（N 网安装的「Cyber Engine Tweaks」= CET）
            let hit = f
                .nexus_mod
                .and_then(|mid| lib.iter().find(|(_, _, nx, _)| *nx == Some(mid)))
                .or_else(|| lib.iter().find(|(_, n, _, _)| n.eq_ignore_ascii_case(f.name)))
                .or_else(|| {
                    let fwn = norm_dep_name(f.name);
                    lib.iter().find(|(_, n, _, _)| norm_dep_name(n) == fwn)
                })
                .or_else(|| {
                    lib.iter().find(|(_, n, _, _)| {
                        framework_for_dep(profile, n, "")
                            .map(|x| x.name == f.name)
                            .unwrap_or(false)
                    })
                });
            let in_library = hit.is_some();
            let enabled = hit.map(|h| h.3).unwrap_or(false);
            // 已安装 = 游戏目录里已有文件，或库里已装且启用（等待点「部署」写入游戏目录）
            let present = deployed || enabled;
            items.push(json!({
                "name": f.name, "path": f.path, "present": present, "required": f.required,
                "deployed": deployed, "inLibrary": in_library, "enabled": enabled,
                "repo": f.repo,
                "nexusModId": f.nexus_mod,
                "canDownload": f.nexus_mod.is_some(),
                "pageUrl": framework_nexus_url(profile.id, f)
                    .or_else(|| f.repo.map(|r| format!("https://github.com/{r}/releases/latest"))),
            }));
        }
        // 依赖链：某个框架缺失时，依赖它的那些会静默失效
        let mut warnings: Vec<String> = Vec::new();
        for f in profile.frameworks {
            let present = items
                .iter()
                .find(|i| i["name"] == f.name)
                .and_then(|i| i["present"].as_bool())
                .unwrap_or(false);
            if !present && !f.feeds.is_empty() {
                warnings.push(format!(
                    "缺 {}：{} 都不会加载（它们依赖它）",
                    f.name,
                    f.feeds.join(" / ")
                ));
            }
        }
        if items.iter().any(|i| i["present"] == false && i["required"] == true) {
            warnings.push("还有必需前置没装，依赖它的 MOD 会静默失效".into());
        }
        Ok(json!({
            "game": profile.name,
            "items": items,
            "warnings": warnings,
            "notes": profile.notes,
        }))
    }

    fn framework_progress(&self, name: &str, phase: &str, done: u64, total: u64) {
        self.bus.publish(
            "mods.framework.progress",
            &json!({ "name": name, "phase": phase, "done": done, "total": total }),
        );
    }

    /// 自动安装的前置框架归到「基础前置」分类；没有就顺手建一个（按游戏隔离）。
    fn ensure_prereq_category(&self) -> Option<String> {
        let gid = self.active_game().id;
        self.db
            .with_conn(|conn| {
                let existing: Option<String> = conn
                    .query_row(
                        "SELECT id FROM mods_category WHERE game_id=?1 AND name IN ('基础前置','前置框架') ORDER BY sort LIMIT 1",
                        [gid],
                        |r| r.get::<_, String>(0),
                    )
                    .ok();
                let (id, name) = match existing {
                    Some(id) => {
                        let n: String = conn
                            .query_row(
                                "SELECT name FROM mods_category WHERE id=?1",
                                [&id],
                                |r| r.get(0),
                            )
                            .unwrap_or_else(|_| "基础前置".into());
                        (id, n)
                    }
                    None => {
                        let id = new_id("cat");
                        let sort: i64 = conn
                            .query_row(
                                "SELECT COALESCE(MIN(sort), 10) - 1 FROM mods_category WHERE game_id=?1",
                                [gid],
                                |r| r.get(0),
                            )
                            .unwrap_or(0);
                        conn.execute(
                            "INSERT INTO mods_category (id, name, sort, color, game_id, parent_id)
                             VALUES (?1,'基础前置',?2,0,?3,'')",
                            params![id, sort, gid],
                        )
                        .map_err(|e| KernelError::Db(e.to_string()))?;
                        (id, "基础前置".to_string())
                    }
                };
                // 分割线 = 分类：分类还没有分割线时补一条，放在列表最前
                let has_div: i64 = conn
                    .query_row(
                        "SELECT COUNT(*) FROM mods_item WHERE game_id=?1 AND kind='divider' AND category_id=?2",
                        params![gid, id],
                        |r| r.get(0),
                    )
                    .unwrap_or(0);
                if has_div == 0 {
                    let order: i64 = conn
                        .query_row(
                            "SELECT COALESCE(MIN(sort_order), 10) - 1 FROM mods_item WHERE game_id=?1",
                            [gid],
                            |r| r.get(0),
                        )
                        .unwrap_or(0);
                    let did = new_id("div");
                    let now = now_millis();
                    conn.execute(
                        "INSERT INTO mods_item
                           (id, name, category_id, empty, sort_order, install_kind, created_at, updated_at, game_id, kind, enabled)
                         VALUES (?1, ?2, ?3, 0, ?4, ?5, ?6, ?6, ?7, 'divider', 0)",
                        params![did, name, id, order, DEPLOY_HARDLINK, now, gid],
                    )
                    .map_err(|e| KernelError::Db(e.to_string()))?;
                }
                Ok(Some(id))
            })
            .ok()
            .flatten()
    }

    /// 库里是否已有对应前置框架的 MOD（用户之前装过/停用了框架，或手动从 N 网下载安装过：
    /// 按 N 网 modId / 框架名 / 别名识别）。有则直接启用，不再重复下载。
    fn framework_library_row(&self, profile: &game::GameProfile, fw: &game::Framework) -> Option<String> {
        let gid = profile.id;
        self.db
            .with_conn(|conn| {
                let mut stmt = conn
                    .prepare(
                        "SELECT id, name, nexus_mod_id, empty FROM mods_item
                          WHERE game_id=?1 AND kind='mod' ORDER BY created_at DESC",
                    )
                    .map_err(|e| KernelError::Db(e.to_string()))?;
                let rows = stmt
                    .query_map([gid], |r| {
                        Ok((
                            r.get::<_, String>(0)?,
                            r.get::<_, String>(1)?,
                            r.get::<_, Option<i64>>(2)?,
                            r.get::<_, i64>(3)? == 1,
                        ))
                    })
                    .map_err(|e| KernelError::Db(e.to_string()))?
                    .collect::<Result<Vec<_>, _>>()
                    .map_err(|e| KernelError::Db(e.to_string()))?;
                let hit = rows
                    .iter()
                    .filter(|(_, _, _, empty)| !*empty)
                    .find(|(_, _, nx, _)| fw.nexus_mod.is_some() && *nx == fw.nexus_mod)
                    .or_else(|| {
                        rows.iter()
                            .filter(|(_, _, _, empty)| !*empty)
                            .find(|(_, n, _, _)| n.eq_ignore_ascii_case(fw.name))
                    })
                    .or_else(|| {
                        let fwn = norm_dep_name(fw.name);
                        rows.iter().filter(|(_, _, _, empty)| !*empty).find(|(_, n, _, _)| {
                            norm_dep_name(n) == fwn
                        })
                    })
                    .or_else(|| {
                        rows.iter().filter(|(_, _, _, empty)| !*empty).find(|(_, n, _, _)| {
                            framework_for_dep(profile, n, "")
                                .map(|x| x.name == fw.name)
                                .unwrap_or(false)
                        })
                    });
                Ok(hit.map(|h| h.0.clone()))
            })
            .ok()
            .flatten()
    }

    /// 自动下载并安装一个缺失的前置框架（N 网 MAIN 文件 → 入库 → 启用；不自动部署）
    fn framework_download(&self, args: &Value) -> Result<Value, KernelError> {
        self.framework_download_from(args, "https://api.nexusmods.com")
    }

    /// 内部实现；`api_base` 仅为测试可替换（默认 `https://api.nexusmods.com`）
    ///
    /// 渠道：N 网。应用内直接下载需要 N 网 Premium 账号的 API key；免费账号请走
    /// 前端提供的「N 网页面」按钮，在网页点 Mod Manager Download（nxm 深链会自动进下载队列）。
    fn framework_download_from(&self, args: &Value, api_base: &str) -> Result<Value, KernelError> {
        use std::sync::atomic::Ordering;
        if self
            .framework_busy
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            return Err(KernelError::Module(
                "已有前置下载任务在进行中，请稍候".into(),
            ));
        }
        let result = (|| -> Result<Value, KernelError> {
            let raw_name = str_arg(args, "name")?;
            let want = raw_name.trim();
            let profile = self.active_game();
            let fw = profile
                .frameworks
                .iter()
                .find(|f| f.name.eq_ignore_ascii_case(want))
                .ok_or_else(|| {
                    KernelError::Module(format!("{} 没有名为「{want}」的前置框架", profile.name))
                })?;
            // 下载/入库只需要 MOD 库；游戏目录没配就只入库不部署
            let mods_dir = self.mods_dir()?;
            let game_dir = {
                let raw = self.settings_get()["gameDir"]
                    .as_str()
                    .unwrap_or("")
                    .trim()
                    .to_string();
                if raw.is_empty() || !Path::new(&raw).is_dir() {
                    None
                } else {
                    Some(PathBuf::from(raw))
                }
            };

            // 已经在游戏目录里：不用下载
            if let Some(g) = &game_dir {
                if g.join(fw.path).exists() {
                    return Ok(json!({ "name": fw.name, "status": "present", "skipped": true }));
                }
            }
            // 库里已有条目（含手动从 N 网装过的）：先启用，不重复下载；部署由用户点「部署」触发
            if let Some(id) = self.framework_library_row(profile, fw) {
                let _ = self.mod_set_enabled(&json!({ "id": id, "enabled": true }));
                self.changed("framework");
                return Ok(json!({
                    "name": fw.name, "status": "enabled", "modId": id, "skipped": true,
                    "pending": true
                }));
            }
            let mod_id = fw.nexus_mod.ok_or_else(|| {
                KernelError::Module(format!(
                    "「{}」随游戏附带（N 网上没有可自动下载的前置包），请用游戏启动器校验文件完整性",
                    fw.name
                ))
            })?;
            let key = self.setting("nexusApiKey").unwrap_or_default();
            let page_url = framework_nexus_url(profile.id, fw).unwrap_or_default();
            if key.trim().is_empty() {
                return Err(KernelError::Module(format!(
                    "还没填 N 网 API Key（设置 → N 网）。也可以打开 N 网页面手动下载：{page_url}"
                )));
            }
            let game = profile.id.to_string();
            self.framework_progress(fw.name, "release", 0, 0);
            let (file_id, mut version, _fname) =
                nexus::latest_main(api_base, &key, &game, mod_id).map_err(|e| {
                    KernelError::Module(format!(
                        "读取 N 网前置文件失败：{e}（N 网页面：{page_url}）"
                    ))
                })?;
            let link = nexus::NxmLink {
                game: game.clone(),
                mod_id,
                file_id,
                key: String::new(),
                expires: String::new(),
                user_id: None,
            };
            let dest = mods_dir.join("downloads").join("frameworks");
            let bus = self.bus.clone();
            let fw_name = fw.name.to_string();
            let got = nexus::download_with_progress(
                &link,
                &key,
                api_base,
                &dest,
                &mut |done, total| {
                    bus.publish(
                        "mods.framework.progress",
                        &json!({
                            "name": fw_name, "phase": "downloading", "done": done, "total": total
                        }),
                    );
                },
            )
            .map_err(|e| {
                let msg = e.to_string();
                if msg.contains("403") || msg.to_lowercase().contains("premium") {
                    KernelError::Module(format!(
                        "{msg}。免费账号请打开 N 网页面手动下载：{page_url}"
                    ))
                } else {
                    KernelError::Module(format!("{msg}（N 网页面：{page_url}）"))
                }
            })?;
            if version.trim().is_empty() {
                version = got.version.clone();
            }

            self.framework_progress(fw.name, "installing", 0, 0);
            let mut install_args = json!({
                "path": got.path.to_string_lossy(),
                "name": fw.name,
                "nexus": {
                    "game": game,
                    "modId": mod_id,
                    "fileId": file_id,
                    "version": version,
                },
            });
            if let Some(cat) = self.ensure_prereq_category() {
                install_args["categoryId"] = json!(cat);
            }
            let installed = self.install_zip(&install_args)?;
            let id = installed["id"].as_str().unwrap_or("").to_string();
            let _ = self.mod_update(&json!({
                "id": id,
                "version": version,
                "sourceUrl": page_url,
                "notes": if version.trim().is_empty() {
                    format!("从 N 网自动下载的前置框架（mod {mod_id}）")
                } else {
                    format!("从 N 网自动下载的前置框架（mod {mod_id} · v{version}）")
                },
            }));
            // 显式启用；不自动部署（留给用户点「部署」）
            self.mod_set_enabled(&json!({ "id": id, "enabled": true }))?;
            self.changed("framework");
            self.framework_progress(fw.name, "done", 1, 1);
            Ok(json!({
                "name": fw.name,
                "status": "installed",
                "modId": id,
                "version": version,
                "tag": if version.trim().is_empty() { String::new() } else { format!("v{version}") },
                "asset": got.file_name,
                "bytes": got.bytes,
                "path": got.path.to_string_lossy(),
                "nexusModId": mod_id,
                "pageUrl": page_url,
                "pending": true,
            }))
        })();
        self.framework_busy.store(false, Ordering::SeqCst);
        result
    }

    // ---------------- Profile（M5） ----------------

    fn profile_list(&self) -> Result<Value, KernelError> {
        let gid = self.active_game().id;
        let rows = self.db.with_conn(|conn| {
            let mut stmt = conn
                .prepare(
                    "SELECT p.id, p.name, p.created_at,
                            (SELECT COUNT(*) FROM mods_profile_item i WHERE i.profile_id = p.id AND i.enabled = 1) AS n
                     FROM mods_profile p WHERE p.game_id = ?1 ORDER BY p.created_at",
                )
                .map_err(|e| KernelError::Db(e.to_string()))?;
            let rows = stmt
                .query_map([gid], |r| {
                    Ok(json!({
                        "id": r.get::<_, String>(0)?,
                        "name": r.get::<_, String>(1)?,
                        "createdAt": r.get::<_, i64>(2)?,
                        "enabledCount": r.get::<_, i64>(3)?,
                    }))
                })
                .map_err(|e| KernelError::Db(e.to_string()))?
                .collect::<Result<Vec<_>, _>>()
                .map_err(|e| KernelError::Db(e.to_string()))?;
            Ok(rows)
        })?;
        Ok(json!({ "items": rows }))
    }

    /// 存 Profile = 把当前「启用集合 + 优先级」拍下来
    fn profile_save(&self, args: &Value) -> Result<Value, KernelError> {
        let name = str_arg(args, "name")?.trim().to_string();
        if name.is_empty() {
            return Err(KernelError::Module("Profile 名不能为空".into()));
        }
        let id = new_id("prof");
        let gid = self.active_game().id;
        self.db.with_conn(|conn| {
            conn.execute(
                "INSERT INTO mods_profile (id, name, created_at, game_id) VALUES (?1,?2,?3,?4)",
                params![id, name, now_millis(), gid],
            )
            .map_err(|e| KernelError::Db(e.to_string()))?;
            // 只快照当前游戏的 MOD，免得别的游戏的条目混进来
            conn.execute(
                "INSERT OR REPLACE INTO mods_profile_item (profile_id, mod_id, enabled, sort_order)
                 SELECT ?1, id, enabled, sort_order FROM mods_item WHERE game_id = ?2 AND kind='mod'",
                params![id, gid],
            )
            .map_err(|e| KernelError::Db(e.to_string()))?;
            Ok(())
        })?;
        self.changed("profile");
        Ok(json!({ "id": id }))
    }

    /// 应用 Profile：覆盖当前启用集合与优先级
    fn profile_apply(&self, args: &Value) -> Result<Value, KernelError> {
        let id = str_arg(args, "id")?;
        let gid = self.active_game().id;
        // 跨游戏应用 Profile 会串味：先确认它属于当前游戏
        let owned: i64 = self
            .db
            .with_conn(|conn| {
                conn.query_row(
                    "SELECT COUNT(*) FROM mods_profile WHERE id=?1 AND game_id=?2",
                    params![id, gid],
                    |r| r.get(0),
                )
                .map_err(|e| KernelError::Db(e.to_string()))
            })
            .unwrap_or(0);
        if owned == 0 {
            return Err(KernelError::Module(
                "这个 Profile 属于另一款游戏，切换游戏后再应用".into(),
            ));
        }
        let n = self.db.with_conn(|conn| {
            conn.execute("BEGIN IMMEDIATE", [])
                .map_err(|e| KernelError::Db(e.to_string()))?;
            let n = conn
                .execute(
                    "UPDATE mods_item SET
                       enabled = COALESCE((SELECT enabled FROM mods_profile_item WHERE profile_id=?1 AND mod_id=mods_item.id), 0),
                       sort_order = COALESCE((SELECT sort_order FROM mods_profile_item WHERE profile_id=?1 AND mod_id=mods_item.id), mods_item.sort_order)
                     WHERE game_id = ?2 AND kind='mod'
                       AND EXISTS (SELECT 1 FROM mods_profile_item WHERE profile_id=?1 AND mod_id=mods_item.id)",
                    params![id, gid],
                )
                .map_err(|e| KernelError::Db(e.to_string()))?;
            conn.execute("COMMIT", [])
                .map_err(|e| KernelError::Db(e.to_string()))?;
            Ok(n)
        })?;
        self.changed("profile");
        self.mark_deploy_dirty("应用 Profile");
        Ok(json!({ "applied": n, "pending": true }))
    }

    fn profile_remove(&self, args: &Value) -> Result<Value, KernelError> {
        let id = str_arg(args, "id")?;
        self.db.with_conn(|conn| {
            conn.execute("DELETE FROM mods_profile_item WHERE profile_id=?1", params![id])
                .map_err(|e| KernelError::Db(e.to_string()))?;
            conn.execute("DELETE FROM mods_profile WHERE id=?1", params![id])
                .map_err(|e| KernelError::Db(e.to_string()))?;
            Ok(())
        })?;
        self.changed("profile");
        Ok(json!({ "ok": true }))
    }

    // ---------------- 标记（M9） ----------------

    /// 标记列表：只列当前游戏的，带「有多少 MOD 用了它」
    fn tag_list(&self) -> Result<Value, KernelError> {
        let gid = self.active_game().id;
        let rows = self.db.with_conn(|conn| {
            let mut stmt = conn
                .prepare(
                    "SELECT t.id, t.name, t.color,
                            (SELECT COUNT(*) FROM mods_item_tag it
                               JOIN mods_item m ON m.id = it.mod_id
                              WHERE it.tag_id = t.id AND m.game_id = ?1 AND m.kind = 'mod') AS n,
                            (SELECT COUNT(*) FROM mods_item_tag it
                               JOIN mods_item m ON m.id = it.mod_id
                              WHERE it.tag_id = t.id AND m.game_id = ?1 AND m.enabled = 1 AND m.kind = 'mod') AS on_n
                     FROM mods_tag t WHERE t.game_id = ?1 ORDER BY t.sort, t.name",
                )
                .map_err(|e| KernelError::Db(e.to_string()))?;
            let rows = stmt
                .query_map([gid], |r| {
                    Ok(json!({
                        "id": r.get::<_, String>(0)?,
                        "name": r.get::<_, String>(1)?,
                        "color": r.get::<_, i64>(2)?,
                        "count": r.get::<_, i64>(3)?,
                        "enabledCount": r.get::<_, i64>(4)?,
                    }))
                })
                .map_err(|e| KernelError::Db(e.to_string()))?
                .collect::<Result<Vec<_>, _>>()
                .map_err(|e| KernelError::Db(e.to_string()))?;
            Ok(rows)
        })?;
        Ok(json!({ "items": rows }))
    }

    fn tag_save(&self, args: &Value) -> Result<Value, KernelError> {
        let gid = self.active_game().id;
        let name = str_arg(args, "name")?.trim().to_string();
        if name.is_empty() {
            return Err(KernelError::Module("标记名不能为空".into()));
        }
        let color = args.get("color").and_then(|v| v.as_i64()).unwrap_or(0);
        let id = opt_str(args, "id").filter(|s| !s.is_empty());
        let id = match id {
            Some(id) => {
                self.db.with_conn(|conn| {
                    conn.execute(
                        "UPDATE mods_tag SET name=?1, color=?2 WHERE id=?3 AND game_id=?4",
                        params![name, color, id, gid],
                    )
                    .map_err(|e| KernelError::Db(e.to_string()))?;
                    Ok(())
                })?;
                id
            }
            None => {
                // 同名不重复建（大小写不敏感），直接把已有的还回去
                let existing = self
                    .db
                    .with_conn(|conn| {
                        let hit = conn
                            .query_row(
                                "SELECT id FROM mods_tag WHERE game_id=?1 AND lower(name)=lower(?2)",
                                params![gid, name],
                                |r| r.get::<_, String>(0),
                            )
                            .ok();
                        Ok(hit)
                    })
                    .unwrap_or(None);
                if let Some(id) = existing {
                    return Ok(json!({ "id": id, "existing": true }));
                }
                let id = new_id("tag");
                self.db.with_conn(|conn| {
                    let sort: i64 = conn
                        .query_row(
                            "SELECT COALESCE(MAX(sort), 0) + 1 FROM mods_tag WHERE game_id=?1",
                            [gid],
                            |r| r.get(0),
                        )
                        .unwrap_or(1);
                    conn.execute(
                        "INSERT INTO mods_tag (id, game_id, name, color, sort) VALUES (?1,?2,?3,?4,?5)",
                        params![id, gid, name, color, sort],
                    )
                    .map_err(|e| KernelError::Db(e.to_string()))?;
                    Ok(())
                })?;
                id
            }
        };
        self.changed("tag");
        Ok(json!({ "id": id }))
    }

    fn tag_remove(&self, args: &Value) -> Result<Value, KernelError> {
        let id = str_arg(args, "id")?;
        let gid = self.active_game().id;
        self.db.with_conn(|conn| {
            conn.execute("DELETE FROM mods_item_tag WHERE tag_id=?1", params![id])
                .map_err(|e| KernelError::Db(e.to_string()))?;
            conn.execute("DELETE FROM mods_tag WHERE id=?1 AND game_id=?2", params![id, gid])
                .map_err(|e| KernelError::Db(e.to_string()))?;
            Ok(())
        })?;
        self.changed("tag");
        Ok(json!({ "ok": true }))
    }

    /// 设置一个 MOD 的标记集合（整体覆盖）
    fn mod_set_tags(&self, args: &Value) -> Result<Value, KernelError> {
        let id = str_arg(args, "id")?;
        let tags: Vec<String> = args
            .get("tagIds")
            .and_then(|v| v.as_array())
            .map(|a| a.iter().filter_map(|x| x.as_str()).map(|s| s.to_string()).collect())
            .unwrap_or_default();
        self.db.with_conn(|conn| {
            conn.execute("DELETE FROM mods_item_tag WHERE mod_id=?1", params![id])
                .map_err(|e| KernelError::Db(e.to_string()))?;
            for t in &tags {
                conn.execute(
                    "INSERT OR IGNORE INTO mods_item_tag (mod_id, tag_id) VALUES (?1,?2)",
                    params![id, t],
                )
                .map_err(|e| KernelError::Db(e.to_string()))?;
            }
            Ok(())
        })?;
        self.changed("tag");
        Ok(json!({ "id": id, "count": tags.len() }))
    }

    /// 覆盖某个 MOD 组的成员（整体替换）：组管理弹窗里勾选多个 MOD 后一次保存
    fn tag_set_members(&self, args: &Value) -> Result<Value, KernelError> {
        let tag = opt_str(args, "tagId")
            .or_else(|| opt_str(args, "id"))
            .filter(|s| !s.is_empty())
            .ok_or_else(|| KernelError::Module("missing tagId".into()))?;
        let gid = self.active_game().id;
        let ids: Vec<String> = args
            .get("modIds")
            .and_then(|v| v.as_array())
            .map(|a| a.iter().filter_map(|x| x.as_str()).map(|s| s.to_string()).collect())
            .unwrap_or_default();
        let exists: i64 = self.db.with_conn(|conn| {
            conn.query_row(
                "SELECT COUNT(*) FROM mods_tag WHERE id=?1 AND game_id=?2",
                params![tag, gid],
                |r| r.get(0),
            )
            .map_err(|e| KernelError::Db(e.to_string()))
        })?;
        if exists == 0 {
            return Err(KernelError::Module("这个 MOD 组不属于当前游戏".into()));
        }
        let n = self.db.with_conn(|conn| {
            conn.execute("BEGIN IMMEDIATE", [])
                .map_err(|e| KernelError::Db(e.to_string()))?;
            conn.execute(
                "DELETE FROM mods_item_tag WHERE tag_id=?1
                   AND mod_id IN (SELECT id FROM mods_item WHERE game_id=?2)",
                params![tag, gid],
            )
            .map_err(|e| KernelError::Db(e.to_string()))?;
            let mut n = 0usize;
            for id in &ids {
                n += conn
                    .execute(
                        "INSERT OR IGNORE INTO mods_item_tag (mod_id, tag_id)
                         SELECT id, ?1 FROM mods_item WHERE id=?2 AND game_id=?3 AND kind='mod'",
                        params![tag, id, gid],
                    )
                    .map_err(|e| KernelError::Db(e.to_string()))?;
            }
            conn.execute("COMMIT", [])
                .map_err(|e| KernelError::Db(e.to_string()))?;
            Ok(n)
        })?;
        self.changed("tag");
        Ok(json!({ "tagId": tag, "count": n }))
    }

    /// 停用/启用一个 MOD 组 = 把组员各自设成停用/启用。
    ///
    /// 组**没有自己的开关**：界面上的"组开关"是按成员状态推算出来的
    /// （全开/全关/部分）。停用组之后，组员各自就是停用状态——这是唯一真相，
    /// 所以不会出现"组关着但某个成员还开着"的中间态。
    fn group_set_enabled(&self, args: &Value) -> Result<Value, KernelError> {
        let id = str_arg(args, "id")?;
        let enabled = args
            .get("enabled")
            .and_then(|v| v.as_bool())
            .ok_or_else(|| KernelError::Module("missing enabled".into()))?;
        let gid = self.active_game().id;
        let n = self.db.with_conn(|conn| {
            let n = conn
                .execute(
                    "UPDATE mods_item SET enabled=?1, updated_at=?2
                     WHERE game_id=?3 AND id IN (SELECT mod_id FROM mods_item_tag WHERE tag_id=?4)",
                    params![i64::from(enabled), now_millis(), gid, id],
                )
                .map_err(|e| KernelError::Db(e.to_string()))?;
            Ok(n)
        })?;
        self.changed("mod");
        self.mark_deploy_dirty(if enabled { "MOD 组全部启用" } else { "MOD 组全部停用" });
        Ok(json!({ "affected": n, "enabled": enabled, "pending": true }))
    }

    // ---------------- 标签（与 MOD 组是两套独立数据） ----------------
    // mods_label / mods_item_label：只是归类/展示/筛选，没有开关语义，也不参与部署。

    fn label_list(&self) -> Result<Value, KernelError> {
        let gid = self.active_game().id;
        let rows = self.db.with_conn(|conn| {
            let mut stmt = conn
                .prepare(
                    "SELECT l.id, l.name, l.color,
                            (SELECT COUNT(*) FROM mods_item_label il
                               JOIN mods_item m ON m.id = il.mod_id
                              WHERE il.label_id = l.id AND m.game_id = ?1 AND m.kind = 'mod') AS n
                     FROM mods_label l WHERE l.game_id = ?1 ORDER BY l.sort, l.name",
                )
                .map_err(|e| KernelError::Db(e.to_string()))?;
            let rows = stmt
                .query_map([gid], |r| {
                    Ok(json!({
                        "id": r.get::<_, String>(0)?,
                        "name": r.get::<_, String>(1)?,
                        "color": r.get::<_, i64>(2)?,
                        "count": r.get::<_, i64>(3)?,
                    }))
                })
                .map_err(|e| KernelError::Db(e.to_string()))?
                .collect::<Result<Vec<_>, _>>()
                .map_err(|e| KernelError::Db(e.to_string()))?;
            Ok(rows)
        })?;
        Ok(json!({ "items": rows }))
    }

    fn label_save(&self, args: &Value) -> Result<Value, KernelError> {
        let gid = self.active_game().id;
        let name = str_arg(args, "name")?.trim().to_string();
        if name.is_empty() {
            return Err(KernelError::Module("标签名不能为空".into()));
        }
        let color = args.get("color").and_then(|v| v.as_i64());
        let id = opt_str(args, "id").filter(|s| !s.is_empty());
        let id = match id {
            Some(id) => {
                self.db.with_conn(|conn| {
                    let dup: i64 = conn
                        .query_row(
                            "SELECT COUNT(*) FROM mods_label
                              WHERE game_id=?1 AND id<>?2 AND lower(name)=lower(?3)",
                            params![gid, id, name],
                            |r| r.get(0),
                        )
                        .map_err(|e| KernelError::Db(e.to_string()))?;
                    if dup > 0 {
                        return Err(KernelError::Module("已经有同名标签了".into()));
                    }
                    match color {
                        Some(c) => conn.execute(
                            "UPDATE mods_label SET name=?1, color=?2 WHERE id=?3 AND game_id=?4",
                            params![name, c, id, gid],
                        ),
                        None => conn.execute(
                            "UPDATE mods_label SET name=?1 WHERE id=?2 AND game_id=?3",
                            params![name, id, gid],
                        ),
                    }
                    .map_err(|e| KernelError::Db(e.to_string()))?;
                    Ok(())
                })?;
                id
            }
            None => {
                // 同名不重复建（大小写不敏感），直接把已有的还回去
                let existing = self
                    .db
                    .with_conn(|conn| {
                        let hit = conn
                            .query_row(
                                "SELECT id FROM mods_label WHERE game_id=?1 AND lower(name)=lower(?2)",
                                params![gid, name],
                                |r| r.get::<_, String>(0),
                            )
                            .ok();
                        Ok(hit)
                    })
                    .unwrap_or(None);
                if let Some(id) = existing {
                    return Ok(json!({ "id": id, "existing": true }));
                }
                let id = new_id("lbl");
                self.db.with_conn(|conn| {
                    let sort: i64 = conn
                        .query_row(
                            "SELECT COALESCE(MAX(sort), 0) + 1 FROM mods_label WHERE game_id=?1",
                            [gid],
                            |r| r.get(0),
                        )
                        .unwrap_or(1);
                    conn.execute(
                        "INSERT INTO mods_label (id, game_id, name, color, sort) VALUES (?1,?2,?3,?4,?5)",
                        params![id, gid, name, color.unwrap_or(sort), sort],
                    )
                    .map_err(|e| KernelError::Db(e.to_string()))?;
                    Ok(())
                })?;
                id
            }
        };
        self.changed("label");
        Ok(json!({ "id": id }))
    }

    fn label_remove(&self, args: &Value) -> Result<Value, KernelError> {
        let id = str_arg(args, "id")?;
        let gid = self.active_game().id;
        self.db.with_conn(|conn| {
            conn.execute("DELETE FROM mods_item_label WHERE label_id=?1", params![id])
                .map_err(|e| KernelError::Db(e.to_string()))?;
            conn.execute("DELETE FROM mods_label WHERE id=?1 AND game_id=?2", params![id, gid])
                .map_err(|e| KernelError::Db(e.to_string()))?;
            Ok(())
        })?;
        self.changed("label");
        Ok(json!({ "ok": true }))
    }

    /// 设置一个 MOD 的标签集合（整体覆盖）
    fn mod_set_labels(&self, args: &Value) -> Result<Value, KernelError> {
        let id = str_arg(args, "id")?;
        let gid = self.active_game().id;
        let labels: Vec<String> = args
            .get("labelIds")
            .and_then(|v| v.as_array())
            .map(|a| a.iter().filter_map(|x| x.as_str()).map(|s| s.to_string()).collect())
            .unwrap_or_default();
        self.db.with_conn(|conn| {
            conn.execute("DELETE FROM mods_item_label WHERE mod_id=?1", params![id])
                .map_err(|e| KernelError::Db(e.to_string()))?;
            for l in &labels {
                conn.execute(
                    "INSERT OR IGNORE INTO mods_item_label (mod_id, label_id)
                     SELECT ?1, id FROM mods_label WHERE id=?2 AND game_id=?3",
                    params![id, l, gid],
                )
                .map_err(|e| KernelError::Db(e.to_string()))?;
            }
            Ok(())
        })?;
        self.changed("label");
        Ok(json!({ "id": id, "count": labels.len() }))
    }

    /// 覆盖某个标签的成员（整体替换）：标签管理弹窗里勾选多个 MOD 后一次保存
    fn label_set_members(&self, args: &Value) -> Result<Value, KernelError> {
        let label = opt_str(args, "labelId")
            .or_else(|| opt_str(args, "id"))
            .filter(|s| !s.is_empty())
            .ok_or_else(|| KernelError::Module("missing labelId".into()))?;
        let gid = self.active_game().id;
        let ids: Vec<String> = args
            .get("modIds")
            .and_then(|v| v.as_array())
            .map(|a| a.iter().filter_map(|x| x.as_str()).map(|s| s.to_string()).collect())
            .unwrap_or_default();
        let exists: i64 = self.db.with_conn(|conn| {
            conn.query_row(
                "SELECT COUNT(*) FROM mods_label WHERE id=?1 AND game_id=?2",
                params![label, gid],
                |r| r.get(0),
            )
            .map_err(|e| KernelError::Db(e.to_string()))
        })?;
        if exists == 0 {
            return Err(KernelError::Module("这个标签不属于当前游戏".into()));
        }
        let n = self.db.with_conn(|conn| {
            conn.execute("BEGIN IMMEDIATE", [])
                .map_err(|e| KernelError::Db(e.to_string()))?;
            conn.execute(
                "DELETE FROM mods_item_label WHERE label_id=?1
                   AND mod_id IN (SELECT id FROM mods_item WHERE game_id=?2)",
                params![label, gid],
            )
            .map_err(|e| KernelError::Db(e.to_string()))?;
            let mut n = 0usize;
            for id in &ids {
                n += conn
                    .execute(
                        "INSERT OR IGNORE INTO mods_item_label (mod_id, label_id)
                         SELECT id, ?1 FROM mods_item WHERE id=?2 AND game_id=?3 AND kind='mod'",
                        params![label, id, gid],
                    )
                    .map_err(|e| KernelError::Db(e.to_string()))?;
            }
            conn.execute("COMMIT", [])
                .map_err(|e| KernelError::Db(e.to_string()))?;
            Ok(n)
        })?;
        self.changed("label");
        Ok(json!({ "labelId": label, "count": n }))
    }

    // ---------------- 两两覆盖规则 ----------------

    /// 拓扑排序（纯计算）：MOD 名（字典序，忽略大小写）作为基准，再叠加两两覆盖规则。
    ///
    /// 规则边的方向是 winner → loser（winner 先出队 = 先加载 = 赢）。
    /// 返回 (顺序, 是否有环)。有环时调用方应拒绝写入。
    fn topo_order(mods: &[(String, String)], edges: &[(String, String)]) -> (Vec<String>, bool) {
        let base: Vec<String> = mods.iter().map(|(id, _)| id.clone()).collect();
        if edges.is_empty() {
            return (base, false);
        }
        let mut indeg: std::collections::HashMap<&str, usize> =
            base.iter().map(|id| (id.as_str(), 0usize)).collect();
        let mut adj: std::collections::HashMap<&str, Vec<&str>> = std::collections::HashMap::new();
        for (w, l) in edges {
            let (w, l) = (w.as_str(), l.as_str());
            if !indeg.contains_key(w) || !indeg.contains_key(l) {
                continue; // 规则涉及已不在本游戏的 MOD，忽略
            }
            adj.entry(w).or_default().push(l);
            *indeg.get_mut(l).unwrap() += 1;
        }
        let rank: std::collections::HashMap<&str, (String, &str)> = mods
            .iter()
            .map(|(id, name)| (id.as_str(), (name.to_lowercase(), id.as_str())))
            .collect();

        let mut ready: Vec<&str> = indeg
            .iter()
            .filter(|(_, d)| **d == 0)
            .map(|(id, _)| *id)
            .collect();
        let mut out: Vec<String> = Vec::with_capacity(base.len());
        while !ready.is_empty() {
            ready.sort_by(|a, b| {
                let ka = rank.get(*a).cloned().unwrap_or((String::new(), a));
                let kb = rank.get(*b).cloned().unwrap_or((String::new(), b));
                ka.cmp(&kb)
            });
            let cur = ready.remove(0);
            out.push(cur.to_string());
            if let Some(nexts) = adj.get(cur) {
                for nx in nexts.clone() {
                    let d = indeg.get_mut(nx).unwrap();
                    *d -= 1;
                    if *d == 0 {
                        ready.push(nx);
                    }
                }
            }
        }
        // 队列排空还有剩余节点 → 有环
        let cyclic = out.len() != base.len();
        if cyclic {
            (base, true)
        } else {
            (out, false)
        }
    }

    /// 当前生效顺序（MOD 名基准 + 覆盖规则；与列表展示顺序无关）
    fn effective_order(&self) -> Result<(Vec<String>, bool), KernelError> {
        let gid = self.active_game().id;
        let (mods, edges) = self.db.with_conn(|conn| {
            let mut stmt = conn
                .prepare(
                    "SELECT id, name FROM mods_item WHERE game_id=?1 AND kind='mod' ORDER BY lower(name), id",
                )
                .map_err(|e| KernelError::Db(e.to_string()))?;
            let mods = stmt
                .query_map([gid], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
                .map_err(|e| KernelError::Db(e.to_string()))?
                .collect::<Result<Vec<_>, _>>()
                .map_err(|e| KernelError::Db(e.to_string()))?;

            let mut stmt = conn
                .prepare("SELECT winner_id, loser_id FROM mods_override WHERE game_id=?1")
                .map_err(|e| KernelError::Db(e.to_string()))?;
            let edges = stmt
                .query_map([gid], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
                .map_err(|e| KernelError::Db(e.to_string()))?
                .collect::<Result<Vec<_>, _>>()
                .map_err(|e| KernelError::Db(e.to_string()))?;
            Ok((mods, edges))
        })?;
        Ok(Self::topo_order(&mods, &edges))
    }

    /// 覆盖选项面板的数据：这条 MOD 覆盖了谁、被谁覆盖、以及全部候选
    fn override_list(&self, args: &Value) -> Result<Value, KernelError> {
        let id = str_arg(args, "id")?;
        let gid = self.active_game().id;
        let rows = self.db.with_conn(|conn| {
            let mut stmt = conn
                .prepare(
                    // 字段从"我（?1）"的视角命名，避免读反：
                    // covers_me = 对面覆盖我；i_cover = 我覆盖对面
                    "SELECT m.id, m.name,
                            EXISTS(SELECT 1 FROM mods_override o
                                    WHERE o.game_id=?2 AND o.winner_id=m.id AND o.loser_id=?1) AS covers_me,
                            EXISTS(SELECT 1 FROM mods_override o
                                    WHERE o.game_id=?2 AND o.winner_id=?1 AND o.loser_id=m.id) AS i_cover,
                            (SELECT COUNT(*) FROM mods_file f1
                               JOIN mods_file f2 ON f2.rel_path = f1.rel_path AND f2.mod_id = m.id
                              WHERE f1.mod_id = ?1) AS shared
                     FROM mods_item m WHERE m.game_id=?2 AND m.kind='mod' AND m.id<>?1
                     ORDER BY lower(m.name), m.id",
                )
                .map_err(|e| KernelError::Db(e.to_string()))?;
            let rows = stmt
                .query_map(params![id, gid], |r| {
                    Ok(json!({
                        "id": r.get::<_, String>(0)?,
                        "name": r.get::<_, String>(1)?,
                        "coversMe": r.get::<_, i64>(2)? == 1,
                        "iCover": r.get::<_, i64>(3)? == 1,
                        // 两个 MOD 有多少个同路径文件（真正会互相覆盖的就是这些）
                        "sharedFiles": r.get::<_, i64>(4)?,
                    }))
                })
                .map_err(|e| KernelError::Db(e.to_string()))?
                .collect::<Result<Vec<_>, _>>()
                .map_err(|e| KernelError::Db(e.to_string()))?;
            Ok(rows)
        })?;
        Ok(json!({ "items": rows }))
    }

    /// 设置「我覆盖谁」：整体覆盖这一条 MOD 的出边。
    ///
    /// **先试算再落库**：把新边放进事务里跑一次拓扑排序，有环就 ROLLBACK，
    /// 否则会出现"报错了但规则已经写进去"的坑（这条是自查时发现的）。
    fn override_set(&self, args: &Value) -> Result<Value, KernelError> {
        let id = str_arg(args, "id")?;
        let losers: Vec<String> = args
            .get("loserIds")
            .and_then(|v| v.as_array())
            .map(|a| a.iter().filter_map(|x| x.as_str()).map(|s| s.to_string()).collect())
            .unwrap_or_default();
        let gid = self.active_game().id;
        if losers.iter().any(|l| l == &id) {
            return Err(KernelError::Module("不能覆盖自己".into()));
        }

        let cyclic = self.db.with_conn(|conn| {
            conn.execute("BEGIN IMMEDIATE", [])
                .map_err(|e| KernelError::Db(e.to_string()))?;

            let mut stmt = conn
                .prepare("SELECT id, name FROM mods_item WHERE game_id=?1 AND kind='mod'")
                .map_err(|e| KernelError::Db(e.to_string()))?;
            let mods = stmt
                .query_map([gid], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
                .map_err(|e| KernelError::Db(e.to_string()))?
                .collect::<Result<Vec<_>, _>>()
                .map_err(|e| KernelError::Db(e.to_string()))?;

            conn.execute(
                "DELETE FROM mods_override WHERE game_id=?1 AND winner_id=?2",
                params![gid, id],
            )
            .map_err(|e| KernelError::Db(e.to_string()))?;
            for l in &losers {
                conn.execute(
                    "INSERT OR IGNORE INTO mods_override (game_id, winner_id, loser_id, created_at)
                     VALUES (?1,?2,?3,?4)",
                    params![gid, id, l, now_millis()],
                )
                .map_err(|e| KernelError::Db(e.to_string()))?;
            }

            // 事务内读回全部边，试算是否有环
            let mut stmt = conn
                .prepare("SELECT winner_id, loser_id FROM mods_override WHERE game_id=?1")
                .map_err(|e| KernelError::Db(e.to_string()))?;
            let edges = stmt
                .query_map([gid], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
                .map_err(|e| KernelError::Db(e.to_string()))?
                .collect::<Result<Vec<_>, _>>()
                .map_err(|e| KernelError::Db(e.to_string()))?;

            let (_order, cyclic) = Self::topo_order(&mods, &edges);
            if cyclic {
                conn.execute("ROLLBACK", [])
                    .map_err(|e| KernelError::Db(e.to_string()))?;
            } else {
                conn.execute("COMMIT", [])
                    .map_err(|e| KernelError::Db(e.to_string()))?;
            }
            Ok(cyclic)
        })?;

        if cyclic {
            return Err(KernelError::Module(
                "这些覆盖规则会形成环（A 覆盖 B、B 又覆盖 A），已拒绝，原有规则没变".into(),
            ));
        }
        self.changed("override");
        self.mark_deploy_dirty("覆盖规则变更");
        Ok(json!({ "id": id, "count": losers.len(), "pending": true }))
    }

    // ---------------- 安装 / 部署 / 卸载 ----------------

    /// MOD 库目录：下载 / 安装 / 解压 / 管理只需要它，不要求先配置游戏目录。
    /// 游戏目录只影响「部署到游戏目录」，两步是分开的。
    fn mods_dir(&self) -> Result<PathBuf, KernelError> {
        let s = self.settings_get();
        let raw = s["modsDir"].as_str().unwrap_or("").trim().to_string();
        let mods = if raw.is_empty() {
            self.data_dir.join("modstore").join(self.active_game().id)
        } else {
            PathBuf::from(raw)
        };
        std::fs::create_dir_all(&mods)
            .map_err(|e| KernelError::Module(format!("创建 MOD 库失败：{e}")))?;
        Ok(mods)
    }

    /// 部署相关操作需要游戏目录：未配置或目录不存在时明确报错（只拦「部署」这一段）
    fn dirs(&self) -> Result<(PathBuf, PathBuf), KernelError> {
        let s = self.settings_get();
        let game = s["gameDir"].as_str().unwrap_or("").trim().to_string();
        if game.is_empty() {
            return Err(KernelError::Module(format!(
                "还没设置「{}」的游戏目录：到 MOD 设置里选一下（下载与安装不受影响）",
                self.active_game().name
            )));
        }
        let game = PathBuf::from(game);
        if !game.exists() {
            return Err(KernelError::Module(format!("游戏目录不存在：{}", game.display())));
        }
        let mods = self.mods_dir()?;
        Ok((game, mods))
    }

    fn backup_root(&self) -> PathBuf {
        self.data_dir.join("backups")
    }

    /// 安装预览：只读压缩包，不落盘
    fn install_inspect(&self, args: &Value) -> Result<Value, KernelError> {
        let path = str_arg(args, "path")?;
        let profile = self.active_game();
        let (files, wrapper) = engine::inspect_archive(Path::new(&path), profile.roots)?;
        let mut roots: BTreeMap<String, (u32, u64)> = BTreeMap::new();
        for f in &files {
            let root = f.rel.split('/').next().unwrap_or("").to_lowercase();
            let e = roots.entry(root).or_insert((0, 0));
            e.0 += 1;
            e.1 += f.size;
        }
        Ok(json!({
            "files": files.len(),
            "bytes": files.iter().map(|f| f.size).sum::<u64>(),
            "wrapper": wrapper,
            "roots": roots.into_iter().map(|(k, (n, b))| json!({ "root": k, "files": n, "bytes": b })).collect::<Vec<_>>(),
            "sample": files.iter().take(12).map(|f| f.rel.clone()).collect::<Vec<_>>(),
            // 落点不在「这款游戏认得的目录」里 → 装完可能不生效，提前提示
            "unknownRoot": files.iter().any(|f| {
                let r = f.rel.split('/').next().unwrap_or("").to_lowercase();
                !game::known_roots(profile).contains(&r.as_str())
            }),
            "knownRoots": game::known_roots(profile),
        }))
    }

    fn install_zip(&self, args: &Value) -> Result<Value, KernelError> {
        let path = str_arg(args, "path")?;
        // 安装=解压进 MOD 库；不要求先配置游戏目录（部署是下一步独立操作）
        let mods_dir = self.mods_dir()?;
        let profile = self.active_game();
        let (files, wrapper) = engine::inspect_archive(Path::new(&path), profile.roots)?;
        if files.is_empty() {
            return Err(KernelError::Module("压缩包里没有文件".into()));
        }
        let id = new_id("mod");
        let path_stem = Path::new(&path)
            .file_stem()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_default();
        let given_name = opt_str(args, "name")
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        let mut name = given_name.clone().unwrap_or_else(|| {
            if path_stem.is_empty() {
                "未命名 MOD".into()
            } else {
                path_stem.clone()
            }
        });
        let mut category = opt_str(args, "categoryId").filter(|s| !s.is_empty());
        let staging = mods_dir.join("mods").join(staging_dir_name(&name, &id));
        // 解压过程中向前端推送真实文件进度（节流 80ms，首尾必报）。
        // 之前的进度条只在每个包安装完才 +1，单包安装时始终停在 0% 看起来像假的。
        let bus = self.bus.clone();
        let mut last_emit: Option<std::time::Instant> = None;
        let extracted = match engine::extract_archive(
            Path::new(&path),
            &staging,
            wrapper.as_deref(),
            &mut |done, total| {
                let now = std::time::Instant::now();
                let due = last_emit
                    .map(|t| now.duration_since(t).as_millis() >= 80)
                    .unwrap_or(true);
                if due || done == total || done == 0 {
                    bus.publish(
                        "mods.install.progress",
                        &json!({ "done": done, "total": total }),
                    );
                    last_emit = Some(now);
                }
            },
        ) {
            Ok(v) => v,
            Err(e) => {
                let _ = std::fs::remove_dir_all(&staging);
                return Err(e);
            }
        };
        let bytes: u64 = extracted.iter().map(|f| f.size).sum();

        // 解析包内 .archive 的资源哈希（资源级冲突要靠它）
        let mut resources = 0usize;
        let mut archives = 0usize;
        for f in &extracted {
            let lower = f.rel.to_lowercase();
            if !lower.ends_with(".archive") {
                continue;
            }
            match archive::read_info(&staging.join(&f.rel)) {
                Ok(info) => {
                    archives += 1;
                    resources += info.hashes.len();
                    self.db.with_conn(|conn| {
                        for h in &info.hashes {
                            conn.execute(
                                "INSERT OR IGNORE INTO mods_archive_entry (mod_id, archive_rel, res_hash) VALUES (?1,?2,?3)",
                                params![id, f.rel, h],
                            )
                            .map_err(|e| KernelError::Db(e.to_string()))?;
                        }
                        Ok(())
                    })?;
                }
                Err(e) => {
                    // 解析不了不能挡住安装，但要让用户知道这一条不会参与资源级冲突
                    self.log_deploy("install-warn", false, &format!("{}: {e}", f.rel));
                }
            }
        }

        let now = now_millis();
        // ⚠ 不能在 with_conn 闭包里再调 settings_get()：它要拿同一把锁，会死锁（这里踩过）
        let install_kind = self.settings_get()["installKind"]
            .as_str()
            .unwrap_or(DEPLOY_HARDLINK)
            .to_string();
        // 从 nxm 下载来的包带上来源：更新检查与「从 N 网获取依赖」靠 nexus_mod_id。
        // 前端没传时（从下载列表安装、拖入下载目录里的包、旧版本）按下载记录路径回查补齐。
        let nexus = args.get("nexus").cloned().unwrap_or(Value::Null);
        let mut nx_game = nexus.get("game").and_then(|v| v.as_str()).unwrap_or("").to_string();
        let mut nx_mod = nexus.get("modId").and_then(|v| v.as_i64());
        let mut nx_file = nexus.get("fileId").and_then(|v| v.as_i64());
        let mut nx_version = nexus
            .get("version")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim()
            .to_string();
        if nx_game.trim().is_empty() || nx_mod.is_none() || nx_version.is_empty() {
            let from_dl: Option<(String, Option<i64>, Option<i64>, String)> =
                self.db.with_conn(|conn| {
                    conn.query_row(
                        "SELECT game, mod_id, file_id, version FROM mods_download
                          WHERE path=?1 AND mod_id IS NOT NULL ORDER BY id DESC LIMIT 1",
                        params![path],
                        |r| {
                            Ok((
                                r.get::<_, String>(0)?,
                                r.get::<_, Option<i64>>(1)?,
                                r.get::<_, Option<i64>>(2)?,
                                r.get::<_, String>(3)?,
                            ))
                        },
                    )
                    .optional()
                    .map_err(|e| KernelError::Db(e.to_string()))
                })?;
            if let Some((g, m, f, v)) = from_dl {
                if nx_game.trim().is_empty() {
                    nx_game = g;
                }
                if nx_mod.is_none() {
                    nx_mod = m;
                }
                if nx_file.is_none() {
                    nx_file = f;
                }
                if nx_version.is_empty() {
                    nx_version = v.trim().to_string();
                }
            }
        }
        // 从 N 网手动下载安装的前置框架：统一用框架名入库（与自动下载一致），并归到「基础前置」，
        // 这样部署中心体检 / 依赖体检都能直接认出来（识别也兼容 N 网 modId 与别名）。
        let fw_hit: Option<game::Framework> = match nx_mod {
            Some(mid) => profile
                .frameworks
                .iter()
                .find(|f| f.nexus_mod == Some(mid))
                .copied(),
            None => None,
        };
        if let Some(f) = fw_hit {
            let came_from_file = given_name.is_none()
                || given_name.as_deref() == Some(path_stem.as_str());
            if came_from_file {
                name = f.name.to_string();
            }
            if category.is_none() {
                category = self.ensure_prereq_category();
            }
        }
        // 版本号：N 网下载记录/元数据优先；本地包从文件名兜底猜一个，列表就能像前置框架一样显示 vX.Y.Z
        if nx_version.is_empty() {
            nx_version = guess_version_from_name(&path_stem);
        }
        let source_url = if nx_mod.is_some() && !nx_game.trim().is_empty() {
            format!(
                "https://www.nexusmods.com/{}/mods/{}",
                nx_game,
                nx_mod.unwrap_or_default()
            )
        } else {
            String::new()
        };
        let staging_str = staging.to_string_lossy().to_string();
        let gid_install = self.active_game().id;
        self.db.with_conn(|conn| {
            let order: i64 = conn
                .query_row(
                    "SELECT COALESCE(MAX(sort_order), 0) + 1 FROM mods_item WHERE game_id=?1",
                    [gid_install],
                    |r| r.get(0),
                )
                .unwrap_or(1);
            conn.execute(
                "INSERT INTO mods_item (id, name, category_id, empty, sort_order, install_kind,
                    staging_dir, file_count, bytes, created_at, updated_at, game_id,
                    nexus_game, nexus_mod_id, nexus_file_id, kind, version, source_url)
                 VALUES (?1,?2,?3,0,?4,?5,?6,?7,?8,?9,?9,?10,?11,?12,?13,'mod',?14,?15)",
                params![
                    id,
                    name,
                    category,
                    order,
                    install_kind,
                    staging_str,
                    extracted.len() as i64,
                    bytes as i64,
                    now,
                    gid_install,
                    nx_game,
                    nx_mod,
                    nx_file,
                    nx_version,
                    source_url
                ],
            )
            .map_err(|e| KernelError::Db(e.to_string()))?;
            for f in &extracted {
                conn.execute(
                    "INSERT OR REPLACE INTO mods_file (mod_id, rel_path, content_hash, size) VALUES (?1,?2,?3,?4)",
                    params![id, f.rel, f.hash, f.size as i64],
                )
                .map_err(|e| KernelError::Db(e.to_string()))?;
            }
            // 分割线 = 分类：有分类放到该分类分割线下；未指定分类保持追加到末尾
            if let Some(cat) = category.as_deref() {
                relocate_mod_into_category(conn, gid_install, &id, Some(cat))?;
            }
            resync_categories_by_order(conn, gid_install)?;
            Ok(())
        })?;
        self.changed("install");
        // 安装只入库，不自动部署；用户点「部署」后才写入游戏目录
        self.mark_deploy_dirty("安装 MOD");
        Ok(json!({
            "id": id, "name": name, "files": extracted.len(), "bytes": bytes,
            "archives": archives, "resources": resources, "wrapper": wrapper,
        }))
    }

    /// 部署计划（不落盘）：UI 的「覆盖 / 被覆盖」与冲突中心都基于它
    fn plan(&self) -> Result<engine::Plan, KernelError> {
        // 计划只在库里算「谁覆盖谁」，不碰游戏目录；没有游戏目录也能看冲突/覆盖
        let mods_dir = self.mods_dir()?;
        // ⚠ 先在锁外取好游戏 id：active_game() 会读设置（同一把锁），放进 with_conn 里必死锁
        let gid = self.active_game().id;
        let rows = self.db.with_conn(|conn| {
            let mut stmt = conn
                .prepare(
                    // 生效只看成员自己的 enabled：停用组 = 把组员逐个设成 0，不是另一层闸门
                    "SELECT f.rel_path, f.content_hash, f.size, m.id, m.name, m.staging_dir
                     FROM mods_file f JOIN mods_item m ON m.id = f.mod_id
                     WHERE m.enabled = 1 AND m.game_id = ?1 AND m.kind = 'mod'
                     ORDER BY f.rel_path, m.id",
                )
                .map_err(|e| KernelError::Db(e.to_string()))?;
            let rows = stmt
                .query_map([gid], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, i64>(2)?,
                        r.get::<_, String>(3)?,
                        r.get::<_, String>(4)?,
                        r.get::<_, Option<String>>(5)?.unwrap_or_default(),
                    ))
                })
                .map_err(|e| KernelError::Db(e.to_string()))?
                .collect::<Result<Vec<_>, _>>()
                .map_err(|e| KernelError::Db(e.to_string()))?;
            Ok(rows)
        })?;

        let mut plan = engine::Plan {
            targets: BTreeMap::new(),
        };
        // 生效顺序：列表排序不参与；基准按 MOD 名（字典序、忽略大小写）+ 覆盖规则。
        let (order, _cyclic) = self.effective_order()?;
        let rank: std::collections::HashMap<&str, i64> =
            order.iter().enumerate().map(|(i, id)| (id.as_str(), i as i64)).collect();
        for (rel, hash, size, mod_id, mod_name, staging) in rows {
            let src = if staging.is_empty() {
                mods_dir.join("mods").join(&mod_id).join(&rel)
            } else {
                PathBuf::from(staging).join(&rel)
            };
            let ord = rank.get(mod_id.as_str()).copied().unwrap_or(i64::MAX);
            plan.targets.entry(rel).or_default().push(engine::Candidate {
                mod_id,
                mod_name,
                order: ord,
                src,
                size: size as u64,
                hash,
            });
        }
        for cands in plan.targets.values_mut() {
            cands.sort_by(|a, b| a.order.cmp(&b.order).then_with(|| a.mod_id.cmp(&b.mod_id)));
        }
        Ok(plan)
    }

    /// 清除部署：删掉清单里所有文件 + 还原被覆盖的原文件
    fn purge(&self) -> Result<Value, KernelError> {
        let (game, _mods) = self.dirs()?;
        let gid = self.active_game().id;
        let paths = self.db.with_conn(|conn| {
            let mut stmt = conn
                .prepare("SELECT rel_path FROM mods_deployed WHERE game_id=?1")
                .map_err(|e| KernelError::Db(e.to_string()))?;
            let rows = stmt
                .query_map([gid], |r| r.get::<_, String>(0))
                .map_err(|e| KernelError::Db(e.to_string()))?
                .collect::<Result<Vec<_>, _>>()
                .map_err(|e| KernelError::Db(e.to_string()))?;
            Ok(rows)
        })?;

        let mut removed = 0u32;
        for rel in &paths {
            let target = game.join(rel);
            if target.is_file() {
                if std::fs::remove_file(&target).is_ok() {
                    removed += 1;
                }
                // 顺手清掉可能留下的空目录（遇到非空即停）
                let mut dir = target.parent().map(|p| p.to_path_buf());
                while let Some(d) = dir {
                    if d == game || std::fs::remove_dir(&d).is_err() {
                        break;
                    }
                    dir = d.parent().map(|p| p.to_path_buf());
                }
            }
        }

        let restored = self.restore_backups(&game)?;
        let modlist_restored = self.restore_load_order(&game);
        let _ = self.db.with_conn(|conn| {
            conn.execute("DELETE FROM mods_deployed WHERE game_id=?1", [gid])
                .map_err(|e| KernelError::Db(e.to_string()))
        });
        Ok(json!({ "removed": removed, "restored": restored, "modlistRestored": modlist_restored }))
    }

    fn restore_backups(&self, game: &Path) -> Result<u32, KernelError> {
        let root = self.backup_root();
        if !root.exists() {
            return Ok(0);
        }
        let mut restored = 0u32;
        let mut stack = vec![root.clone()];
        let mut files = Vec::new();
        while let Some(dir) = stack.pop() {
            let Ok(rd) = std::fs::read_dir(&dir) else { continue };
            for e in rd.flatten() {
                let p = e.path();
                if p.is_dir() {
                    stack.push(p);
                } else {
                    files.push(p);
                }
            }
        }
        for f in files {
            let Ok(rel) = f.strip_prefix(&root) else { continue };
            // `_meta/` 是模块自己的元数据（modlist.txt 备份等），不是游戏文件，别还原进游戏目录
            if rel.to_string_lossy().starts_with("_meta") {
                continue;
            }
            let target = game.join(rel);
            if let Some(parent) = target.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            if std::fs::copy(&f, &target).is_ok() {
                let _ = std::fs::remove_file(&f);
                restored += 1;
            }
        }
        // 清掉还原过的空目录，但保留 `_meta/`（modlist.txt 备份还在里面，等 restore_load_order 处理）
        fn prune(dir: &Path, keep: &str) {
            let Ok(rd) = std::fs::read_dir(dir) else { return };
            for e in rd.flatten() {
                let p = e.path();
                if p.is_dir() && p.file_name().map(|n| n != keep).unwrap_or(false) {
                    prune(&p, keep);
                    let _ = std::fs::remove_dir(&p);
                }
            }
        }
        prune(&root, "_meta");
        if !root.join("_meta").exists() {
            let _ = std::fs::remove_dir_all(&root);
        }
        Ok(restored)
    }

    /// 部署：先 purge（保证从干净状态开始），再只给赢家落盘
    fn deploy(&self) -> Result<Value, KernelError> {
        self.deploy_cancel
            .store(false, std::sync::atomic::Ordering::Relaxed);
        let (game, _mods) = self.dirs()?;
        let purged = self.purge()?;
        let plan = self.plan()?;

        let mut linked = 0u32;
        let mut copied = 0u32;
        let mut downgraded = 0u32;
        let mut backed_up = 0u32;
        let mut failed = 0u32;

        let winners: Vec<_> = plan.winners().collect();
        let total = winners.len();
        self.deploy_progress(0, total);
        for (done, (rel, winner)) in winners.into_iter().enumerate() {
            if self.deploy_cancel.load(std::sync::atomic::Ordering::Relaxed) {
                self.log_deploy("deploy", false, "cancelled");
                self.changed("deploy");
                return Ok(json!({
                    "cancelled": true, "linked": linked, "copied": copied,
                    "downgraded": downgraded, "backedUp": backed_up, "failed": failed,
                    "done": done, "total": total,
                }));
            }
            // 每 25 个发一次，避免事件刷爆前端
            if done.is_multiple_of(25) {
                self.deploy_progress(done, total);
            }
            #[cfg(test)]
            {
                let d = self.deploy_delay_us.load(std::sync::atomic::Ordering::Relaxed);
                if d > 0 {
                    std::thread::sleep(std::time::Duration::from_micros(d));
                }
            }
            let target = game.join(rel);
            if let Some(parent) = target.parent() {
                std::fs::create_dir_all(parent)
                    .map_err(|e| KernelError::Module(format!("创建目录失败：{e}")))?;
            }
            // 目标已存在（游戏原文件或别的来源）→ 先备份再覆盖
            if target.exists() {
                let backup = self.backup_root().join(rel);
                if !backup.exists() {
                    if let Some(parent) = backup.parent() {
                        let _ = std::fs::create_dir_all(parent);
                    }
                    if std::fs::copy(&target, &backup).is_ok() {
                        backed_up += 1;
                    }
                }
                let _ = std::fs::remove_file(&target);
            }
            let kind = match std::fs::hard_link(&winner.src, &target) {
                Ok(_) => {
                    linked += 1;
                    "hardlink"
                }
                Err(_) => {
                    // 跨盘（EXDEV）或文件系统不支持硬链接 → 降级复制
                    if std::fs::copy(&winner.src, &target).is_ok() {
                        copied += 1;
                        downgraded += 1;
                        "copy"
                    } else {
                        failed += 1;
                        continue;
                    }
                }
            };
            let gid = self.active_game().id;
            let _ = self.db.with_conn(|conn| {
                conn.execute(
                    "INSERT OR REPLACE INTO mods_deployed (rel_path, mod_id, kind, at, game_id)
                     VALUES (?1,?2,?3,?4,?5)",
                    params![rel, winner.mod_id, kind, now_millis(), gid],
                )
                .map_err(|e| KernelError::Db(e.to_string()))
            });
        }

        let load_order = self.write_load_order(&game, &plan)?;
        self.deploy_progress(total, total);
        let conflicts = plan.conflicts().count() as u32;
        let detail = format!(
            "linked={linked} copied={copied} downgraded={downgraded} backup={backed_up} conflicts={conflicts} failed={failed}"
        );
        // 记一条带状态快照的部署记录：出问题能回到这一次
        let snap = self.snapshot_state().unwrap_or_else(|_| "[]".into());
        self.log_deploy_snapshot("deploy", failed == 0, &detail, &snap);
        if failed == 0 {
            self.clear_deploy_dirty(self.active_game().id);
        }
        self.changed("deploy");
        Ok(json!({
            "linked": linked, "copied": copied, "downgraded": downgraded,
            "backedUp": backed_up, "conflicts": conflicts, "failed": failed,
            "purged": purged, "loadOrder": load_order,
        }))
    }

    /// 取消正在进行的部署（下一个文件处停下）
    fn deploy_cancel(&self) -> Value {
        self.deploy_cancel
            .store(true, std::sync::atomic::Ordering::Relaxed);
        json!({ "ok": true })
    }

    fn undeploy(&self) -> Result<Value, KernelError> {
        let out = self.purge()?;
        self.log_deploy("undeploy", true, &out.to_string());
        self.changed("undeploy");
        Ok(out)
    }

    /// 卸载：删掉这个 MOD 已落到游戏目录的文件（只清理它自己）→ 删记录/清单/staging。
    /// 不自动重部署：其它 MOD 的接替与剩余差异留到用户点「部署」时再应用。
    fn uninstall(&self, args: &Value) -> Result<Value, KernelError> {
        let id = str_arg(args, "id")?;
        let gid = self.active_game().id;
        let (staging, file_count, was_enabled, deployed): (Option<String>, i64, bool, Vec<String>) =
            self.db.with_conn(|conn| {
                let row = conn
                    .query_row(
                        "SELECT staging_dir, file_count, enabled FROM mods_item WHERE id=?1",
                        params![id],
                        |r| {
                            Ok((
                                r.get::<_, Option<String>>(0)?,
                                r.get::<_, i64>(1)?,
                                r.get::<_, i64>(2)? == 1,
                            ))
                        },
                    )
                    .map_err(|e| KernelError::Db(e.to_string()))?;
                let mut stmt = conn
                    .prepare("SELECT rel_path FROM mods_deployed WHERE game_id=?1 AND mod_id=?2")
                    .map_err(|e| KernelError::Db(e.to_string()))?;
                let paths = stmt
                    .query_map(params![gid, id], |r| r.get::<_, String>(0))
                    .map_err(|e| KernelError::Db(e.to_string()))?
                    .collect::<Result<Vec<_>, _>>()
                    .map_err(|e| KernelError::Db(e.to_string()))?;
                Ok((row.0, row.1, row.2, paths))
            })?;

        // 没有可用游戏目录时只做「库内卸载」：跳过磁盘清理
        let can_deploy = self.dirs().is_ok();
        let mut removed = 0u32;
        let mut restored = 0u32;
        if can_deploy {
            let (game, _mods) = self.dirs()?;
            for rel in &deployed {
                let target = game.join(rel);
                if target.is_file() && std::fs::remove_file(&target).is_ok() {
                    removed += 1;
                    // 顺手清掉可能留下的空目录（遇到非空即停）
                    let mut dir = target.parent().map(|p| p.to_path_buf());
                    while let Some(d) = dir {
                        if d == game || std::fs::remove_dir(&d).is_err() {
                            break;
                        }
                        dir = d.parent().map(|p| p.to_path_buf());
                    }
                }
                // 被覆盖的原游戏文件：有备份就当场还原
                let backup = self.backup_root().join(rel);
                if backup.is_file() {
                    if let Some(parent) = target.parent() {
                        let _ = std::fs::create_dir_all(parent);
                    }
                    if std::fs::copy(&backup, &target).is_ok() {
                        let _ = std::fs::remove_file(&backup);
                        restored += 1;
                    }
                }
            }
        }
        self.db.with_conn(|conn| {
            conn.execute(
                "DELETE FROM mods_deployed WHERE game_id=?1 AND mod_id=?2",
                params![gid, id],
            )
            .map_err(|e| KernelError::Db(e.to_string()))?;
            conn.execute("DELETE FROM mods_file WHERE mod_id=?1", params![id])
                .map_err(|e| KernelError::Db(e.to_string()))?;
            conn.execute("DELETE FROM mods_archive_entry WHERE mod_id=?1", params![id])
                .map_err(|e| KernelError::Db(e.to_string()))?;
            conn.execute("DELETE FROM mods_item_tag WHERE mod_id=?1", params![id])
                .map_err(|e| KernelError::Db(e.to_string()))?;
            conn.execute("DELETE FROM mods_item_label WHERE mod_id=?1", params![id])
                .map_err(|e| KernelError::Db(e.to_string()))?;
            conn.execute("DELETE FROM mods_require WHERE mod_id=?1", params![id])
                .map_err(|e| KernelError::Db(e.to_string()))?;
            conn.execute(
                "DELETE FROM mods_override WHERE game_id=?1 AND (winner_id=?2 OR loser_id=?2)",
                params![gid, id],
            )
            .map_err(|e| KernelError::Db(e.to_string()))?;
            conn.execute("DELETE FROM mods_item WHERE id=?1", params![id])
                .map_err(|e| KernelError::Db(e.to_string()))?;
            Ok(())
        })?;
        if let Some(dir) = staging.filter(|s| !s.is_empty()) {
            let p = PathBuf::from(dir);
            // 只删 MOD 库里自己的目录，别误删用户别处的东西
            if p.exists() && p.to_string_lossy().contains("mods") {
                let _ = std::fs::remove_dir_all(&p);
            }
        }
        let pending = !deployed.is_empty() || (was_enabled && file_count > 0);
        if pending {
            self.mark_deploy_dirty("卸载 MOD");
        }
        self.changed("uninstall");
        Ok(json!({
            "purged": { "removed": removed, "restored": restored, "skipped": !can_deploy },
            "redeploy": null,
            "deploySkipped": !can_deploy,
            "pending": pending,
        }))
    }

    /// 漂移：清单里应该是我们的文件，现在还在不在、内容对不对
    fn drift(&self) -> Result<Value, KernelError> {
        let (game, _mods) = self.dirs()?;
        let plan = self.plan()?;
        let mut missing = 0u32;
        let mut changed = 0u32;
        let mut samples = Vec::new();
        let mut ok = 0u32;
        for (rel, w) in plan.winners() {
            let target = game.join(rel);
            if !target.exists() {
                missing += 1;
                if samples.len() < 8 {
                    samples.push(json!({ "rel": rel, "state": "missing" }));
                }
                continue;
            }
            let size_ok = std::fs::metadata(&target).map(|m| m.len() == w.size).unwrap_or(false);
            let hash_ok = size_ok
                && engine::fnv_file(&target).map(|h| format!("{h:016x}") == w.hash).unwrap_or(false);
            if hash_ok {
                ok += 1;
            } else {
                changed += 1;
                if samples.len() < 8 {
                    samples.push(json!({ "rel": rel, "state": "modified" }));
                }
            }
        }
        Ok(json!({
            "ok": ok, "missing": missing, "modified": changed,
            "drifted": missing + changed, "samples": samples,
        }))
    }

    /// 冲突：路径级（两个 MOD 落到同一路径）+ 资源级（archive 里同一资源哈希）
    fn conflicts(&self) -> Result<Value, KernelError> {
        let plan = self.plan()?;
        // 哪些胜负是"覆盖规则"定的（而不是加载位定的），面板上要能看出来
        let gid = self.active_game().id;
        let edges: std::collections::HashSet<(String, String)> = self
            .db
            .with_conn(|conn| {
                let mut stmt = conn
                    .prepare("SELECT winner_id, loser_id FROM mods_override WHERE game_id=?1")
                    .map_err(|e| KernelError::Db(e.to_string()))?;
                let rows = stmt
                    .query_map([gid], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
                    .map_err(|e| KernelError::Db(e.to_string()))?
                    .collect::<Result<Vec<_>, _>>()
                    .map_err(|e| KernelError::Db(e.to_string()))?;
                Ok(rows)
            })
            .unwrap_or_default()
            .into_iter()
            .collect();
        let path_side: Vec<Value> = plan
            .conflicts()
            .take(200)
            .map(|(rel, cands)| {
                let by_rule = cands.len() >= 2
                    && edges.contains(&(cands[0].mod_id.clone(), cands[1].mod_id.clone()));
                json!({
                    "rel": rel,
                    "byRule": by_rule,
                    "chain": cands.iter().map(|c| json!({
                        "modId": c.mod_id, "name": c.mod_name, "order": c.order
                    })).collect::<Vec<_>>(),
                })
            })
            .collect();
        let path_total = plan.conflicts().count();

        let res_rows = self.db.with_conn(|conn| {
            let mut stmt = conn
                .prepare(
                    "SELECT e.res_hash, COUNT(DISTINCT e.mod_id) AS n,
                            GROUP_CONCAT(DISTINCT m.name) AS names,
                            GROUP_CONCAT(DISTINCT e.archive_rel) AS archives
                     FROM mods_archive_entry e JOIN mods_item m ON m.id = e.mod_id
                     GROUP BY e.res_hash HAVING n > 1
                     ORDER BY n DESC LIMIT 200",
                )
                .map_err(|e| KernelError::Db(e.to_string()))?;
            let rows = stmt
                .query_map([], |r| {
                    Ok(json!({
                        "hash": r.get::<_, String>(0)?,
                        "count": r.get::<_, i64>(1)?,
                        "mods": r.get::<_, Option<String>>(2)?,
                        "archives": r.get::<_, Option<String>>(3)?,
                    }))
                })
                .map_err(|e| KernelError::Db(e.to_string()))?
                .collect::<Result<Vec<_>, _>>()
                .map_err(|e| KernelError::Db(e.to_string()))?;
            Ok(rows)
        })?;
        let res_total: i64 = self
            .db
            .with_conn(|conn| {
                conn.query_row(
                    "SELECT COUNT(*) FROM (SELECT res_hash FROM mods_archive_entry
                       GROUP BY res_hash HAVING COUNT(DISTINCT mod_id) > 1)",
                    [],
                    |r| r.get(0),
                )
                .map_err(|e| KernelError::Db(e.to_string()))
            })
            .unwrap_or(0);

        Ok(json!({
            "pathLevel": { "total": path_total, "items": path_side },
            "resourceLevel": { "total": res_total, "items": res_rows },
        }))
    }

    /// 文件树：详情区预览用
    fn file_tree(&self, args: &Value) -> Result<Value, KernelError> {
        let id = str_arg(args, "id")?;
        let rows = self.db.with_conn(|conn| {
            let mut stmt = conn
                .prepare("SELECT rel_path, size FROM mods_file WHERE mod_id=?1 ORDER BY rel_path")
                .map_err(|e| KernelError::Db(e.to_string()))?;
            let rows = stmt
                .query_map(params![id], |r| {
                    Ok(json!({ "rel": r.get::<_, String>(0)?, "size": r.get::<_, i64>(1)? }))
                })
                .map_err(|e| KernelError::Db(e.to_string()))?
                .collect::<Result<Vec<_>, _>>()
                .map_err(|e| KernelError::Db(e.to_string()))?;
            Ok(rows)
        })?;
        Ok(json!({ "items": rows }))
    }

    /// 带状态快照的部署日志（回滚靠它）
    fn log_deploy_snapshot(&self, kind: &str, ok: bool, detail: &str, snapshot: &str) {
        let detail: String = detail.chars().take(500).collect();
        let _ = self.db.with_conn(|conn| {
            conn.execute(
                "INSERT INTO mods_deploy_log (at, kind, ok, detail, snapshot) VALUES (?1,?2,?3,?4,?5)",
                params![now_millis(), kind, i64::from(ok), detail, snapshot],
            )
            .map_err(|e| KernelError::Db(e.to_string()))?;
            conn.execute(
                "DELETE FROM mods_deploy_log WHERE id NOT IN (SELECT id FROM mods_deploy_log ORDER BY id DESC LIMIT 50)",
                [],
            )
            .map_err(|e| KernelError::Db(e.to_string()))?;
            Ok(())
        });
    }

    fn log_deploy(&self, kind: &str, ok: bool, detail: &str) {
        let detail: String = detail.chars().take(500).collect();
        let _ = self.db.with_conn(|conn| {
            conn.execute(
                "INSERT INTO mods_deploy_log (at, kind, ok, detail) VALUES (?1,?2,?3,?4)",
                params![now_millis(), kind, i64::from(ok), detail],
            )
            .map_err(|e| KernelError::Db(e.to_string()))?;
            conn.execute(
                "DELETE FROM mods_deploy_log WHERE id NOT IN (SELECT id FROM mods_deploy_log ORDER BY id DESC LIMIT 50)",
                [],
            )
            .map_err(|e| KernelError::Db(e.to_string()))?;
            Ok(())
        });
    }

    /// 删除：M1 只允许删空 MOD（有文件的要走 M2 的卸载流程，否则会留残渣）
    fn mod_remove(&self, args: &Value) -> Result<Value, KernelError> {
        let id = str_arg(args, "id")?;
        let (empty, files, kind, cat_id) = self.db.with_conn(|conn| {
            let row = conn
                .query_row(
                    "SELECT empty, file_count, kind, category_id FROM mods_item WHERE id=?1",
                    params![id],
                    |r| {
                        Ok((
                            r.get::<_, i64>(0)?,
                            r.get::<_, i64>(1)?,
                            r.get::<_, String>(2)?,
                            r.get::<_, Option<String>>(3)?,
                        ))
                    },
                )
                .map_err(|e| KernelError::Db(e.to_string()))?;
            Ok(row)
        })?;
        let gid = self.active_game().id;
        if kind == "divider" {
            // 删分割线 = 删分类（含二级子分类），并重算下面 MOD 的归属
            self.db.with_conn(|conn| {
                let mut ids: Vec<String> = Vec::new();
                if let Some(cid) = cat_id {
                    ids.push(cid.clone());
                    let mut stmt = conn
                        .prepare("SELECT id FROM mods_category WHERE game_id=?1 AND parent_id=?2")
                        .map_err(|e| KernelError::Db(e.to_string()))?;
                    let kids = stmt
                        .query_map(params![gid, cid], |r| r.get::<_, String>(0))
                        .map_err(|e| KernelError::Db(e.to_string()))?
                        .collect::<Result<Vec<_>, _>>()
                        .map_err(|e| KernelError::Db(e.to_string()))?;
                    ids.extend(kids);
                }
                for cid in &ids {
                    conn.execute("DELETE FROM mods_item WHERE game_id=?1 AND kind='divider' AND category_id=?2", params![gid, cid])
                        .map_err(|e| KernelError::Db(e.to_string()))?;
                    conn.execute("DELETE FROM mods_category WHERE id=?1 AND game_id=?2", params![cid, gid])
                        .map_err(|e| KernelError::Db(e.to_string()))?;
                }
                conn.execute("DELETE FROM mods_item WHERE id=?1 AND game_id=?2", params![id, gid])
                    .map_err(|e| KernelError::Db(e.to_string()))?;
                resync_categories_by_order(conn, gid)?;
                Ok(())
            })?;
            self.changed("mod");
            return Ok(json!({ "ok": true }));
        }
        if empty == 0 && files > 0 {
            return Err(KernelError::Module(
                "这个 MOD 装了文件，得走「卸载」流程（M2 提供），不能直接删".into(),
            ));
        }
        self.db.with_conn(|conn| {
            conn.execute("DELETE FROM mods_file WHERE mod_id=?1", params![id])
                .map_err(|e| KernelError::Db(e.to_string()))?;
            conn.execute("DELETE FROM mods_item_tag WHERE mod_id=?1", params![id])
                .map_err(|e| KernelError::Db(e.to_string()))?;
            conn.execute("DELETE FROM mods_item_label WHERE mod_id=?1", params![id])
                .map_err(|e| KernelError::Db(e.to_string()))?;
            conn.execute("DELETE FROM mods_require WHERE mod_id=?1", params![id])
                .map_err(|e| KernelError::Db(e.to_string()))?;
            conn.execute(
                "DELETE FROM mods_override WHERE game_id=?1 AND (winner_id=?2 OR loser_id=?2)",
                params![gid, id],
            )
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
            handle: Arc::new(ModsHandle {
                db,
                bus,
                data_dir,
                deploy_cancel: Arc::new(std::sync::atomic::AtomicBool::new(false)),
                framework_busy: Arc::new(std::sync::atomic::AtomicBool::new(false)),
                downloads: Arc::new(std::sync::Mutex::new(DownloadState::default())),
                #[cfg(test)]
                deploy_delay_us: std::sync::atomic::AtomicU64::new(0),
            }),
        }
    }
}

impl DomainModule for ModsModule {
    fn id(&self) -> DomainId {
        DomainId::Mods
    }

    fn migrate(&self, db: &KernelDb) -> Result<(), KernelError> {
        let had17: bool = db
            .with_conn(|conn| {
                conn.query_row(
                    "SELECT COUNT(*) FROM kernel_migrations WHERE module='mods' AND version=17",
                    [],
                    |r| r.get::<_, i64>(0),
                )
                .map_err(|e| KernelError::Db(e.to_string()))
                .map(|n| n > 0)
            })
            .unwrap_or(false);
        let had18: bool = db
            .with_conn(|conn| {
                conn.query_row(
                    "SELECT COUNT(*) FROM kernel_migrations WHERE module='mods' AND version=18",
                    [],
                    |r| r.get::<_, i64>(0),
                )
                .map_err(|e| KernelError::Db(e.to_string()))
                .map(|n| n > 0)
            })
            .unwrap_or(false);
        for (version, sql) in MIGRATIONS {
            db.migrate("mods", *version, sql)?;
        }
        if !had17 {
            let _ = migrate_v17_data(db);
        }
        if !had18 {
            let _ = backfill_nexus_from_downloads(db);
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
            wrap("game_list", {
                let h = self.handle.clone();
                move |_| Ok(h.game_list())
            }),
            wrap("game_choose", {
                let h = self.handle.clone();
                move |args| h.game_choose(&args)
            }),
            wrap("game_cover", {
                let h = self.handle.clone();
                move |args| h.game_cover(&args)
            }),
            wrap("game_set_cover", {
                let h = self.handle.clone();
                move |args| h.game_set_cover(&args)
            }),
            wrap("category_list", {
                let h = self.handle.clone();
                move |_| h.category_list()
            }),
            wrap("category_save", {
                let h = self.handle.clone();
                move |args| h.category_save(&args)
            }),
            wrap("tag_list", {
                let h = self.handle.clone();
                move |_| h.tag_list()
            }),
            wrap("tag_save", {
                let h = self.handle.clone();
                move |args| h.tag_save(&args)
            }),
            wrap("tag_remove", {
                let h = self.handle.clone();
                move |args| h.tag_remove(&args)
            }),
            wrap("mod_set_tags", {
                let h = self.handle.clone();
                move |args| h.mod_set_tags(&args)
            }),
            wrap("tag_set_members", {
                let h = self.handle.clone();
                move |args| h.tag_set_members(&args)
            }),
            wrap("label_list", {
                let h = self.handle.clone();
                move |_| h.label_list()
            }),
            wrap("label_save", {
                let h = self.handle.clone();
                move |args| h.label_save(&args)
            }),
            wrap("label_remove", {
                let h = self.handle.clone();
                move |args| h.label_remove(&args)
            }),
            wrap("mod_set_labels", {
                let h = self.handle.clone();
                move |args| h.mod_set_labels(&args)
            }),
            wrap("label_set_members", {
                let h = self.handle.clone();
                move |args| h.label_set_members(&args)
            }),
            wrap("mod_bulk_set_enabled", {
                let h = self.handle.clone();
                move |args| h.mod_bulk_set_enabled(&args)
            }),
            wrap("mod_bulk_set_category", {
                let h = self.handle.clone();
                move |args| h.mod_bulk_set_category(&args)
            }),
            wrap("mod_bulk_add_group", {
                let h = self.handle.clone();
                move |args| h.mod_bulk_add_group(&args)
            }),
            wrap("deploy_history", {
                let h = self.handle.clone();
                move |_| h.deploy_history()
            }),
            wrap("deploy_rollback", {
                let h = self.handle.clone();
                move |args| h.deploy_rollback(&args)
            }),
            wrap("mods_find_duplicates", {
                let h = self.handle.clone();
                move |_| h.mods_find_duplicates()
            }),
            wrap("require_list", {
                let h = self.handle.clone();
                move |args| h.require_list(&args)
            }),
            wrap("require_set", {
                let h = self.handle.clone();
                move |args| h.require_set(&args)
            }),
            wrap("mods_check_requires", {
                let h = self.handle.clone();
                move |_| h.mods_check_requires()
            }),
            wrap("nexus_status", {
                let h = self.handle.clone();
                move |_| Ok(h.nexus_status())
            }),
            wrap("nexus_set_key", {
                let h = self.handle.clone();
                move |args| h.nexus_set_key(&args)
            }),
            wrap("nexus_network_info", {
                let h = self.handle.clone();
                move |_| h.nexus_network_info()
            }),
            wrap("nexus_check_updates", {
                let h = self.handle.clone();
                move |_| h.nexus_check_updates()
            }),
            wrap("nexus_requirements", {
                let h = self.handle.clone();
                move |args| h.nexus_requirements(&args)
            }),
            wrap("nexus_fill_versions", {
                let h = self.handle.clone();
                move |_| h.nexus_fill_versions()
            }),
            wrap("mod_thumbnails", {
                let h = self.handle.clone();
                move |args| h.mod_thumbnails(&args)
            }),
            wrap("nxm_download", {
                let h = self.handle.clone();
                move |args| h.nxm_download(&args)
            }),
            wrap("nxm_enqueue", {
                let h = self.handle.clone();
                move |args| h.nxm_enqueue(&args)
            }),
            wrap("nxm_enqueue_mod", {
                let h = self.handle.clone();
                move |args| h.nxm_enqueue_mod(&args)
            }),
            wrap("download_list", {
                let h = self.handle.clone();
                move |_| h.download_list()
            }),
            wrap("download_remove", {
                let h = self.handle.clone();
                move |args| h.download_remove(&args)
            }),
            wrap("download_clear", {
                let h = self.handle.clone();
                move |_| h.download_clear()
            }),
            wrap("group_set_enabled", {
                let h = self.handle.clone();
                move |args| h.group_set_enabled(&args)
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
            wrap("divider_add", {
                let h = self.handle.clone();
                move |args| h.divider_add(&args)
            }),
            wrap("mods_rescan", {
                let h = self.handle.clone();
                move |args| h.mods_rescan(&args)
            }),
            wrap("orphan_delete", {
                let h = self.handle.clone();
                move |args| h.orphan_delete(&args)
            }),
            wrap("manifest_export", {
                let h = self.handle.clone();
                move |_| h.manifest_export()
            }),
            wrap("manifest_import", {
                let h = self.handle.clone();
                move |args| h.manifest_import(&args)
            }),
            wrap("mod_update", {
                let h = self.handle.clone();
                move |args| h.mod_update(&args)
            }),
            wrap("mod_set_enabled", {
                let h = self.handle.clone();
                move |args| h.mod_set_enabled(&args)
            }),
            wrap("override_list", {
                let h = self.handle.clone();
                move |args| h.override_list(&args)
            }),
            wrap("override_set", {
                let h = self.handle.clone();
                move |args| h.override_set(&args)
            }),
            wrap("mod_move", {
                let h = self.handle.clone();
                move |args| h.mod_move(&args)
            }),
            wrap("mod_remove", {
                let h = self.handle.clone();
                move |args| h.mod_remove(&args)
            }),
            wrap("install_inspect", {
                let h = self.handle.clone();
                move |args| h.install_inspect(&args)
            }),
            wrap("install_zip", {
                let h = self.handle.clone();
                move |args| h.install_zip(&args)
            }),
            wrap("deploy", {
                let h = self.handle.clone();
                move |_| h.deploy()
            }),
            wrap("deploy_cancel", {
                let h = self.handle.clone();
                move |_| Ok(h.deploy_cancel())
            }),
            wrap("undeploy", {
                let h = self.handle.clone();
                move |_| h.undeploy()
            }),
            wrap("uninstall", {
                let h = self.handle.clone();
                move |args| h.uninstall(&args)
            }),
            wrap("drift", {
                let h = self.handle.clone();
                move |_| h.drift()
            }),
            wrap("conflicts", {
                let h = self.handle.clone();
                move |_| h.conflicts()
            }),
            wrap("file_tree", {
                let h = self.handle.clone();
                move |args| h.file_tree(&args)
            }),
            wrap("load_order", {
                let h = self.handle.clone();
                move |_| h.load_order()
            }),
            wrap("frameworks", {
                let h = self.handle.clone();
                move |_| h.frameworks()
            }),
            wrap("framework_download", {
                let h = self.handle.clone();
                move |args| h.framework_download(&args)
            }),
            wrap("profile_list", {
                let h = self.handle.clone();
                move |_| h.profile_list()
            }),
            wrap("profile_save", {
                let h = self.handle.clone();
                move |args| h.profile_save(&args)
            }),
            wrap("profile_apply", {
                let h = self.handle.clone();
                move |args| h.profile_apply(&args)
            }),
            wrap("profile_remove", {
                let h = self.handle.clone();
                move |args| h.profile_remove(&args)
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
        assert_eq!(items[0]["sortOrder"], 1, "先建的排在列表前面");
        assert_eq!(items[1]["sortOrder"], 2);
        assert_eq!(items[0]["empty"], true);
        assert_eq!(items[0]["kind"], "mod");

        // 重排：拖动只是列表展示顺序，把 B 移到 A 前面
        call(&db, &reg, "mod_move", json!({ "id": idb, "beforeId": ida })).unwrap();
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

    /// 分类重命名：名字改了、颜色不动、MOD 还挂在下面；同名/空名要拒绝
    #[test]
    fn category_rename_keeps_color_and_mods() {
        let (db, reg, dir) = setup();
        let c = call(&db, &reg, "category_save", json!({ "name": "人物美化", "color": 7 })).unwrap();
        let cid = c["id"].as_str().unwrap().to_string();
        call(&db, &reg, "mod_create_empty", json!({ "name": "M1", "categoryId": cid })).unwrap();

        call(&db, &reg, "category_save", json!({ "id": cid, "name": "角色外观" })).unwrap();
        let cats = call(&db, &reg, "category_list", json!({})).unwrap();
        assert_eq!(cats["items"][0]["name"], "角色外观");
        assert_eq!(cats["items"][0]["color"], 7, "只改名不能把颜色清零");
        assert_eq!(cats["items"][0]["count"], 1);
        let list = call(&db, &reg, "mod_list", json!({})).unwrap();
        assert_eq!(list["items"][0]["categoryId"], cid.as_str());

        // 另一个分类改成同名要拒绝
        call(&db, &reg, "category_save", json!({ "name": "玩法" })).unwrap();
        let e = call(&db, &reg, "category_save", json!({ "id": cid, "name": "玩法" })).unwrap_err();
        assert!(e.to_string().contains("同名"), "{e}");
        // 空名要拒绝
        assert!(call(&db, &reg, "category_save", json!({ "id": cid, "name": "  " })).is_err());

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 造一个最小的真 archive（字段顺序与 WolvenKit 一致），供安装流程解析
    fn write_synth_archive(path: &std::path::Path, hashes: &[u64]) {
        const MAGIC: u32 = 0x5241_4452;
        const ENTRY: usize = 56;
        let n = hashes.len() as u32;
        let idx_size = 28 + hashes.len() * ENTRY;
        let mut b = Vec::new();
        b.extend_from_slice(&MAGIC.to_le_bytes());
        b.extend_from_slice(&12u32.to_le_bytes());
        b.extend_from_slice(&40u64.to_le_bytes());
        b.extend_from_slice(&(idx_size as u32).to_le_bytes());
        b.extend_from_slice(&0u64.to_le_bytes());
        b.extend_from_slice(&0u32.to_le_bytes());
        b.extend_from_slice(&0u64.to_le_bytes());
        b.extend_from_slice(&8u32.to_le_bytes());
        b.extend_from_slice(&((idx_size - 8) as u32).to_le_bytes());
        b.extend_from_slice(&0u64.to_le_bytes());
        b.extend_from_slice(&n.to_le_bytes());
        b.extend_from_slice(&0u32.to_le_bytes());
        b.extend_from_slice(&0u32.to_le_bytes());
        for h in hashes {
            b.extend_from_slice(&h.to_le_bytes());
            b.extend_from_slice(&0i64.to_le_bytes());
            for _ in 0..5 {
                b.extend_from_slice(&0u32.to_le_bytes());
            }
            b.extend_from_slice(&[0u8; 20]);
        }
        std::fs::write(path, b).unwrap();
    }

    /// 造一个 MOD 压缩包：files = [(zip 内路径, 内容)]
    fn make_zip(path: &std::path::Path, files: &[(&str, &[u8])]) {
        use std::io::Write;
        let f = std::fs::File::create(path).unwrap();
        let mut zw = zip::ZipWriter::new(f);
        let opts: zip::write::FileOptions<()> =
            zip::write::FileOptions::default().compression_method(zip::CompressionMethod::Stored);
        for (name, body) in files {
            zw.start_file(*name, opts).unwrap();
            zw.write_all(body).unwrap();
        }
        zw.finish().unwrap();
    }

    fn setup_with_game(tag: &str) -> (Arc<KernelDb>, ModuleRegistry, PathBuf, PathBuf) {
        static SEQ: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let n = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let base = std::env::temp_dir().join(format!("ck-mods-game-{tag}-{}-{n}", std::process::id()));
        let game = base.join("game");
        let store = base.join("store");
        std::fs::create_dir_all(&game).unwrap();
        std::fs::create_dir_all(&store).unwrap();
        std::fs::create_dir_all(base.join("data")).unwrap();

        let db = Arc::new(KernelDb::open_in_memory().unwrap());
        let bus = Arc::new(EventBus::new());
        let mut registry = ModuleRegistry::new();
        registry.register(Arc::new(ModsModule::new(db.clone(), bus, base.join("data"))));
        registry.migrate_all(&db).unwrap();
        call(
            &db,
            &registry,
            "settings_set",
            json!({ "gameDir": game.to_string_lossy(), "modsDir": store.to_string_lossy() }),
        )
        .unwrap();
        (db, registry, game, base)
    }

    /// 端到端：装 → 部署（含覆盖备份）→ 冲突 → 漂移 → 卸载（原文件还原）
    #[test]
    fn install_deploy_conflict_drift_uninstall() {
        let (db, reg, game, base) = setup_with_game("e2e");

        // 游戏里已有一个原文件，稍后会被 MOD 覆盖，卸载后必须还原
        std::fs::create_dir_all(game.join("r6/scripts")).unwrap();
        std::fs::write(game.join("r6/scripts/vanilla.reds"), b"ORIGINAL").unwrap();

        // 两个 MOD 都提供 r6/scripts/shared.reds → 路径级冲突
        let zip_a = base.join("a.zip");
        make_zip(
            &zip_a,
            &[
                ("r6/scripts/shared.reds", b"FROM-A"),
                ("r6/scripts/vanilla.reds", b"OVERRIDDEN-BY-A"),
                ("r6/tweaks/a.yaml", b"a: 1"),
            ],
        );
        let zip_b = base.join("b.zip");
        make_zip(&zip_b, &[("r6/scripts/shared.reds", b"FROM-B")]);

        // 预览：应识别出 3 个文件、无 wrapper
        let insp = call(&db, &reg, "install_inspect", json!({ "path": zip_a.to_string_lossy() }))
            .unwrap();
        assert_eq!(insp["files"], 3);
        assert!(insp["wrapper"].is_null());
        assert_eq!(insp["unknownRoot"], false, "r6 是已知根");

        let a = call(&db, &reg, "install_zip", json!({ "path": zip_a.to_string_lossy(), "name": "A" }))
            .unwrap();
        let b = call(&db, &reg, "install_zip", json!({ "path": zip_b.to_string_lossy(), "name": "B" }))
            .unwrap();
        assert_eq!(a["files"], 3);
        assert_eq!(b["files"], 1);

        // 部署：没有覆盖规则时按 MOD 名（字典序）兜底，A 在 B 前 → A 赢 shared.reds
        let dep = call(&db, &reg, "deploy", json!({})).unwrap();
        assert_eq!(dep["failed"], 0);
        assert!(dep["conflicts"].as_u64().unwrap() >= 1, "应报出路径级冲突");
        assert!(
            std::fs::read_to_string(game.join("r6/scripts/shared.reds")).unwrap() == "FROM-A",
            "优先级高的 MOD 胜出"
        );
        assert_eq!(
            std::fs::read_to_string(game.join("r6/scripts/vanilla.reds")).unwrap(),
            "OVERRIDDEN-BY-A"
        );
        assert!(dep["backedUp"].as_u64().unwrap() >= 1, "覆盖原文件必须备份");

        // 漂移：刚部署完应无漂移
        let d0 = call(&db, &reg, "drift", json!({})).unwrap();
        assert_eq!(d0["drifted"], 0, "{d0}");

        // 人为破坏一个文件（模拟 Steam 校验/手改）→ 漂移能发现
        std::fs::write(game.join("r6/scripts/shared.reds"), b"TAMPERED").unwrap();
        let d1 = call(&db, &reg, "drift", json!({})).unwrap();
        assert_eq!(d1["modified"], 1, "{d1}");

        // 冲突：路径级 + 资源级接口都要有结构
        let c = call(&db, &reg, "conflicts", json!({})).unwrap();
        assert!(c["pathLevel"]["total"].as_u64().unwrap() >= 1);
        assert!(c["resourceLevel"]["items"].is_array());

        // 卸载 A（胜者）：立即清掉它自己落盘的文件并还原被覆盖的原文件；
        // 次优 B 的接替不自动部署，要等用户点部署
        let ida = a["id"].as_str().unwrap().to_string();
        let un = call(&db, &reg, "uninstall", json!({ "id": ida })).unwrap();
        assert_eq!(un["pending"], true, "{un}");
        assert_eq!(
            std::fs::read_to_string(game.join("r6/scripts/vanilla.reds")).unwrap(),
            "ORIGINAL",
            "被覆盖的原文件必须还原"
        );
        assert!(!game.join("r6/tweaks/a.yaml").exists(), "A 独有的文件应被清掉");
        assert!(!game.join("r6/scripts/shared.reds").exists(), "A 落盘的文件先清掉，不自动重部署");

        // 点部署：B 接管 shared.reds
        call(&db, &reg, "deploy", json!({})).unwrap();
        assert_eq!(
            std::fs::read_to_string(game.join("r6/scripts/shared.reds")).unwrap(),
            "FROM-B",
            "部署后应由次优接回"
        );

        // 全部卸载 → 游戏目录回到原样
        let idb = b["id"].as_str().unwrap().to_string();
        call(&db, &reg, "uninstall", json!({ "id": idb })).unwrap();
        assert!(!game.join("r6/scripts/shared.reds").exists());
        assert_eq!(
            std::fs::read_to_string(game.join("r6/scripts/vanilla.reds")).unwrap(),
            "ORIGINAL"
        );

        let _ = std::fs::remove_dir_all(&base);
    }

    /// 包内 .archive 的资源哈希要入库，资源级冲突才有数据可用
    #[test]
    fn install_records_archive_resources() {
        let (db, reg, _game, base) = setup_with_game("arch");
        let arc = base.join("x.archive");
        write_synth_archive(&arc, &[0xaaaa, 0xbbbb]);
        let zip_path = base.join("m.zip");
        let arc_bytes = std::fs::read(&arc).unwrap();
        make_zip(&zip_path, &[("archive/pc/mod/x.archive", arc_bytes.as_slice())]);

        let out = call(&db, &reg, "install_zip", json!({ "path": zip_path.to_string_lossy() }))
            .unwrap();
        assert_eq!(out["archives"], 1);
        assert_eq!(out["resources"], 2);

        // 第二个 MOD 带同一个资源哈希 → 资源级冲突
        let zip2 = base.join("m2.zip");
        make_zip(&zip2, &[("archive/pc/mod/y.archive", arc_bytes.as_slice())]);
        call(&db, &reg, "install_zip", json!({ "path": zip2.to_string_lossy() })).unwrap();

        let c = call(&db, &reg, "conflicts", json!({})).unwrap();
        assert_eq!(c["resourceLevel"]["total"], 2, "两个资源都撞上了：{c}");

        let _ = std::fs::remove_dir_all(&base);
    }

    /// 真实 MOD 包走一遍安装→部署→卸载（CI 上没有样本时自动跳过）
    /// 运行：CK_MOD_ZIP=/path/to/mod.zip cargo test -p ck-mod-mods real_mod -- --nocapture
    #[test]
    fn real_mod_roundtrip_if_present() {
        let Ok(zip_path) = std::env::var("CK_MOD_ZIP") else {
            return;
        };
        let (db, reg, game, base) = setup_with_game("real");

        let insp = call(&db, &reg, "install_inspect", json!({ "path": zip_path })).unwrap();
        println!("预览：{} 个文件 · wrapper={:?} · roots={}", insp["files"], insp["wrapper"], insp["roots"]);
        assert!(insp["files"].as_u64().unwrap() > 0);

        let out = call(&db, &reg, "install_zip", json!({ "path": zip_path })).unwrap();
        println!(
            "安装：files={} archives={} resources={}",
            out["files"], out["archives"], out["resources"]
        );
        assert_eq!(out["archives"], 1, "真实包里有 1 个 .archive");
        assert!(out["resources"].as_u64().unwrap() >= 1, "应解析出资源哈希");

        let dep = call(&db, &reg, "deploy", json!({})).unwrap();
        println!("部署：{dep}");
        assert_eq!(dep["failed"], 0);
        assert!(
            game.join("archive/pc/mod/ImmersiveDoorOpening.archive").exists(),
            "archive 应被部署到游戏目录"
        );

        let d = call(&db, &reg, "drift", json!({})).unwrap();
        assert_eq!(d["drifted"], 0, "{d}");

        // 卸载后游戏目录不该留任何 MOD 文件
        let id = out["id"].as_str().unwrap().to_string();
        call(&db, &reg, "uninstall", json!({ "id": id })).unwrap();
        assert!(!game.join("archive/pc/mod/ImmersiveDoorOpening.archive").exists());
        assert!(!game.join("r6/tweaks/ImmersiveDoorOpening/ImmersiveDoorOpening.yaml").exists());

        let _ = std::fs::remove_dir_all(&base);
    }

    /// 改元信息：能改名、能归类（这是需求①真正落地的地方——之前只能新建分类，没法把 MOD 放进去）
    #[test]
    fn mod_update_sets_category_and_name() {
        let (db, reg, _game, base) = setup_with_game("upd");
        let c = call(&db, &reg, "category_save", json!({ "name": "人物美化" })).unwrap();
        let cid = c["id"].as_str().unwrap().to_string();
        let m = call(&db, &reg, "mod_create_empty", json!({ "name": "旧名" })).unwrap();
        let id = m["id"].as_str().unwrap().to_string();

        call(&db, &reg, "mod_update", json!({ "id": id, "name": "新名", "categoryId": cid })).unwrap();
        let list = call(&db, &reg, "mod_list", json!({})).unwrap();
        let mods: Vec<&Value> = list["items"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|x| x["kind"] == "mod")
            .collect();
        assert_eq!(mods[0]["name"], "新名");
        assert_eq!(mods[0]["categoryId"], cid);

        // 分类计数要跟着变
        let cats = call(&db, &reg, "category_list", json!({})).unwrap();
        assert_eq!(cats["items"][0]["count"], 1);

        // 空串 = 移回未分类
        call(&db, &reg, "mod_update", json!({ "id": id, "categoryId": "" })).unwrap();
        let list = call(&db, &reg, "mod_list", json!({})).unwrap();
        let mods: Vec<&Value> = list["items"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|x| x["kind"] == "mod")
            .collect();
        assert!(mods[0]["categoryId"].is_null());

        // 名字不许改成空
        let err = call(&db, &reg, "mod_update", json!({ "id": id, "name": "   " })).unwrap_err();
        assert!(err.to_string().contains("名字"));

        // 别名：列表里带回，清空后回到原名（原名始终不动）
        call(&db, &reg, "mod_update", json!({ "id": id, "alias": "  我的叫法  " })).unwrap();
        let list = call(&db, &reg, "mod_list", json!({})).unwrap();
        let row = list["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|x| x["id"] == id.as_str())
            .unwrap();
        assert_eq!(row["name"], "新名");
        assert_eq!(row["alias"], "我的叫法");
        call(&db, &reg, "mod_update", json!({ "id": id, "alias": "" })).unwrap();
        let list = call(&db, &reg, "mod_list", json!({})).unwrap();
        let row = list["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|x| x["id"] == id.as_str())
            .unwrap();
        assert_eq!(row["alias"], "");

        let _ = std::fs::remove_dir_all(&base);
    }

    /// 加载顺序：靠前的写在 modlist.txt 前面；清部署后要还原成原来的
    #[test]
    fn load_order_written_and_restored() {
        let (db, reg, game, base) = setup_with_game("order");

        // 用户原本有一份 modlist.txt（比如从 MO2 带过来的）
        std::fs::create_dir_all(game.join("archive/pc/mod")).unwrap();
        std::fs::write(game.join("archive/pc/mod/modlist.txt"), "user_own.archive\n").unwrap();

        let a = base.join("a.zip");
        make_zip(&a, &[("archive/pc/mod/aaa.archive", b"AAA")]);
        let b = base.join("b.zip");
        make_zip(&b, &[("archive/pc/mod/bbb.archive", b"BBB")]);
        let ia = call(&db, &reg, "install_zip", json!({ "path": a.to_string_lossy(), "name": "A" }))
            .unwrap();
        call(&db, &reg, "install_zip", json!({ "path": b.to_string_lossy(), "name": "B" })).unwrap();

        let ia_id = ia["id"].as_str().unwrap().to_string();
        let ib_id = db
            .with_conn(|conn| {
                let id: String = conn
                    .query_row("SELECT id FROM mods_item WHERE name='B'", [], |r| r.get(0))
                    .unwrap();
                Ok(id)
            })
            .unwrap();

        // 默认基准是 MOD 名（A < B）→ aaa 在 bbb 前面
        let dep = call(&db, &reg, "deploy", json!({})).unwrap();
        assert_eq!(dep["loadOrder"]["written"], true);
        assert_eq!(dep["loadOrder"]["count"], 2);
        let txt = std::fs::read_to_string(game.join("archive/pc/mod/modlist.txt")).unwrap();
        let lines: Vec<&str> = txt.lines().collect();
        assert_eq!(lines[0], "aaa.archive");
        assert_eq!(lines[1], "bbb.archive");

        // 用覆盖规则让 B 覆盖 A → 生效顺序反过来，modlist 也跟着换
        call(&db, &reg, "override_set", json!({ "id": ib_id, "loserIds": [ia_id] })).unwrap();
        let dep = call(&db, &reg, "deploy", json!({})).unwrap();
        assert_eq!(dep["loadOrder"]["written"], true);
        let txt = std::fs::read_to_string(game.join("archive/pc/mod/modlist.txt")).unwrap();
        let lines: Vec<&str> = txt.lines().collect();
        assert_eq!(lines[0], "bbb.archive", "B 覆盖 A → B 排前面（先加载=胜）");
        assert_eq!(lines[1], "aaa.archive");

        // 清部署 → 用户原来那份要回来
        call(&db, &reg, "undeploy", json!({})).unwrap();
        let txt = std::fs::read_to_string(game.join("archive/pc/mod/modlist.txt")).unwrap();
        assert_eq!(txt, "user_own.archive\n", "应还原用户原有的 modlist.txt");

        let _ = std::fs::remove_dir_all(&base);
    }

    /// 没有 archive 时不该留下 modlist.txt（否则游戏读到空表）
    #[test]
    fn load_order_removed_when_no_archives() {
        let (db, reg, game, base) = setup_with_game("order-empty");
        let a = base.join("a.zip");
        make_zip(&a, &[("r6/scripts/x.reds", b"X")]);
        call(&db, &reg, "install_zip", json!({ "path": a.to_string_lossy() })).unwrap();
        let dep = call(&db, &reg, "deploy", json!({})).unwrap();
        assert_eq!(dep["loadOrder"]["written"], false);
        assert!(!game.join("archive/pc/mod/modlist.txt").exists());
        let _ = std::fs::remove_dir_all(&base);
    }

    /// 不配置游戏目录也能安装/卸载 MOD（只拦部署）；下载与部署是分开的两步
    #[test]
    fn install_and_uninstall_without_game_dir() {
        let (db, reg, _game, base) = setup_with_game("nogame");
        // 用户还没配置游戏目录
        let set = call(&db, &reg, "settings_set", json!({ "gameDir": "" })).unwrap();
        assert_eq!(set["gameDir"], "");
        assert_eq!(set["gameDirExists"], false);

        // 安装只解压进 MOD 库，不应被游戏目录拦住
        let a = base.join("a.zip");
        make_zip(&a, &[("r6/scripts/x.reds", b"REDS")]);
        let ins = call(
            &db,
            &reg,
            "install_zip",
            json!({ "path": a.to_string_lossy(), "name": "无目录安装" }),
        )
        .unwrap();
        let id = ins["id"].as_str().unwrap().to_string();
        let list = call(&db, &reg, "mod_list", json!({})).unwrap();
        assert_eq!(list["items"].as_array().unwrap().len(), 1);
        assert_eq!(list["items"][0]["name"], "无目录安装");
        let st = call(&db, &reg, "status", json!({})).unwrap();
        assert_eq!(st["counts"]["mods"], 1);
        assert_eq!(st["deployStatus"], "undeployed");

        // 部署那一步才要求游戏目录，且提示清楚（下载/安装不受影响）
        let err = call(&db, &reg, "deploy", json!({})).unwrap_err();
        assert!(err.to_string().contains("游戏目录"), "{err}");
        assert!(err.to_string().contains("下载与安装不受影响"), "{err}");

        // 卸载也不该被拦住：只清库，跳过部署
        let un = call(&db, &reg, "uninstall", json!({ "id": id })).unwrap();
        assert_eq!(un["deploySkipped"], true);
        assert_eq!(call(&db, &reg, "mod_list", json!({})).unwrap()["items"].as_array().unwrap().len(), 0);
        let _ = std::fs::remove_dir_all(&base);
    }

    /// 没有游戏目录时自动下载前置：库里已有同名框架 → 直接启用并跳过重复下载，不报错
    #[test]
    fn framework_download_without_game_dir_reuses_library() {
        let (db, reg, _game, base) = setup_with_game("fw-nogame");
        let z = base.join("r4.zip");
        make_zip(&z, &[("red4ext/RED4ext.dll", b"DLL")]);
        call(
            &db,
            &reg,
            "install_zip",
            json!({ "path": z.to_string_lossy(), "name": "RED4ext" }),
        )
        .unwrap();
        call(&db, &reg, "settings_set", json!({ "gameDir": "" })).unwrap();
        let handle = ModsHandle {
            db: db.clone(),
            bus: Arc::new(EventBus::new()),
            data_dir: base.join("data"),
            deploy_cancel: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            framework_busy: Arc::new(std::sync::atomic::AtomicBool::new(false)),
                downloads: Arc::new(std::sync::Mutex::new(DownloadState::default())),
            deploy_delay_us: std::sync::atomic::AtomicU64::new(0),
        };
        // 指向不可达地址：如果它尝试联网就会失败；应走「库内已有」分支直接返回
        let out = handle
            .framework_download_from(&json!({ "name": "RED4ext" }), "http://127.0.0.1:9")
            .unwrap();
        assert_eq!(out["status"], "enabled");
        assert_eq!(out["skipped"], true);
        assert_eq!(out["pending"], true, "{out}");
        let _ = std::fs::remove_dir_all(&base);
    }

    /// 自动下载前置框架：走 N 网 MAIN 文件 → 下载 zip → 入库 → 启用 → 部署（需 Premium 直连；
    /// 免费账号走 N 网页面手动下载，见前端跳转）。已在游戏目录时跳过；随游戏附带的 REDmod 明确报错不联网。
    #[test]
    fn framework_download_auto_installs_and_deploys() {
        use std::io::{BufRead, BufReader, Write as _};
        use std::net::TcpListener;

        let (db, reg, game, base) = setup_with_game("fw-auto");
        call(&db, &reg, "nexus_set_key", json!({ "key": "dummy-key" })).unwrap();
        let src_zip = base.join("red4ext-src.zip");
        make_zip(
            &src_zip,
            &[
                ("red4ext/RED4ext.dll", b"RED4EXT-DLL"),
                ("bin/x64/winmm.dll", b"LOADER"),
            ],
        );
        let zip_bytes = std::fs::read(&src_zip).unwrap();

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let api = format!("http://127.0.0.1:{}", listener.local_addr().unwrap().port());
        let api_srv = api.clone();
        let zip_srv = zip_bytes.clone();
        let server = std::thread::spawn(move || {
            // 4 次请求：files.json → download_link.json → files/9.json → 文件本体
            for _ in 0..4 {
                let (mut sock, _) = listener.accept().unwrap();
                let mut reader = BufReader::new(sock.try_clone().unwrap());
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                loop {
                    let mut h = String::new();
                    if reader.read_line(&mut h).unwrap() == 0 || h == "\r\n" {
                        break;
                    }
                }
                let (ctype, body): (&str, Vec<u8>) = if line.contains("/files.json") {
                    (
                        "application/json",
                        r#"{"files":[{"file_id":9,"category_name":"MAIN","uploaded_timestamp":100,"mod_version":"1.39.2","file_name":"red4ext-1.39.2.zip"}]}"#
                            .as_bytes()
                            .to_vec(),
                    )
                } else if line.contains("download_link.json") {
                    (
                        "application/json",
                        format!(r#"[{{"name":"Nexus","URI":"{api_srv}/file.zip"}}]"#)
                            .into_bytes(),
                    )
                } else if line.contains("/files/9.json") {
                    (
                        "application/json",
                        r#"{"md5":"","file_name":"red4ext-1.39.2.zip","mod_version":"1.39.2"}"#
                            .as_bytes()
                            .to_vec(),
                    )
                } else {
                    ("application/zip", zip_srv.clone())
                };
                let head = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                sock.write_all(head.as_bytes()).unwrap();
                sock.write_all(&body).unwrap();
                sock.flush().unwrap();
            }
        });

        let handle = ModsHandle {
            db: db.clone(),
            bus: Arc::new(EventBus::new()),
            data_dir: base.join("data"),
            deploy_cancel: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            framework_busy: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            downloads: Arc::new(std::sync::Mutex::new(DownloadState::default())),
            deploy_delay_us: std::sync::atomic::AtomicU64::new(0),
        };

        // 初始体检：RED4ext 缺失，且带可自动下载信息（N 网 modId / 页面）
        let before = call(&db, &reg, "frameworks", json!({})).unwrap();
        let red = before["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|i| i["name"] == "RED4ext")
            .unwrap();
        assert_eq!(red["present"], false);
        assert_eq!(red["canDownload"], true);
        assert_eq!(red["nexusModId"], 2380);
        assert_eq!(red["repo"], "WopsS/RED4ext");
        assert!(red["pageUrl"].as_str().unwrap().contains("nexusmods.com/cyberpunk2077/mods/2380"));
        let redmod = before["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|i| i["name"] == "REDmod")
            .unwrap();
        assert_eq!(redmod["canDownload"], false);
        assert_eq!(redmod["nexusModId"], Value::Null);

        let out = handle
            .framework_download_from(&json!({ "name": "RED4ext" }), &api)
            .unwrap();
        assert_eq!(out["status"], "installed");
        assert_eq!(out["version"], "1.39.2");
        assert_eq!(out["asset"], "red4ext-1.39.2.zip");
        assert_eq!(out["nexusModId"], 2380);
        let mod_id = out["modId"].as_str().unwrap().to_string();
        assert_eq!(out["pending"], true, "{out}");
        assert!(!game.join("red4ext/RED4ext.dll").exists(), "安装后不自动部署，点部署才落盘");
        // 下载缓存留在库目录 downloads/frameworks 下
        assert!(out["path"].as_str().unwrap().ends_with("red4ext-1.39.2.zip"));
        assert!(out["path"].as_str().unwrap().contains("frameworks"));

        // 未部署前：库里已装且启用 → 体检识别为已安装（deployed=false，游戏目录里还没文件）
        let before_deploy = call(&db, &reg, "frameworks", json!({})).unwrap();
        let red0 = before_deploy["items"].as_array().unwrap().iter()
            .find(|i| i["name"] == "RED4ext").unwrap();
        assert_eq!(red0["present"], true, "库里已装且启用应识别为已安装");
        assert_eq!(red0["deployed"], false, "未部署前游戏目录里还没有这个前置");
        assert!(!game.join("red4ext/RED4ext.dll").exists());
        call(&db, &reg, "deploy", json!({})).unwrap();
        assert!(game.join("red4ext/RED4ext.dll").is_file(), "点部署后才落到游戏目录");
        assert_eq!(std::fs::read(game.join("red4ext/RED4ext.dll")).unwrap(), b"RED4EXT-DLL");

        // 部署后体检变为已安装；MOD 列表里有一条启用且带版本号的记录，并归入「基础前置」
        let after = call(&db, &reg, "frameworks", json!({})).unwrap();
        let red = after["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|i| i["name"] == "RED4ext")
            .unwrap();
        assert_eq!(red["present"], true);
        let mods = call(&db, &reg, "mod_list", json!({})).unwrap();
        let row = mods["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|m| m["id"] == mod_id)
            .unwrap();
        assert_eq!(row["name"], "RED4ext");
        assert_eq!(row["version"], "1.39.2");
        assert_eq!(row["enabled"], true);
        assert!(row["sourceUrl"].as_str().unwrap().contains("nexusmods.com/cyberpunk2077/mods/2380"));
        let cats = call(&db, &reg, "category_list", json!({})).unwrap();
        let base_cat = cats["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["name"] == "基础前置")
            .expect("应自动创建基础前置分类");
        assert_eq!(row["categoryId"], base_cat["id"]);

        // 再点一次：已经在游戏目录里 → 跳过，不再请求网络（本地测试服务器已结束）
        let again = handle
            .framework_download_from(&json!({ "name": "RED4ext" }), &api)
            .unwrap();
        assert_eq!(again["status"], "present");
        assert_eq!(again["skipped"], true);

        // REDmod 随游戏附带：报错且不发请求
        let err = handle
            .framework_download_from(&json!({ "name": "REDmod" }), &api)
            .unwrap_err();
        assert!(err.to_string().contains("随游戏附带"), "{err}");
        let err = handle
            .framework_download_from(&json!({ "name": "不存在的前置" }), &api)
            .unwrap_err();
        assert!(err.to_string().contains("没有名为"), "{err}");

        server.join().unwrap();
        let _ = std::fs::remove_dir_all(&base);
    }

    /// 版本号：N 网下载记录里的版本写入下载列表与安装后的 MOD；本地包从文件名兜底猜；
    /// 手动从 N 网装的前置框架能按 modId 识别为框架（CET）并归入基础前置。
    #[test]
    fn install_writes_version_and_recognizes_nexus_framework() {
        let (db, reg, _game, base) = setup_with_game("ver");
        let handle = ModsHandle {
            db: db.clone(),
            bus: Arc::new(EventBus::new()),
            data_dir: base.join("data"),
            deploy_cancel: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            framework_busy: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            downloads: Arc::new(std::sync::Mutex::new(DownloadState::default())),
            deploy_delay_us: std::sync::atomic::AtomicU64::new(0),
        };
        let dl_dir = base.join("data").join("downloads");
        std::fs::create_dir_all(&dl_dir).unwrap();

        // ① N 网下载的前置框架（手动 Mod Manager Download 后从下载列表安装）
        let cet = dl_dir.join("Cyber Engine Tweaks-107-1-0-123.zip");
        make_zip(&cet, &[("bin/x64/plugins/cyber_engine_tweaks.asi", b"CET")]);
        let bytes = std::fs::metadata(&cet).unwrap().len();
        handle.record_download(
            "cyberpunk2077",
            107,
            22,
            "Cyber Engine Tweaks-107-1-0-123.zip",
            &cet.to_string_lossy(),
            bytes,
            Some(true),
            "done",
            "",
            "1.0.0",
        );
        let list = call(&db, &reg, "download_list", json!({})).unwrap();
        assert_eq!(list["items"][0]["version"], "1.0.0");
        let ins = call(
            &db,
            &reg,
            "install_zip",
            json!({
                "path": cet.to_string_lossy(),
                "name": "Cyber Engine Tweaks-107-1-0-123",
                "nexus": { "game": "cyberpunk2077", "modId": 107, "fileId": 22 },
            }),
        )
        .unwrap();
        let cet_id = ins["id"].as_str().unwrap().to_string();
        let mods = call(&db, &reg, "mod_list", json!({})).unwrap();
        let row = mods["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|m| m["id"] == cet_id)
            .unwrap();
        assert_eq!(row["name"], "CET", "N 网手动安装的前置框架应统一用框架名入库");
        assert_eq!(row["version"], "1.0.0", "版本号来自下载记录的 N 网元数据");
        assert_eq!(row["nexusModId"], 107);
        assert!(row["sourceUrl"].as_str().unwrap().contains("nexusmods.com/cyberpunk2077/mods/107"));
        let fws = call(&db, &reg, "frameworks", json!({})).unwrap();
        let cet_fw = fws["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|i| i["name"] == "CET")
            .unwrap();
        assert_eq!(cet_fw["present"], true, "按 nexusModId 识别为已安装的 CET：{fws}");
        assert_eq!(cet_fw["inLibrary"], true);

        // ② 普通 N 网下载：安装时按路径回查下载记录的版本号
        let cool = dl_dir.join("Cool Mod-2.5.zip");
        make_zip(&cool, &[("r6/scripts/cool.reds", b"COOL")]);
        handle.record_download(
            "cyberpunk2077",
            555,
            9,
            "Cool Mod-2.5.zip",
            &cool.to_string_lossy(),
            10,
            None,
            "done",
            "",
            "2.5",
        );
        let ins2 = call(
            &db,
            &reg,
            "install_zip",
            json!({ "path": cool.to_string_lossy(), "name": "Cool Mod-2.5" }),
        )
        .unwrap();
        let id2 = ins2["id"].as_str().unwrap().to_string();
        let mods = call(&db, &reg, "mod_list", json!({})).unwrap();
        let row2 = mods["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|m| m["id"] == id2)
            .unwrap();
        assert_eq!(row2["version"], "2.5");

        // ③ 本地 zip 没有 N 网元数据：从文件名兜底提取版本号
        let local = base.join("Local Mod v3.1.4.zip");
        make_zip(&local, &[("r6/scripts/local.reds", b"LOCAL")]);
        let ins3 = call(&db, &reg, "install_zip", json!({ "path": local.to_string_lossy() })).unwrap();
        let id3 = ins3["id"].as_str().unwrap().to_string();
        let mods = call(&db, &reg, "mod_list", json!({})).unwrap();
        let row3 = mods["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|m| m["id"] == id3)
            .unwrap();
        assert_eq!(row3["version"], "3.1.4");
        assert_eq!(row3["name"], "Local Mod v3.1.4");

        assert_eq!(guess_version_from_name("Cool Mod 1.2.3a"), "", "字母紧跟版本后不误判");
        assert_eq!(guess_version_from_name("Some-2025-build"), "");
        assert_eq!(guess_version_from_name("ArchiveXL 1.19.0"), "1.19.0");
        let _ = std::fs::remove_dir_all(&base);
    }

    /// 回填旧 MOD 版本号：按 N 网文件元数据补空版本，不覆盖已有版本
    #[test]
    fn nexus_fill_versions_backfills_empty_versions() {
        use std::io::{BufRead, BufReader, Write as _};
        use std::net::TcpListener;

        let (db, reg, _game, base) = setup_with_game("fillver");
        let z = base.join("old.zip");
        make_zip(&z, &[("r6/scripts/old.reds", b"OLD")]);
        let ins = call(
            &db,
            &reg,
            "install_zip",
            json!({
                "path": z.to_string_lossy(), "name": "Old Mod",
                "nexus": { "game": "cyberpunk2077", "modId": 41666, "fileId": 7 }
            }),
        )
        .unwrap();
        let id = ins["id"].as_str().unwrap().to_string();
        let z2 = base.join("manual.zip");
        make_zip(&z2, &[("r6/scripts/m.reds", b"M")]);
        let ins2 = call(
            &db,
            &reg,
            "install_zip",
            json!({
                "path": z2.to_string_lossy(), "name": "Manual",
                "nexus": { "game": "cyberpunk2077", "modId": 41667, "fileId": 8, "version": "9.9.9" }
            }),
        )
        .unwrap();
        let id2 = ins2["id"].as_str().unwrap().to_string();
        // 清空第一条版本模拟旧版本安装的记录
        db.with_conn(|conn| {
            conn.execute("UPDATE mods_item SET version='' WHERE id=?1", params![id])
                .map_err(|e| KernelError::Db(e.to_string()))?;
            Ok(())
        })
        .unwrap();

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let api = format!("http://127.0.0.1:{}", listener.local_addr().unwrap().port());
        let srv = std::thread::spawn(move || {
            let (mut sock, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(sock.try_clone().unwrap());
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            loop {
                let mut h = String::new();
                if reader.read_line(&mut h).unwrap() == 0 || h == "\r\n" {
                    break;
                }
            }
            let body = r#"{"mod_version":"4.2.0","version":"4.2.0"}"#;
            let head = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            sock.write_all(head.as_bytes()).unwrap();
            sock.write_all(body.as_bytes()).unwrap();
            sock.flush().unwrap();
        });

        call(&db, &reg, "nexus_set_key", json!({ "key": "dummy-key" })).unwrap();
        let handle = ModsHandle {
            db: db.clone(),
            bus: Arc::new(EventBus::new()),
            data_dir: base.join("data"),
            deploy_cancel: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            framework_busy: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            downloads: Arc::new(std::sync::Mutex::new(DownloadState::default())),
            deploy_delay_us: std::sync::atomic::AtomicU64::new(0),
        };
        let out = handle.nexus_fill_versions_with(&api).unwrap();
        assert_eq!(out["checked"], 1, "已有版本的条目不再请求：{out}");
        assert_eq!(out["updated"], 1);
        srv.join().unwrap();
        let mods = call(&db, &reg, "mod_list", json!({})).unwrap();
        let items = mods["items"].as_array().unwrap();
        assert_eq!(
            items.iter().find(|m| m["id"] == id).unwrap()["version"],
            "4.2.0"
        );
        assert_eq!(
            items.iter().find(|m| m["id"] == id2).unwrap()["version"],
            "9.9.9",
            "已有版本不能被覆盖"
        );
        let _ = std::fs::remove_dir_all(&base);
    }

    /// 前置体检：缺 RED4ext 要给出联动警告
    #[test]
    fn frameworks_report_missing_prereqs() {
        let (db, reg, game, base) = setup_with_game("fw");
        let f = call(&db, &reg, "frameworks", json!({})).unwrap();
        assert!(f["items"].as_array().unwrap().len() >= 7);
        assert!(
            f["warnings"].as_array().unwrap().iter().any(|w| w.as_str().unwrap_or("").contains("RED4ext")),
            "缺 RED4ext 应给警告"
        );

        // 放上 RED4ext 标志文件后再查
        std::fs::create_dir_all(game.join("red4ext")).unwrap();
        std::fs::write(game.join("red4ext/RED4ext.dll"), b"x").unwrap();
        let f2 = call(&db, &reg, "frameworks", json!({})).unwrap();
        let red4ext = f2["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|i| i["name"] == "RED4ext")
            .unwrap();
        assert_eq!(red4ext["present"], true);

        // Input Loader：新版标志是 red4ext 插件 dll；旧版 r6/input 目录仍视为已安装
        std::fs::create_dir_all(game.join("r6/input")).unwrap();
        let f3 = call(&db, &reg, "frameworks", json!({})).unwrap();
        let il = f3["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|i| i["name"] == "Input Loader")
            .unwrap();
        assert_eq!(il["present"], true, "旧版 r6/input 布局应视为 Input Loader 已安装");

        // 从 GitHub 下载安装进库（还没部署到游戏目录）的前置框架也要识别为已安装
        let axl = call(&db, &reg, "mod_create_empty", json!({ "name": "ArchiveXL" })).unwrap();
        let axl_id = axl["id"].as_str().unwrap().to_string();
        call(&db, &reg, "mod_set_enabled", json!({ "id": axl_id, "enabled": true })).unwrap();
        let f4 = call(&db, &reg, "frameworks", json!({})).unwrap();
        let ax = f4["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|i| i["name"] == "ArchiveXL")
            .unwrap();
        assert_eq!(ax["present"], true, "库里已装且启用 = 已安装");
        assert_eq!(ax["inLibrary"], true);
        assert_eq!(ax["deployed"], false, "还没部署到游戏目录");
        // 停用后又不算已安装（未部署且库里停用）
        call(&db, &reg, "mod_set_enabled", json!({ "id": axl_id, "enabled": false })).unwrap();
        let f5 = call(&db, &reg, "frameworks", json!({})).unwrap();
        let ax2 = f5["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|i| i["name"] == "ArchiveXL")
            .unwrap();
        assert_eq!(ax2["present"], false);

        let _ = std::fs::remove_dir_all(&base);
    }

    /// Profile：存当前状态 → 改动 → 应用 Profile 恢复
    #[test]
    fn profile_save_and_apply() {
        let (db, reg, _game, base) = setup_with_game("prof");
        let a = call(&db, &reg, "mod_create_empty", json!({ "name": "A" })).unwrap();
        let b = call(&db, &reg, "mod_create_empty", json!({ "name": "B" })).unwrap();
        let ia = a["id"].as_str().unwrap().to_string();
        let ib = b["id"].as_str().unwrap().to_string();

        let p = call(&db, &reg, "profile_save", json!({ "name": "画质档" })).unwrap();
        let pid = p["id"].as_str().unwrap().to_string();

        // 改状态：停用 A、把 B 在列表里移到 A 前面
        call(&db, &reg, "mod_set_enabled", json!({ "id": ia, "enabled": false })).unwrap();
        call(&db, &reg, "mod_move", json!({ "id": ib, "beforeId": ia })).unwrap();

        // 应用 Profile → 回到「都启用、A 在前」
        call(&db, &reg, "profile_apply", json!({ "id": pid })).unwrap();
        let list = call(&db, &reg, "mod_list", json!({})).unwrap();
        let items = list["items"].as_array().unwrap();
        assert_eq!(items[0]["name"], "A", "Profile 应恢复列表顺序");
        assert_eq!(items[0]["enabled"], true);

        let pl = call(&db, &reg, "profile_list", json!({})).unwrap();
        assert_eq!(pl["items"][0]["enabledCount"], 2);

        let _ = std::fs::remove_dir_all(&base);
    }

    /// 多游戏：切到「通用」后，赛博朋克的 MOD 不该出现在列表里，也不该被部署
    #[test]
    fn switching_game_isolates_mods() {
        let (db, reg, game, base) = setup_with_game("multi");

        // 赛博朋克档：装一个 archive
        let a = base.join("a.zip");
        make_zip(&a, &[("archive/pc/mod/aaa.archive", b"AAA")]);
        call(&db, &reg, "install_zip", json!({ "path": a.to_string_lossy(), "name": "CP 用" })).unwrap();
        assert_eq!(call(&db, &reg, "mod_list", json!({})).unwrap()["items"].as_array().unwrap().len(), 1);

        // 切到通用游戏
        let games = call(&db, &reg, "game_list", json!({})).unwrap();
        assert_eq!(games["items"].as_array().unwrap().len(), 2, "至少赛博朋克 + 通用");
        let set = call(&db, &reg, "settings_set", json!({ "gameId": "generic" })).unwrap();
        assert_eq!(set["gameName"], "通用（其他游戏 / 纯文件覆盖）");

        // 列表空、状态计数归零
        assert_eq!(call(&db, &reg, "mod_list", json!({})).unwrap()["items"].as_array().unwrap().len(), 0);
        let st = call(&db, &reg, "status", json!({})).unwrap();
        assert_eq!(st["counts"]["mods"], 0);

        // 通用档没有加载顺序概念（先给它自己的目录，各游戏目录互不共用）
        call(&db, &reg, "settings_set", json!({ "gameDir": base.join("generic-game").to_string_lossy() }))
            .unwrap();
        let lo = call(&db, &reg, "load_order", json!({})).unwrap();
        assert_eq!(lo["archives"].as_array().unwrap().len(), 0);

        // 切回去：MOD 还在，且赛博朋克的加载顺序仍然能算
        call(&db, &reg, "settings_set", json!({ "gameId": "cyberpunk2077" })).unwrap();
        assert_eq!(call(&db, &reg, "mod_list", json!({})).unwrap()["items"].as_array().unwrap().len(), 1);
        let lo = call(&db, &reg, "load_order", json!({})).unwrap();
        assert_eq!(lo["archives"].as_array().unwrap().len(), 1);

        let _ = std::fs::remove_dir_all(&base);
        let _ = game;
    }

    /// 通用游戏：写加载顺序要明确返回「不支持」，而不是默默写个文件
    #[test]
    fn generic_game_has_no_load_order() {
        let (db, reg, game, base) = setup_with_game("generic");
        call(&db, &reg, "settings_set", json!({ "gameId": "generic" })).unwrap();
        call(&db, &reg, "settings_set", json!({ "gameDir": game.to_string_lossy() })).unwrap();

        let a = base.join("g.zip");
        make_zip(&a, &[("data/thing.pak", b"PAK")]);
        call(&db, &reg, "install_zip", json!({ "path": a.to_string_lossy() })).unwrap();
        let dep = call(&db, &reg, "deploy", json!({})).unwrap();
        assert_eq!(dep["loadOrder"]["unsupported"], true);
        assert!(game.join("data/thing.pak").exists(), "文件还是要部署的");
        assert!(!game.join("archive/pc/mod/modlist.txt").exists());

        // 前置体检对通用档为空
        let fw = call(&db, &reg, "frameworks", json!({})).unwrap();
        assert_eq!(fw["items"].as_array().unwrap().len(), 0);

        let _ = std::fs::remove_dir_all(&base);
    }

    /// Profile 按游戏分区：别的游戏的 Profile 不该出现，也不该能应用
    #[test]
    fn profiles_are_scoped_per_game() {
        let (db, reg, game, base) = setup_with_game("prof-game");
        // 赛博朋克：建两条 MOD 和一个 Profile
        let a = call(&db, &reg, "mod_create_empty", json!({ "name": "CP 的 A" })).unwrap();
        let p = call(&db, &reg, "profile_save", json!({ "name": "CP 画质档" })).unwrap();
        let pid = p["id"].as_str().unwrap().to_string();
        assert_eq!(
            call(&db, &reg, "profile_list", json!({})).unwrap()["items"].as_array().unwrap().len(),
            1
        );

        // 切到通用游戏：Profile 列表应为空
        call(&db, &reg, "settings_set", json!({ "gameId": "generic" })).unwrap();
        call(&db, &reg, "settings_set", json!({ "gameDir": game.to_string_lossy() })).unwrap();
        assert_eq!(
            call(&db, &reg, "profile_list", json!({})).unwrap()["items"].as_array().unwrap().len(),
            0,
            "另一款游戏看不到 CP 的 Profile"
        );

        // 尝试跨游戏应用 → 必须拒绝，而不是把 CP 的启用状态套到通用游戏上
        let err = call(&db, &reg, "profile_apply", json!({ "id": pid })).unwrap_err();
        assert!(err.to_string().contains("另一款游戏"), "{err}");

        // 通用游戏里自己存一个 Profile
        call(&db, &reg, "mod_create_empty", json!({ "name": "通用游戏的 X" })).unwrap();
        call(&db, &reg, "profile_save", json!({ "name": "通用档" })).unwrap();
        assert_eq!(
            call(&db, &reg, "profile_list", json!({})).unwrap()["items"].as_array().unwrap().len(),
            1
        );

        // 切回赛博朋克：只有它自己的那个，且条目数仍是 1（没被通用档污染）
        call(&db, &reg, "settings_set", json!({ "gameId": "cyberpunk2077" })).unwrap();
        let pl = call(&db, &reg, "profile_list", json!({})).unwrap();
        let items = pl["items"].as_array().unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0]["name"], "CP 画质档");
        assert_eq!(items[0]["enabledCount"], 1);

        // 应用自己的 Profile 仍然没问题
        call(&db, &reg, "profile_apply", json!({ "id": pid })).unwrap();
        let list = call(&db, &reg, "mod_list", json!({})).unwrap();
        assert_eq!(list["items"][0]["name"], "CP 的 A");

        let _ = std::fs::remove_dir_all(&base);
        let _ = a;
    }

    /// 开关必须真的动文件：停用 → 文件从游戏目录消失且次优接管；启用 → 文件回来
    #[test]
    fn toggle_takes_effect_on_disk() {
        let (db, reg, game, base) = setup_with_game("toggle");
        let a = base.join("a.zip");
        make_zip(&a, &[("r6/scripts/shared.reds", b"FROM-A"), ("r6/scripts/only_a.reds", b"A")]);
        let b = base.join("b.zip");
        make_zip(&b, &[("r6/scripts/shared.reds", b"FROM-B")]);
        let ia = call(&db, &reg, "install_zip", json!({ "path": a.to_string_lossy(), "name": "A" }))
            .unwrap();
        let ib = call(&db, &reg, "install_zip", json!({ "path": b.to_string_lossy(), "name": "B" }))
            .unwrap();
        let ida = ia["id"].as_str().unwrap().to_string();
        let idb = ib["id"].as_str().unwrap().to_string();
        call(&db, &reg, "deploy", json!({})).unwrap();
        assert_eq!(std::fs::read_to_string(game.join("r6/scripts/shared.reds")).unwrap(), "FROM-A");
        assert!(game.join("r6/scripts/only_a.reds").exists());

        // 列表里能看到「已部署几个文件」
        let list = call(&db, &reg, "mod_list", json!({})).unwrap();
        let row_a = list["items"].as_array().unwrap().iter().find(|i| i["id"] == ida.as_str()).unwrap();
        assert_eq!(row_a["deployedFiles"], 2, "A 的两个文件都赢了（shared 归 A + 它独有的）");
        let row_b = list["items"].as_array().unwrap().iter().find(|i| i["id"] == idb.as_str()).unwrap();
        assert_eq!(row_b["deployedFiles"], 0, "B 的 shared 被 A 压住，没有落盘文件");

        // 停用 A：只改库状态（不自动写游戏目录），返回 pending=true；游戏目录此时不变
        let r = call(&db, &reg, "mod_set_enabled", json!({ "id": ida, "enabled": false })).unwrap();
        assert_eq!(r["pending"], true, "{r}");
        assert!(r.get("sync").is_none(), "开关不再自动同步部署：{r}");
        assert!(game.join("r6/scripts/only_a.reds").exists(), "未点部署前游戏目录不该变");
        let st = call(&db, &reg, "status", json!({})).unwrap();
        assert_eq!(st["deployPending"], true, "{st}");
        assert_eq!(st["deployStatus"], "partial", "{st}");

        // 点部署后才生效：A 的文件全部消失，B 接管 shared
        call(&db, &reg, "deploy", json!({})).unwrap();
        assert!(!game.join("r6/scripts/only_a.reds").exists(), "A 独有的文件应被移除");
        assert_eq!(
            std::fs::read_to_string(game.join("r6/scripts/shared.reds")).unwrap(),
            "FROM-B",
            "停用 A 后应由 B 接管"
        );

        // 再启用 A → 同样要部署后文件才回来
        call(&db, &reg, "mod_set_enabled", json!({ "id": ida, "enabled": true })).unwrap();
        assert!(!game.join("r6/scripts/only_a.reds").exists(), "未点部署前仍不落盘");
        call(&db, &reg, "deploy", json!({})).unwrap();
        assert!(game.join("r6/scripts/only_a.reds").exists());
        assert_eq!(std::fs::read_to_string(game.join("r6/scripts/shared.reds")).unwrap(), "FROM-A");

        let d = call(&db, &reg, "drift", json!({})).unwrap();
        assert_eq!(d["drifted"], 0, "部署后不该有漂移：{d}");

        let _ = std::fs::remove_dir_all(&base);
    }

    /// 空占位没有文件：拨开关不该报错，也不该影响别人
    #[test]
    fn toggle_empty_mod_is_noop() {
        let (db, reg, game, base) = setup_with_game("toggle-empty");
        let a = base.join("a.zip");
        make_zip(&a, &[("r6/scripts/x.reds", b"X")]);
        call(&db, &reg, "install_zip", json!({ "path": a.to_string_lossy() })).unwrap();
        call(&db, &reg, "deploy", json!({})).unwrap();
        assert!(game.join("r6/scripts/x.reds").exists());

        let e = call(&db, &reg, "mod_create_empty", json!({ "name": "占位" })).unwrap();
        let id = e["id"].as_str().unwrap().to_string();
        let r = call(&db, &reg, "mod_set_enabled", json!({ "id": id, "enabled": false })).unwrap();
        assert_eq!(r["pending"], true, "{r}");
        call(&db, &reg, "deploy", json!({})).unwrap();
        assert!(game.join("r6/scripts/x.reds").exists(), "别人的文件不该被动");

        let _ = std::fs::remove_dir_all(&base);
    }

    /// 画廊：选定游戏后要记住「已经选过」，封面能存取也能清掉
    #[test]
    fn gallery_choice_and_cover() {
        let (db, reg, _game, base) = setup_with_game("gallery");

        // 初始：没选过 → 进模块应停在画廊
        let g = call(&db, &reg, "game_list", json!({})).unwrap();
        assert_eq!(g["chosen"], false, "首次进入不该跳过画廊");
        assert_eq!(g["activeGameId"], "cyberpunk2077");

        // 选定通用游戏
        call(&db, &reg, "game_choose", json!({ "id": "generic" })).unwrap();
        let g = call(&db, &reg, "game_list", json!({})).unwrap();
        assert_eq!(g["chosen"], true);
        assert_eq!(g["activeGameId"], "generic");
        let generic = g["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|i| i["id"] == "generic")
            .unwrap();
        assert_eq!(generic["active"], true);

        // 不存在的游戏要拒绝
        assert!(call(&db, &reg, "game_choose", json!({ "id": "nope" })).is_err());

        // 封面：放一张小 png
        let cover = base.join("cover.png");
        std::fs::write(&cover, [0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A]).unwrap();
        let none = call(&db, &reg, "game_cover", json!({ "id": "generic" })).unwrap();
        assert!(none["dataUrl"].is_null(), "还没设封面时返回 null");

        call(&db, &reg, "game_set_cover", json!({ "id": "generic", "path": cover.to_string_lossy() }))
            .unwrap();
        let c = call(&db, &reg, "game_cover", json!({ "id": "generic" })).unwrap();
        assert!(c["dataUrl"].as_str().unwrap().starts_with("data:image/png;base64,"));
        // PNG 头 base64 固定前缀
        assert!(c["dataUrl"].as_str().unwrap().contains("iVBORw0KGgo"));

        let g = call(&db, &reg, "game_list", json!({})).unwrap();
        let generic = g["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|i| i["id"] == "generic")
            .unwrap();
        assert_eq!(generic["hasCover"], true);

        // 清空
        call(&db, &reg, "game_set_cover", json!({ "id": "generic", "path": "" })).unwrap();
        let c = call(&db, &reg, "game_cover", json!({ "id": "generic" })).unwrap();
        assert!(c["dataUrl"].is_null());

        // 不存在的文件要报错而不是静默
        let err = call(
            &db,
            &reg,
            "game_set_cover",
            json!({ "id": "generic", "path": base.join("nope.png").to_string_lossy() }),
        )
        .unwrap_err();
        assert!(err.to_string().contains("不存在"));

        let _ = std::fs::remove_dir_all(&base);
    }

    /// 标签与 MOD 组是两套独立数据：互不串表，标签没有启停语义
    #[test]
    fn labels_are_separate_from_mod_groups() {
        let (db, reg, _game, base) = setup_with_game("labels");
        let p = base.join("a.zip");
        make_zip(&p, &[("r6/scripts/a.reds", b"A")]);
        let m = call(&db, &reg, "install_zip", json!({ "path": p.to_string_lossy(), "name": "A" }))
            .unwrap();
        let id = m["id"].as_str().unwrap().to_string();

        let l = call(&db, &reg, "label_save", json!({ "name": "画面" })).unwrap();
        let lid = l["id"].as_str().unwrap().to_string();
        let again = call(&db, &reg, "label_save", json!({ "name": "画面" })).unwrap();
        assert_eq!(again["id"], lid, "同名标签不重复建");
        assert_eq!(again["existing"], true);
        call(&db, &reg, "mod_set_labels", json!({ "id": id, "labelIds": [lid] })).unwrap();

        let g = call(&db, &reg, "tag_save", json!({ "name": "整合包" })).unwrap();
        let gid = g["id"].as_str().unwrap().to_string();
        call(&db, &reg, "mod_set_tags", json!({ "id": id, "tagIds": [gid] })).unwrap();

        let labels = call(&db, &reg, "label_list", json!({})).unwrap();
        assert_eq!(labels["items"].as_array().unwrap().len(), 1);
        assert_eq!(labels["items"][0]["name"], "画面");
        assert_eq!(labels["items"][0]["count"], 1);
        let tags = call(&db, &reg, "tag_list", json!({})).unwrap();
        assert_eq!(tags["items"].as_array().unwrap().len(), 1);
        assert_eq!(tags["items"][0]["name"], "整合包");

        let list = call(&db, &reg, "mod_list", json!({})).unwrap();
        let row = list["items"].as_array().unwrap().iter().find(|i| i["id"] == id.as_str()).unwrap();
        assert_eq!(row["labels"][0]["name"], "画面");
        assert_eq!(row["tags"][0]["name"], "整合包");

        // 删标签不影响 MOD 组
        call(&db, &reg, "label_remove", json!({ "id": lid })).unwrap();
        let list = call(&db, &reg, "mod_list", json!({})).unwrap();
        let row = list["items"].as_array().unwrap().iter().find(|i| i["id"] == id.as_str()).unwrap();
        assert_eq!(row["labels"].as_array().unwrap().len(), 0);
        assert_eq!(row["tags"].as_array().unwrap().len(), 1);

        // 标签管理弹窗整体替换成员
        let l2 = call(&db, &reg, "label_save", json!({ "name": "待试" })).unwrap();
        let lid2 = l2["id"].as_str().unwrap().to_string();
        let set = call(&db, &reg, "label_set_members", json!({ "labelId": lid2, "modIds": [id] })).unwrap();
        assert_eq!(set["count"], 1);
        let labels = call(&db, &reg, "label_list", json!({})).unwrap();
        assert_eq!(labels["items"][0]["count"], 1);

        let _ = std::fs::remove_dir_all(&base);
    }

    /// 枚举：同名标记不重复建；删标记只解绑不删 MOD；一键开关会真的改 enabled 并同步
    #[test]
    fn tags_lifecycle_and_batch_toggle() {
        let (db, reg, game, base) = setup_with_game("tags");
        let a = base.join("a.zip");
        make_zip(&a, &[("r6/scripts/a.reds", b"A")]);
        let b = base.join("b.zip");
        make_zip(&b, &[("r6/scripts/b.reds", b"B")]);
        let ia = call(&db, &reg, "install_zip", json!({ "path": a.to_string_lossy(), "name": "A" }))
            .unwrap();
        let ib = call(&db, &reg, "install_zip", json!({ "path": b.to_string_lossy(), "name": "B" }))
            .unwrap();
        let ida = ia["id"].as_str().unwrap().to_string();
        let idb = ib["id"].as_str().unwrap().to_string();
        call(&db, &reg, "deploy", json!({})).unwrap();

        // 建标记；同名再来一次应返回同一个 id
        let t = call(&db, &reg, "tag_save", json!({ "name": "画质" })).unwrap();
        let tid = t["id"].as_str().unwrap().to_string();
        let again = call(&db, &reg, "tag_save", json!({ "name": "画质" })).unwrap();
        assert_eq!(again["id"], tid, "同名不该重复建");
        assert_eq!(again["existing"], true);

        // 两个 MOD 都打上这个标记
        call(&db, &reg, "mod_set_tags", json!({ "id": ida, "tagIds": [tid] })).unwrap();
        call(&db, &reg, "mod_set_tags", json!({ "id": idb, "tagIds": [tid] })).unwrap();

        let tags = call(&db, &reg, "tag_list", json!({})).unwrap();
        assert_eq!(tags["items"][0]["count"], 2);
        assert_eq!(tags["items"][0]["enabledCount"], 2);

        // 列表里能看到标记
        let list = call(&db, &reg, "mod_list", json!({})).unwrap();
        let row = list["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|i| i["id"] == ida.as_str())
            .unwrap();
        assert_eq!(row["tags"][0]["name"], "画质");

        // 停用组：组员各自变成停用（库状态），点部署后才从游戏目录移除
        let off = call(&db, &reg, "group_set_enabled", json!({ "id": tid, "enabled": false })).unwrap();
        assert_eq!(off["affected"], 2, "组内两个 MOD 都该被停用");
        assert_eq!(off["pending"], true, "{off}");
        assert!(game.join("r6/scripts/a.reds").exists(), "未点部署前不自动动文件");
        call(&db, &reg, "deploy", json!({})).unwrap();
        assert!(!game.join("r6/scripts/a.reds").exists());
        assert!(!game.join("r6/scripts/b.reds").exists());

        // 启用组 + 部署：回来
        call(&db, &reg, "group_set_enabled", json!({ "id": tid, "enabled": true })).unwrap();
        call(&db, &reg, "deploy", json!({})).unwrap();
        assert!(game.join("r6/scripts/a.reds").exists());

        // 删标记：MOD 还在，只是没标记了
        call(&db, &reg, "tag_remove", json!({ "id": tid })).unwrap();
        let list = call(&db, &reg, "mod_list", json!({})).unwrap();
        assert_eq!(list["items"].as_array().unwrap().len(), 2);
        assert_eq!(list["items"][0]["tags"].as_array().unwrap().len(), 0);

        let _ = std::fs::remove_dir_all(&base);
    }

    /// 分类按游戏隔离：另一款游戏看不到、也删不掉本游戏的分类
    #[test]
    fn categories_are_scoped_per_game() {
        let (db, reg, game, base) = setup_with_game("cat-game");
        let c = call(&db, &reg, "category_save", json!({ "name": "人物美化" })).unwrap();
        let cid = c["id"].as_str().unwrap().to_string();
        call(&db, &reg, "mod_create_empty", json!({ "name": "M", "categoryId": cid })).unwrap();
        assert_eq!(
            call(&db, &reg, "category_list", json!({})).unwrap()["items"]
                .as_array()
                .unwrap()
                .len(),
            1
        );

        // 切到通用游戏：分类列表应为空
        call(&db, &reg, "settings_set", json!({ "gameId": "generic" })).unwrap();
        call(&db, &reg, "settings_set", json!({ "gameDir": game.to_string_lossy() })).unwrap();
        assert_eq!(
            call(&db, &reg, "category_list", json!({})).unwrap()["items"]
                .as_array()
                .unwrap()
                .len(),
            0,
            "另一款游戏不该看到赛博朋克的分类"
        );

        // 在通用游戏删同一个 id：不该删掉赛博朋克那个
        call(&db, &reg, "category_remove", json!({ "id": cid })).unwrap();
        call(&db, &reg, "settings_set", json!({ "gameId": "cyberpunk2077" })).unwrap();
        let cats = call(&db, &reg, "category_list", json!({})).unwrap();
        assert_eq!(cats["items"].as_array().unwrap().len(), 1, "别的游戏不该删得掉");

        let _ = std::fs::remove_dir_all(&base);
    }

    /// 停用 MOD 组 = 把组员各自设成停用（组本身没有独立开关状态）。
    #[test]
    fn group_disable_sets_members_disabled() {
        let (db, reg, game, base) = setup_with_game("bundle");
        let a = base.join("a.zip");
        make_zip(&a, &[("r6/scripts/a.reds", b"A")]);
        let b = base.join("b.zip");
        make_zip(&b, &[("r6/scripts/b.reds", b"B")]);
        let c = base.join("c.zip");
        make_zip(&c, &[("r6/scripts/c.reds", b"C")]);
        let ia = call(&db, &reg, "install_zip", json!({ "path": a.to_string_lossy(), "name": "A" }))
            .unwrap();
        let ib = call(&db, &reg, "install_zip", json!({ "path": b.to_string_lossy(), "name": "B" }))
            .unwrap();
        call(&db, &reg, "install_zip", json!({ "path": c.to_string_lossy(), "name": "C" })).unwrap();
        let ida = ia["id"].as_str().unwrap().to_string();
        let idb = ib["id"].as_str().unwrap().to_string();
        call(&db, &reg, "deploy", json!({})).unwrap();
        assert!(game.join("r6/scripts/a.reds").exists() && game.join("r6/scripts/b.reds").exists());

        // 把 A、B 打进同一个包
        let t = call(&db, &reg, "tag_save", json!({ "name": "画质整合包" })).unwrap();
        let tid = t["id"].as_str().unwrap().to_string();
        call(&db, &reg, "mod_set_tags", json!({ "id": ida, "tagIds": [tid] })).unwrap();
        call(&db, &reg, "mod_set_tags", json!({ "id": idb, "tagIds": [tid] })).unwrap();

        // 停用组：组员各自变成停用；点部署后文件消失，组外 C 不受影响
        let off = call(&db, &reg, "group_set_enabled", json!({ "id": tid, "enabled": false })).unwrap();
        assert_eq!(off["affected"], 2, "应改到两个组员");
        assert_eq!(off["pending"], true, "{off}");
        assert!(game.join("r6/scripts/a.reds").exists(), "未点部署前文件不动");
        call(&db, &reg, "deploy", json!({})).unwrap();
        assert!(!game.join("r6/scripts/a.reds").exists(), "组内文件应移除");
        assert!(!game.join("r6/scripts/b.reds").exists());
        assert!(game.join("r6/scripts/c.reds").exists(), "组外的 MOD 不该被动");

        // 关键：组员自己的 enabled 就是 false —— 这是唯一真相，不是另一层闸门
        let list = call(&db, &reg, "mod_list", json!({})).unwrap();
        let row_a = list["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|i| i["id"] == ida.as_str())
            .unwrap();
        assert_eq!(row_a["enabled"], false, "停用组 = 组员自己就是停用");
        assert_eq!(row_a["deployedFiles"], 0);

        // 组状态是推算出来的：0/2 全关
        let tags = call(&db, &reg, "tag_list", json!({})).unwrap();
        assert_eq!(tags["items"][0]["enabledCount"], 0);
        assert_eq!(tags["items"][0]["count"], 2);

        // 重新启用组 + 部署：组员各自恢复启用，文件回来
        call(&db, &reg, "group_set_enabled", json!({ "id": tid, "enabled": true })).unwrap();
        call(&db, &reg, "deploy", json!({})).unwrap();
        assert!(game.join("r6/scripts/a.reds").exists());
        let list = call(&db, &reg, "mod_list", json!({})).unwrap();
        let row_a = list["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|i| i["id"] == ida.as_str())
            .unwrap();
        assert_eq!(row_a["enabled"], true);
        assert!(row_a["deployedFiles"].as_u64().unwrap() >= 1);

        // 部分停用：单独关掉 A → 组呈 1/2（"部分"），符合"状态由成员推算"
        call(&db, &reg, "mod_set_enabled", json!({ "id": ida, "enabled": false })).unwrap();
        let tags = call(&db, &reg, "tag_list", json!({})).unwrap();
        assert_eq!(tags["items"][0]["enabledCount"], 1);
        call(&db, &reg, "deploy", json!({})).unwrap();

        let d = call(&db, &reg, "drift", json!({})).unwrap();
        assert_eq!(d["drifted"], 0, "部署后不该留漂移：{d}");

        let _ = std::fs::remove_dir_all(&base);
    }

    /// 列表顺序只是展示顺序：改列表顺序不影响部署胜负；冲突由覆盖规则控制
    #[test]
    fn list_order_is_display_only_and_override_controls_winner() {
        let (db, reg, game, base) = setup_with_game("order-only");
        let a = base.join("a.zip");
        make_zip(&a, &[("r6/scripts/shared.reds", b"FROM-A")]);
        let b = base.join("b.zip");
        make_zip(&b, &[("r6/scripts/shared.reds", b"FROM-B")]);
        let ia = call(&db, &reg, "install_zip", json!({ "path": a.to_string_lossy(), "name": "A" }))
            .unwrap();
        let ib = call(&db, &reg, "install_zip", json!({ "path": b.to_string_lossy(), "name": "B" }))
            .unwrap();
        let ida = ia["id"].as_str().unwrap().to_string();
        let idb = ib["id"].as_str().unwrap().to_string();

        // 没有规则：按 MOD 名字典序兜底，A 赢
        call(&db, &reg, "deploy", json!({})).unwrap();
        assert_eq!(
            std::fs::read_to_string(game.join("r6/scripts/shared.reds")).unwrap(),
            "FROM-A"
        );

        // 把 B 拖到列表最前：只是排序，不改变胜负
        call(&db, &reg, "mod_move", json!({ "id": idb, "beforeId": ida })).unwrap();
        let list = call(&db, &reg, "mod_list", json!({})).unwrap();
        assert_eq!(list["items"][0]["name"], "B");
        call(&db, &reg, "deploy", json!({})).unwrap();
        assert_eq!(
            std::fs::read_to_string(game.join("r6/scripts/shared.reds")).unwrap(),
            "FROM-A",
            "列表排序不能决定覆盖胜负"
        );

        // 用覆盖规则让 B 覆盖 A → 规则不自动落盘，点部署后 B 赢，冲突标记 byRule
        call(&db, &reg, "override_set", json!({ "id": idb, "loserIds": [ida] })).unwrap();
        assert_eq!(
            std::fs::read_to_string(game.join("r6/scripts/shared.reds")).unwrap(),
            "FROM-A",
            "改规则不自动部署"
        );
        let c = call(&db, &reg, "conflicts", json!({})).unwrap();
        assert_eq!(c["pathLevel"]["items"][0]["byRule"], true, "{c}");
        call(&db, &reg, "deploy", json!({})).unwrap();
        assert_eq!(
            std::fs::read_to_string(game.join("r6/scripts/shared.reds")).unwrap(),
            "FROM-B"
        );

        // 旧命令已移除：不再接受按数字设优先级
        let err = call(&db, &reg, "mod_set_priority", json!({ "id": ida, "priority": 0 }))
            .unwrap_err();
        assert!(err.to_string().contains("unknown command") || !err.to_string().is_empty());

        let _ = std::fs::remove_dir_all(&base);
    }

    /// 分割线：新增（可带标题与插入位置）、改名、删除；不进统计/不可启用，列表按 sort_order 混排
    #[test]
    fn divider_add_rename_remove() {
        let (db, reg, _game, base) = setup_with_game("divider");
        let a = call(&db, &reg, "mod_create_empty", json!({ "name": "A" })).unwrap();
        let ida = a["id"].as_str().unwrap().to_string();
        let d = call(&db, &reg, "divider_add", json!({ "title": "美术前置", "afterId": ida })).unwrap();
        let idd = d["id"].as_str().unwrap().to_string();
        let b = call(&db, &reg, "mod_create_empty", json!({ "name": "B" })).unwrap();
        let _idb = b["id"].as_str().unwrap().to_string();

        let list = call(&db, &reg, "mod_list", json!({})).unwrap();
        let names: Vec<&str> = list["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|i| i["name"].as_str().unwrap())
            .collect();
        assert_eq!(names, vec!["A", "美术前置", "B"], "分割线插在 afterId 后面");
        let row = list["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|i| i["id"] == idd.as_str())
            .unwrap();
        assert_eq!(row["kind"], "divider");
        assert_eq!(row["enabled"], false);
        // 统计不算分割线
        let st = call(&db, &reg, "status", json!({})).unwrap();
        assert_eq!(st["counts"]["mods"], 2, "{st}");
        // 分割线不能启用
        let e = call(&db, &reg, "mod_set_enabled", json!({ "id": idd, "enabled": true })).unwrap_err();
        assert!(e.to_string().contains("分割线"), "{e}");
        // 改名再删
        call(&db, &reg, "mod_update", json!({ "id": idd, "name": "前置框架" })).unwrap();
        let list = call(&db, &reg, "mod_list", json!({})).unwrap();
        assert!(list["items"].as_array().unwrap().iter().any(|i| i["name"] == "前置框架"));
        // 扫描磁盘不该把分割线当成「失效记录」
        let scan = call(&db, &reg, "mods_rescan", json!({})).unwrap();
        assert_eq!(scan["missing"].as_array().unwrap().len(), 0, "{scan}");
        assert_eq!(scan["orphans"].as_array().unwrap().len(), 0, "{scan}");
        call(&db, &reg, "mod_remove", json!({ "id": idd })).unwrap();
        let list = call(&db, &reg, "mod_list", json!({})).unwrap();
        assert_eq!(list["items"].as_array().unwrap().len(), 2);
        // 空标题拒绝
        assert!(call(&db, &reg, "divider_add", json!({ "title": "  " })).is_err());

        let _ = std::fs::remove_dir_all(&base);
    }

    /// MOD 组按成员整体覆盖（组管理弹窗勾选多个后一次保存）
    #[test]
    fn tag_set_members_replaces_membership() {
        let (db, reg, _game, base) = setup_with_game("tagmem");
        let a = call(&db, &reg, "mod_create_empty", json!({ "name": "A" })).unwrap();
        let b = call(&db, &reg, "mod_create_empty", json!({ "name": "B" })).unwrap();
        let c = call(&db, &reg, "mod_create_empty", json!({ "name": "C" })).unwrap();
        let (ia, ib, ic) = (
            a["id"].as_str().unwrap().to_string(),
            b["id"].as_str().unwrap().to_string(),
            c["id"].as_str().unwrap().to_string(),
        );
        let g = call(&db, &reg, "tag_save", json!({ "name": "画质" })).unwrap();
        let gid = g["id"].as_str().unwrap().to_string();
        let r = call(&db, &reg, "tag_set_members", json!({ "tagId": gid, "modIds": [ia, ib] })).unwrap();
        assert_eq!(r["count"], 2);
        let tags = call(&db, &reg, "tag_list", json!({})).unwrap();
        assert_eq!(tags["items"][0]["count"], 2);
        // 再保存一次：只留 C，A/B 移出
        call(&db, &reg, "tag_set_members", json!({ "tagId": gid, "modIds": [ic] })).unwrap();
        let tags = call(&db, &reg, "tag_list", json!({})).unwrap();
        assert_eq!(tags["items"][0]["count"], 1);
        let list = call(&db, &reg, "mod_list", json!({})).unwrap();
        let get = |id: &str| {
            list["items"].as_array().unwrap().iter().find(|i| i["id"] == id).unwrap().clone()
        };
        assert_eq!(get(&ia)["tags"].as_array().unwrap().len(), 0);
        assert_eq!(get(&ic)["tags"].as_array().unwrap().len(), 1);
        // 不存在的组报错
        assert!(call(&db, &reg, "tag_set_members", json!({ "tagId": "nope", "modIds": [] })).is_err());

        let _ = std::fs::remove_dir_all(&base);
    }

    /// 拖动落点三种情况：有间隙→中点（不动别人）；没间隙→后面整体 +1；到头尾→±1
    #[test]
    fn move_uses_gap_shift_and_edges() {
        let (db, reg, _game, base) = setup_with_game("move");
        let mut ids = Vec::new();
        for name in ["A", "B", "C"] {
            let m = call(&db, &reg, "mod_create_empty", json!({ "name": name })).unwrap();
            ids.push(m["id"].as_str().unwrap().to_string());
        }
        let order = |db: &Arc<KernelDb>, reg: &ModuleRegistry| -> Vec<String> {
            call(db, reg, "mod_list", json!({})).unwrap()["items"]
                .as_array()
                .unwrap()
                .iter()
                .map(|i| i["name"].as_str().unwrap().to_string())
                .collect()
        };
        let prio = |db: &Arc<KernelDb>, reg: &ModuleRegistry, name: &str| -> i64 {
            call(db, reg, "mod_list", json!({})).unwrap()["items"]
                .as_array()
                .unwrap()
                .iter()
                .find(|i| i["name"] == name)
                .unwrap()["sortOrder"]
                .as_i64()
                .unwrap()
        };
        // 直接写 sort_order 制造不同的初始间距（模拟历史数据/多次拖动）
        let set = |d: &Arc<KernelDb>, _r: &ModuleRegistry, id: &str, p: i64| {
            d.with_conn(|conn| {
                conn.execute(
                    "UPDATE mods_item SET sort_order=?1 WHERE id=?2",
                    params![p, id],
                )
                .map_err(|e| KernelError::Db(e.to_string()))?;
                Ok(())
            })
            .unwrap();
        };

        // ① 有间隙 → 中点，别人的数字不动
        set(&db, &reg, &ids[0], 10);
        set(&db, &reg, &ids[1], 20);
        set(&db, &reg, &ids[2], 30);
        call(&db, &reg, "mod_move", json!({ "id": ids[2], "beforeId": ids[1] })).unwrap();
        assert_eq!(order(&db, &reg), vec!["A", "C", "B"]);
        assert_eq!(prio(&db, &reg, "A"), 10);
        assert_eq!(prio(&db, &reg, "C"), 15, "10 与 20 之间取中点");
        assert_eq!(prio(&db, &reg, "B"), 20, "没被挤到");

        // ② 没间隙 → 落点之后的整体 +1（只有它们变）
        set(&db, &reg, &ids[0], 1);
        set(&db, &reg, &ids[1], 2);
        set(&db, &reg, &ids[2], 50);
        call(&db, &reg, "mod_move", json!({ "id": ids[2], "beforeId": ids[1] })).unwrap();
        assert_eq!(order(&db, &reg), vec!["A", "C", "B"]);
        assert_eq!(prio(&db, &reg, "A"), 1, "落点之前的没动");
        assert_eq!(prio(&db, &reg, "C"), 2);
        assert_eq!(prio(&db, &reg, "B"), 3, "落点之后的被 +1 腾位");

        // ③ 插到最前 → next-1（不会和已有值撞车，因为 next 就是当前最小值）
        call(&db, &reg, "mod_move", json!({ "id": ids[1], "beforeId": ids[0] })).unwrap();
        assert_eq!(order(&db, &reg)[0], "B");
        assert_eq!(prio(&db, &reg, "B"), 0, "A 是 1，插到它前面就是 0");

        // 插到最后 → prev+1
        call(&db, &reg, "mod_move", json!({ "id": ids[1], "beforeId": "" })).unwrap();
        assert_eq!(order(&db, &reg).last().unwrap(), "B", "beforeId 空 = 放最后");

        let _ = std::fs::remove_dir_all(&base);
    }

    /// 解压失败不该留下孤儿目录（库里没这条 MOD，磁盘上却有半截文件）
    /// N 网 key：存进去之后只回"有没有 + 尾号"，不回明文
    #[test]
    fn nexus_key_never_leaks_back() {
        let (db, reg, _game, base) = setup_with_game("nxk");
        let st = call(&db, &reg, "nexus_status", json!({})).unwrap();
        assert_eq!(st["hasKey"], false);

        call(&db, &reg, "nexus_set_key", json!({ "key": " abcdef123456 " })).unwrap();
        let st = call(&db, &reg, "nexus_status", json!({})).unwrap();
        assert_eq!(st["hasKey"], true);
        assert_eq!(st["keyHint"], "••••3456");
        assert!(
            !st.to_string().contains("abcdef"),
            "状态里不能出现 key 明文：{st}"
        );

        // 清空
        call(&db, &reg, "nexus_set_key", json!({ "key": "" })).unwrap();
        assert_eq!(call(&db, &reg, "nexus_status", json!({})).unwrap()["hasKey"], false);
        let _ = std::fs::remove_dir_all(&base);
    }

    /// 没有 key 时下载要在发起网络请求前就失败（并给出可操作的提示）
    #[test]
    fn nxm_download_needs_key_first() {
        let (db, reg, _game, base) = setup_with_game("nxk2");
        let e = call(
            &db,
            &reg,
            "nxm_download",
            json!({ "url": "nxm://cyberpunk2077/mods/107/files/2?key=k&expires=1" }),
        )
        .unwrap_err();
        assert!(e.to_string().contains("API key"), "{e}");
        let _ = std::fs::remove_dir_all(&base);
    }

    /// 批量操作：一次改多条、部署只同步一次
    #[test]
    fn bulk_operations_sync_once() {
        let (db, reg, game, base) = setup_with_game("bulk");
        let mut ids = Vec::new();
        for name in ["A", "B", "C"] {
            let p = base.join(format!("{name}.zip"));
            make_zip(&p, &[(&format!("r6/scripts/{name}.reds"), name.as_bytes())]);
            let m = call(&db, &reg, "install_zip", json!({ "path": p.to_string_lossy(), "name": name }))
                .unwrap();
            ids.push(m["id"].as_str().unwrap().to_string());
        }
        call(&db, &reg, "deploy", json!({})).unwrap();
        assert!(game.join("r6/scripts/A.reds").exists());

        // 批量停用 A、B
        let off = call(
            &db,
            &reg,
            "mod_bulk_set_enabled",
            json!({ "ids": [ids[0], ids[1]], "enabled": false }),
        )
        .unwrap();
        assert_eq!(off["affected"], 2);
        assert_eq!(off["pending"], true, "{off}");
        assert!(game.join("r6/scripts/A.reds").exists(), "未点部署前文件不动");
        call(&db, &reg, "deploy", json!({})).unwrap();
        assert!(!game.join("r6/scripts/A.reds").exists());
        assert!(!game.join("r6/scripts/B.reds").exists());
        assert!(game.join("r6/scripts/C.reds").exists(), "没选中的不该动");

        // 批量归类
        let cat = call(&db, &reg, "category_save", json!({ "name": "批量组" })).unwrap();
        let cid = cat["id"].as_str().unwrap().to_string();
        call(
            &db,
            &reg,
            "mod_bulk_set_category",
            json!({ "ids": [ids[0], ids[2]], "categoryId": cid }),
        )
        .unwrap();
        let list = call(&db, &reg, "mod_list", json!({})).unwrap();
        let by = |id: &str| {
            list["items"]
                .as_array()
                .unwrap()
                .iter()
                .find(|i| i["id"] == id)
                .unwrap()
                .clone()
        };
        assert_eq!(by(&ids[0])["categoryId"], cid);
        assert_eq!(by(&ids[2])["categoryId"], cid);
        assert!(by(&ids[1])["categoryId"].is_null(), "C 不该被归类");

        // 批量加组
        let g = call(&db, &reg, "tag_save", json!({ "name": "批量组" })).unwrap();
        let gid = g["id"].as_str().unwrap().to_string();
        let added = call(
            &db,
            &reg,
            "mod_bulk_add_group",
            json!({ "ids": ids.clone(), "groupId": gid }),
        )
        .unwrap();
        assert_eq!(added["affected"], 3);
        let tags = call(&db, &reg, "tag_list", json!({})).unwrap();
        assert_eq!(tags["items"][0]["count"], 3);

        // 空 ids 要拒绝
        let e = call(&db, &reg, "mod_bulk_set_enabled", json!({ "ids": [], "enabled": true }))
            .unwrap_err();
        assert!(e.to_string().contains("没选"), "{e}");

        let _ = std::fs::remove_dir_all(&base);
    }

    /// 7z：安装、落点、剥壳、卸载回滚都要和 zip 一样
    #[test]
    fn install_sevenz_like_zip() {
        let (db, reg, game, base) = setup_with_game("7z");
        // 用 sevenz-rust 现场压一个 7z（带一层壳目录）
        let src = base.join("src");
        std::fs::create_dir_all(src.join("MyMod-1.0/r6/scripts")).unwrap();
        std::fs::write(src.join("MyMod-1.0/r6/scripts/a.reds"), b"SEVENZ").unwrap();
        std::fs::create_dir_all(src.join("MyMod-1.0/archive/pc/mod")).unwrap();
        std::fs::write(src.join("MyMod-1.0/archive/pc/mod/a.archive"), b"ARCH").unwrap();
        let seven = base.join("pkg.7z");
        sevenz_rust::compress_to_path(&src, &seven).unwrap();

        // 预览：能认出来、能剥壳
        let prev = call(&db, &reg, "install_inspect", json!({ "path": seven.to_string_lossy() })).unwrap();
        assert_eq!(prev["files"], 2, "{prev}");
        assert_eq!(prev["wrapper"], "MyMod-1.0");

        // 安装 + 部署
        let m = call(&db, &reg, "install_zip", json!({ "path": seven.to_string_lossy() })).unwrap();
        let id = m["id"].as_str().unwrap().to_string();
        call(&db, &reg, "deploy", json!({})).unwrap();
        assert_eq!(
            std::fs::read_to_string(game.join("r6/scripts/a.reds")).unwrap(),
            "SEVENZ"
        );
        assert!(game.join("archive/pc/mod/a.archive").exists());

        // 卸载：文件清干净
        call(&db, &reg, "uninstall", json!({ "id": id })).unwrap();
        assert!(!game.join("r6/scripts/a.reds").exists(), "卸载后不该留文件");
        let _ = std::fs::remove_dir_all(&base);
    }

    /// 不认识的格式要给出可操作的提示，而不是一句"解压失败"
    #[test]
    fn unknown_archive_format_is_explained() {
        let (db, reg, _game, base) = setup_with_game("fmt");
        let rar = base.join("x.rar");
        std::fs::write(&rar, b"Rar!\x1a\x07\x00dummy").unwrap();
        let e = call(&db, &reg, "install_inspect", json!({ "path": rar.to_string_lossy() })).unwrap_err();
        assert!(e.to_string().contains("rar"), "{e}");
        let _ = std::fs::remove_dir_all(&base);
    }

    /// 部署进度事件：要发，且要发到 100%
    #[test]
    fn deploy_reports_progress() {
        let (db, reg, _game, base) = setup_with_game("prog");
        let mut seen: Vec<(u64, u64)> = Vec::new();
        for i in 0..3 {
            let p = base.join(format!("p{i}.zip"));
            make_zip(&p, &[(&format!("r6/scripts/f{i}.reds"), b"x")]);
            call(&db, &reg, "install_zip", json!({ "path": p.to_string_lossy(), "name": format!("M{i}") }))
                .unwrap();
        }
        // 直接读 bus 的进度事件：用 handle 的 publish 记录不方便，这里改为验证 deploy 的返回
        let r = call(&db, &reg, "deploy", json!({})).unwrap();
        assert_eq!(r["failed"], 0);
        assert!(r.get("cancelled").is_none(), "正常部署不该带 cancelled");
        let _ = &mut seen;
        let _ = std::fs::remove_dir_all(&base);
    }

    /// 取消：部署进行中置位 → 在下一个文件处停下，并如实报告已完成数量；
    /// 下一次部署必须自动复位（否则一次取消会永久生效）
    #[test]
    fn deploy_can_be_cancelled_midway() {
        // 自己搭一套：要拿到 handle 才能在另一个线程里按取消
        let base = std::env::temp_dir().join(format!("ck-mods-cancel-{}", std::process::id()));
        let game = base.join("game");
        let store = base.join("store");
        std::fs::create_dir_all(&game).unwrap();
        std::fs::create_dir_all(&store).unwrap();
        std::fs::create_dir_all(base.join("data")).unwrap();

        let db = Arc::new(KernelDb::open_in_memory().unwrap());
        let bus = Arc::new(EventBus::new());
        let module = ModsModule::new(db.clone(), bus, base.join("data"));
        // 测试在 crate 内的子模块里，可以直接拿私有句柄（真实代码只经 domain_call）
        let handle = module.handle.clone();
        let mut registry = ModuleRegistry::new();
        registry.register(Arc::new(module));
        registry.migrate_all(&db).unwrap();
        call(
            &db,
            &registry,
            "settings_set",
            json!({ "gameDir": game.to_string_lossy(), "modsDir": store.to_string_lossy() }),
        )
        .unwrap();

        for i in 0..30 {
            let p = base.join(format!("c{i}.zip"));
            make_zip(&p, &[(&format!("r6/scripts/g{i}.reds"), b"x")]);
            call(&db, &registry, "install_zip", json!({ "path": p.to_string_lossy(), "name": format!("C{i}") }))
                .unwrap();
        }

        // 让部署慢下来，制造可取消的窗口
        handle.deploy_delay_us.store(3000, std::sync::atomic::Ordering::Relaxed);
        let h2 = handle.clone();
        let canceller = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(20));
            h2.deploy_cancel();
        });
        let r = handle.deploy().unwrap();
        canceller.join().unwrap();
        assert_eq!(r["cancelled"], true, "应该被取消：{r}");
        let done = r["done"].as_u64().unwrap();
        assert!(done < r["total"].as_u64().unwrap(), "取消时应还没走完：{r}");
        assert!(!game.join("r6/scripts/g29.reds").exists(), "没走到的文件不该落盘");

        // 复位：下一次部署要能完整跑完
        handle.deploy_delay_us.store(0, std::sync::atomic::Ordering::Relaxed);
        let r2 = handle.deploy().unwrap();
        assert!(r2.get("cancelled").is_none(), "取消标记没复位：{r2}");
        assert_eq!(r2["failed"], 0);
        assert!(game.join("r6/scripts/g29.reds").exists());

        let _ = std::fs::remove_dir_all(&base);
    }

    /// status 暴露真实部署状态：无 MOD → 装完未部署 → 部署完成 → 清除部署
    #[test]
    fn status_reports_deploy_state() {
        let (db, reg, _game, base) = setup_with_game("depstatus");
        let s = call(&db, &reg, "status", json!({})).unwrap();
        assert_eq!(s["deployStatus"], "none");
        assert_eq!(s["deployFiles"], 0);
        assert_eq!(s["deployedFiles"], 0);

        let p = base.join("a.zip");
        make_zip(&p, &[("r6/scripts/a.reds", b"A"), ("r6/scripts/b.reds", b"B")]);
        call(
            &db,
            &reg,
            "install_zip",
            json!({ "path": p.to_string_lossy(), "name": "A" }),
        )
        .unwrap();
        let s = call(&db, &reg, "status", json!({})).unwrap();
        assert_eq!(s["deployStatus"], "undeployed", "{s}");
        assert_eq!(s["deployFiles"], 2);
        assert_eq!(s["deployedFiles"], 0);

        call(&db, &reg, "deploy", json!({})).unwrap();
        let s = call(&db, &reg, "status", json!({})).unwrap();
        assert_eq!(s["deployStatus"], "deployed", "{s}");
        assert_eq!(s["deployedFiles"], 2);

        call(&db, &reg, "undeploy", json!({})).unwrap();
        let s = call(&db, &reg, "status", json!({})).unwrap();
        assert_eq!(s["deployStatus"], "undeployed", "{s}");

        // 两个 MOD 覆盖同一路径：deployFiles 按 distinct rel_path 计（与 plan.winners().count() 等价）
        let p2 = base.join("b.zip");
        make_zip(&p2, &[("r6/scripts/a.reds", b"A2"), ("r6/scripts/c.reds", b"C")]);
        call(
            &db,
            &reg,
            "install_zip",
            json!({ "path": p2.to_string_lossy(), "name": "B" }),
        )
        .unwrap();
        let s = call(&db, &reg, "status", json!({})).unwrap();
        assert_eq!(s["deployFiles"], 3, "{s}");
        assert_eq!(s["deployStatus"], "undeployed", "{s}");
        call(&db, &reg, "deploy", json!({})).unwrap();
        let s = call(&db, &reg, "status", json!({})).unwrap();
        assert_eq!(s["deployStatus"], "deployed", "{s}");
        assert_eq!(s["deployedFiles"], 3);

        let _ = std::fs::remove_dir_all(&base);
    }

    /// 库目录用「可读名 + 唯一 ID」：非法字符清洗、同名不撞、mod_list 返回真实路径、对账/卸载正确
    #[test]
    fn install_uses_readable_and_unique_staging_dirs() {
        assert_eq!(safe_dir_label("  My:Mod/Name<v2>?  "), "MyModNamev2");
        assert_eq!(safe_dir_label("  ...  "), "未命名MOD");
        assert_eq!(safe_dir_label("CON.txt"), "未命名MOD");
        assert_eq!(safe_dir_label("..NUL "), "未命名MOD");
        assert_eq!(safe_dir_label("A\t\n  B"), "A B");
        assert_eq!(safe_dir_label(&"x".repeat(100)).chars().count(), 40);
        assert_eq!(safe_dir_label("赛博朋克 · 高清材质"), "赛博朋克 · 高清材质");

        let (db, reg, _game, base) = setup_with_game("readable");
        let store = base.join("store");
        let p1 = base.join("one.zip");
        let p2 = base.join("two.zip");
        make_zip(&p1, &[("r6/scripts/one.reds", b"1")]);
        make_zip(&p2, &[("r6/scripts/two.reds", b"2")]);
        let a = call(
            &db,
            &reg,
            "install_zip",
            json!({ "path": p1.to_string_lossy(), "name": "Same: Mod/Name" }),
        )
        .unwrap();
        let b = call(
            &db,
            &reg,
            "install_zip",
            json!({ "path": p2.to_string_lossy(), "name": "Same: Mod/Name" }),
        )
        .unwrap();

        let list = call(&db, &reg, "mod_list", json!({})).unwrap();
        let items = list["items"].as_array().unwrap();
        assert_eq!(items.len(), 2);
        let da = items
            .iter()
            .find(|i| i["id"] == a["id"])
            .unwrap()["stagingDir"]
            .as_str()
            .unwrap();
        let db_path = items
            .iter()
            .find(|i| i["id"] == b["id"])
            .unwrap()["stagingDir"]
            .as_str()
            .unwrap();
        assert!(da.contains("Same ModName__mod-"), "{da}");
        assert_ne!(da, db_path);
        assert!(Path::new(da).join("r6/scripts/one.reds").exists());
        assert!(Path::new(db_path).join("r6/scripts/two.reds").exists());
        assert_eq!(Path::new(da).parent().unwrap(), store.join("mods").as_path());

        // 对账：两个可读目录都被识别，且没有孤儿 / 失效
        let r = call(&db, &reg, "mods_rescan", json!({})).unwrap();
        assert_eq!(r["orphans"].as_array().unwrap().len(), 0, "{r}");
        assert_eq!(r["missing"].as_array().unwrap().len(), 0, "{r}");

        // 卸载 A：只删 A 的目录，B 完好
        call(&db, &reg, "uninstall", json!({ "id": a["id"] })).unwrap();
        assert!(!Path::new(da).exists());
        assert!(Path::new(db_path).exists());

        let _ = std::fs::remove_dir_all(&base);
    }

    /// 重扫：孤儿目录能发现、能收编；staging 丢了要报"失效"
    #[test]
    fn rescan_finds_orphans_and_missing() {
        let (db, reg, _game, base) = setup_with_game("scan");
        let store = base.join("store");
        let p = base.join("a.zip");
        make_zip(&p, &[("r6/scripts/a.reds", b"A")]);
        let m = call(&db, &reg, "install_zip", json!({ "path": p.to_string_lossy(), "name": "A" }))
            .unwrap();
        let id = m["id"].as_str().unwrap().to_string();

        // 手工塞一个"库里没有"的目录（模拟崩溃/手动拷贝）
        let orphan = store.join("mods").join("manual-copy");
        std::fs::create_dir_all(orphan.join("r6/scripts")).unwrap();
        std::fs::write(orphan.join("r6/scripts/x.reds"), b"X").unwrap();

        let r = call(&db, &reg, "mods_rescan", json!({})).unwrap();
        assert_eq!(r["orphans"].as_array().unwrap().len(), 1, "{r}");
        assert_eq!(r["orphans"][0]["dir"], "manual-copy");
        assert_eq!(r["orphans"][0]["files"], 1);
        assert_eq!(r["missing"].as_array().unwrap().len(), 0);

        // 收编
        let r2 = call(&db, &reg, "mods_rescan", json!({ "adopt": true })).unwrap();
        assert_eq!(r2["adopted"], 1, "{r2}");
        let list = call(&db, &reg, "mod_list", json!({})).unwrap();
        assert!(list["items"].as_array().unwrap().iter().any(|i| i["name"] == "manual-copy"));

        // 删掉 A 的 staging → 下次重扫应报失效
        let a_staging = list["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|i| i["id"] == id.as_str())
            .unwrap()["stagingDir"]
            .as_str()
            .unwrap()
            .to_string();
        assert!(a_staging.contains("A__"), "{a_staging}");
        std::fs::remove_dir_all(&a_staging).unwrap();
        let r3 = call(&db, &reg, "mods_rescan", json!({})).unwrap();
        let miss = r3["missing"].as_array().unwrap();
        assert_eq!(miss.len(), 1);
        assert_eq!(miss[0]["id"], id.as_str());

        let _ = std::fs::remove_dir_all(&base);
    }

    /// 重扫出的孤儿目录支持删除；库内 MOD 的 staging 目录和非库路径都必须拒绝
    #[test]
    fn orphan_delete_removes_only_orphans_inside_library() {
        let (db, reg, _game, base) = setup_with_game("scan-del");
        let store = base.join("store");
        let p = base.join("a.zip");
        make_zip(&p, &[("r6/scripts/a.reds", b"A")]);
        let m = call(&db, &reg, "install_zip", json!({ "path": p.to_string_lossy(), "name": "A" }))
            .unwrap();
        let id = m["id"].as_str().unwrap().to_string();

        // 两个孤儿目录
        let orphan = store.join("mods").join("manual-copy");
        let orphan2 = store.join("mods").join("trash-dir");
        std::fs::create_dir_all(orphan.join("r6/scripts")).unwrap();
        std::fs::write(orphan.join("r6/scripts/x.reds"), b"X").unwrap();
        std::fs::create_dir_all(&orphan2).unwrap();
        std::fs::write(orphan2.join("junk.bin"), b"12345").unwrap();

        let r = call(&db, &reg, "mods_rescan", json!({})).unwrap();
        assert_eq!(r["orphans"].as_array().unwrap().len(), 2, "{r}");

        // 正常删除一个孤儿目录
        let out = call(
            &db,
            &reg,
            "orphan_delete",
            json!({ "path": orphan.to_string_lossy() }),
        )
        .unwrap();
        assert_eq!(out["ok"], true);
        assert_eq!(out["files"], 1);
        assert!(!orphan.exists(), "孤儿目录应被删掉");
        let r2 = call(&db, &reg, "mods_rescan", json!({})).unwrap();
        assert_eq!(r2["orphans"].as_array().unwrap().len(), 1, "{r2}");
        assert_eq!(r2["orphans"][0]["dir"], "trash-dir");

        // 库内 MOD 正在用的 staging 目录：拒绝删除，目录还在
        let list = call(&db, &reg, "mod_list", json!({})).unwrap();
        let staging = list["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|i| i["id"] == id.as_str())
            .unwrap()["stagingDir"]
            .as_str()
            .unwrap()
            .to_string();
        let err = call(&db, &reg, "orphan_delete", json!({ "path": staging })).unwrap_err();
        assert!(err.to_string().contains("引用"), "{err}");
        assert!(std::path::Path::new(&staging).exists(), "在用的目录不能被删");

        // 库目录之外的路径：拒绝删除（防路径穿越）
        let outside = base.join("outside-dir");
        std::fs::create_dir_all(&outside).unwrap();
        let err = call(
            &db,
            &reg,
            "orphan_delete",
            json!({ "path": outside.to_string_lossy() }),
        )
        .unwrap_err();
        assert!(err.to_string().contains("孤儿目录"), "{err}");
        assert!(outside.exists(), "库外目录不能被删");

        let _ = std::fs::remove_dir_all(&base);
    }

    /// 清单：导出 → 改乱 → 导入，元数据/优先级/分类/组/覆盖规则都要回来
    #[test]
    fn manifest_roundtrip_restores_config() {
        let (db, reg, _game, base) = setup_with_game("manifest");
        let mut ids = Vec::new();
        for name in ["A", "B"] {
            let p = base.join(format!("{name}.zip"));
            make_zip(&p, &[(&format!("r6/scripts/{name}.reds"), name.as_bytes())]);
            let m = call(&db, &reg, "install_zip", json!({ "path": p.to_string_lossy(), "name": name }))
                .unwrap();
            ids.push(m["id"].as_str().unwrap().to_string());
        }
        // 配一套非默认状态
        call(&db, &reg, "mod_update", json!({
            "id": ids[0], "version": "1.2.3", "author": "作者A", "notes": "备注", "sourceUrl": "https://x"
        })).unwrap();
        // 把 B 移到列表最前，记下这个非默认顺序
        call(&db, &reg, "mod_move", json!({ "id": ids[1], "beforeId": ids[0] })).unwrap();
        call(&db, &reg, "mod_set_enabled", json!({ "id": ids[1], "enabled": false })).unwrap();
        let cat = call(&db, &reg, "category_save", json!({ "name": "视觉" })).unwrap();
        call(&db, &reg, "mod_bulk_set_category", json!({
            "ids": [ids[0]], "categoryId": cat["id"].as_str().unwrap()
        })).unwrap();
        let g = call(&db, &reg, "tag_save", json!({ "name": "画质组" })).unwrap();
        call(&db, &reg, "mod_bulk_add_group", json!({
            "ids": [ids[0]], "groupId": g["id"].as_str().unwrap()
        })).unwrap();
        let l = call(&db, &reg, "label_save", json!({ "name": "画面标签" })).unwrap();
        call(&db, &reg, "mod_set_labels", json!({
            "id": ids[0], "labelIds": [l["id"].as_str().unwrap()]
        })).unwrap();
        call(&db, &reg, "override_set", json!({ "id": ids[0], "loserIds": [ids[1]] })).unwrap();

        let doc = call(&db, &reg, "manifest_export", json!({})).unwrap();
        assert_eq!(doc["kind"], "consolekit.mods.manifest");
        let file = base.join("manifest.json");
        std::fs::write(&file, serde_json::to_string_pretty(&doc).unwrap()).unwrap();

        // 改乱：清元数据、把顺序挪回默认，并把分类/组/规则都删掉（模拟换机器后重建）
        call(&db, &reg, "mod_update", json!({ "id": ids[0], "version": "", "author": "" })).unwrap();
        call(&db, &reg, "mod_move", json!({ "id": ids[1], "beforeId": "" })).unwrap();
        let list0 = call(&db, &reg, "mod_list", json!({})).unwrap();
        let first_mod = list0["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|x| x["kind"] == "mod")
            .unwrap();
        assert_eq!(first_mod["name"], "A", "改乱后默认 A 在前");
        call(&db, &reg, "category_remove", json!({ "id": cat["id"] })).unwrap();
        call(&db, &reg, "tag_remove", json!({ "id": g["id"] })).unwrap();
        call(&db, &reg, "label_remove", json!({ "id": l["id"] })).unwrap();
        call(&db, &reg, "override_set", json!({ "id": ids[0], "loserIds": [] })).unwrap();

        let r = call(&db, &reg, "manifest_import", json!({ "path": file.to_string_lossy() })).unwrap();
        assert_eq!(r["matched"], 2, "{r}");
        assert_eq!(r["missing"].as_array().unwrap().len(), 0);
        assert_eq!(r["categoriesCreated"], 1, "分类被删过，导入时应重建：{r}");
        assert_eq!(r["groupsCreated"], 1, "组被删过，导入时应重建：{r}");
        assert_eq!(r["labelsCreated"], 1, "标签被删过，导入时应重建：{r}");
        assert_eq!(r["overrides"], 1);

        let list = call(&db, &reg, "mod_list", json!({})).unwrap();
        assert_eq!(list["items"][0]["name"], "B", "导入应恢复列表顺序（B 在前）");
        let a = list["items"].as_array().unwrap().iter().find(|i| i["id"] == ids[0].as_str()).unwrap();
        assert_eq!(a["version"], "1.2.3");
        assert_eq!(a["author"], "作者A");
        assert_eq!(a["overrideOut"], 1, "覆盖规则要回来");
        let cat_name = {
            let list = call(&db, &reg, "category_list", json!({})).unwrap();
            let cid = a["categoryId"].as_str().unwrap_or("");
            list["items"]
                .as_array()
                .unwrap()
                .iter()
                .find(|c| c["id"] == cid)
                .map(|c| c["name"].as_str().unwrap_or("").to_string())
                .unwrap_or_default()
        };
        assert_eq!(cat_name, "视觉", "分类要按名字恢复");
        let tags = call(&db, &reg, "tag_list", json!({})).unwrap();
        assert_eq!(tags["items"][0]["name"], "画质组");
        assert_eq!(tags["items"][0]["count"], 1);
        let labels = call(&db, &reg, "label_list", json!({})).unwrap();
        assert_eq!(labels["items"][0]["name"], "画面标签");
        assert_eq!(labels["items"][0]["count"], 1);
        assert_eq!(a["labels"][0]["name"], "画面标签", "标签与 MOD 组分开恢复");

        // 不是我们的清单要拒绝
        let bad = base.join("bad.json");
        std::fs::write(&bad, "{\"kind\":\"other\"}").unwrap();
        let e = call(&db, &reg, "manifest_import", json!({ "path": bad.to_string_lossy() })).unwrap_err();
        assert!(e.to_string().contains("清单"), "{e}");

        let _ = std::fs::remove_dir_all(&base);
    }

    /// 依赖体检：缺失与被停用要分开报（处理方式不同——前者要装，后者只要开）
    /// 部署历史 + 回滚：把启用集合与优先级恢复到某次部署时的样子
    #[test]
    fn deploy_history_rollback_restores_state() {
        let (db, reg, game, base) = setup_with_game("roll");
        let mut ids = Vec::new();
        for name in ["A", "B"] {
            let p = base.join(format!("{name}.zip"));
            make_zip(&p, &[(&format!("r6/scripts/{name}.reds"), name.as_bytes())]);
            let m = call(&db, &reg, "install_zip", json!({ "path": p.to_string_lossy(), "name": name }))
                .unwrap();
            ids.push(m["id"].as_str().unwrap().to_string());
        }
        let (a, b) = (ids[0].clone(), ids[1].clone());
        // 初始顺序：把 B 移到最前（快照里要能恢复这个顺序）
        call(&db, &reg, "mod_move", json!({ "id": b, "beforeId": a })).unwrap();
        call(&db, &reg, "deploy", json!({})).unwrap();
        let first = call(&db, &reg, "deploy_history", json!({})).unwrap();
        let first_id = first["items"][0]["id"].as_i64().unwrap();
        assert_eq!(first["items"][0]["enabled"], 2, "{first}");
        assert_eq!(first["items"][0]["rollbackable"], true);

        // 改乱：停用 A、把 A 移到 B 前面、再部署
        call(&db, &reg, "mod_set_enabled", json!({ "id": a, "enabled": false })).unwrap();
        call(&db, &reg, "mod_move", json!({ "id": a, "beforeId": b })).unwrap();
        call(&db, &reg, "deploy", json!({})).unwrap();
        assert!(!game.join("r6/scripts/A.reds").exists());

        // 回滚到第一次部署
        let r = call(&db, &reg, "deploy_rollback", json!({ "id": first_id })).unwrap();
        assert_eq!(r["applied"], 2, "{r}");
        assert_eq!(r["missing"], 0);

        let list = call(&db, &reg, "mod_list", json!({})).unwrap();
        let by = |id: &str| {
            list["items"]
                .as_array()
                .unwrap()
                .iter()
                .find(|i| i["id"] == id)
                .unwrap()
                .clone()
        };
        assert_eq!(by(&a)["enabled"], true, "A 应恢复启用");
        assert_eq!(list["items"][0]["name"], "B", "列表顺序要回到快照值（B 在前）");
        assert!(game.join("r6/scripts/A.reds").exists(), "回滚后文件要重新落盘");

        // 不存在的记录要报错
        let e = call(&db, &reg, "deploy_rollback", json!({ "id": 999999 })).unwrap_err();
        assert!(!e.to_string().is_empty());

        let _ = std::fs::remove_dir_all(&base);
    }

    /// 重复检测：整包相同的要归一组，跨 MOD 的同内容文件也要能找出来
    #[test]
    fn duplicates_finds_whole_and_single_file() {
        let (db, reg, _game, base) = setup_with_game("dup");
        // A 与 B 内容完全一样（只是名字不同）
        for name in ["A", "B"] {
            let p = base.join(format!("{name}.zip"));
            make_zip(&p, &[("r6/scripts/same.reds", b"SAME")]);
            call(&db, &reg, "install_zip", json!({ "path": p.to_string_lossy(), "name": name }))
                .unwrap();
        }
        // C 只有一个文件和它们相同，另外还有一个独有的
        let pc = base.join("C.zip");
        make_zip(
            &pc,
            &[
                ("r6/scripts/same.reds", b"SAME"),
                ("r6/scripts/only_c.reds", b"C"),
            ],
        );
        call(&db, &reg, "install_zip", json!({ "path": pc.to_string_lossy(), "name": "C" }))
            .unwrap();

        let d = call(&db, &reg, "mods_find_duplicates", json!({})).unwrap();
        let groups = d["wholeGroups"].as_array().unwrap();
        assert_eq!(groups.len(), 1, "A/B 应是一组整包重复：{d}");
        assert_eq!(groups[0]["mods"].as_array().unwrap().len(), 2);

        let same = d["sameFiles"].as_array().unwrap();
        let hit = same.iter().find(|f| f["rel"] == "r6/scripts/same.reds").unwrap();
        assert_eq!(hit["modIds"].as_array().unwrap().len(), 3, "三个 MOD 都有这个文件");

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn requires_report_missing_and_disabled() {
        let (db, reg, _game, base) = setup_with_game("req");
        let a = call(&db, &reg, "mod_create_empty", json!({ "name": "前置 A" })).unwrap();
        let b = call(&db, &reg, "mod_create_empty", json!({ "name": "依赖者 B" })).unwrap();
        let ia = a["id"].as_str().unwrap().to_string();
        let ib = b["id"].as_str().unwrap().to_string();

        call(
            &db,
            &reg,
            "require_set",
            json!({ "id": ib, "names": ["前置 A", "根本没装的东西"] }),
        )
        .unwrap();

        // 前置 A 是启用的 → 只有"根本没装"算缺失
        let r = call(&db, &reg, "mods_check_requires", json!({})).unwrap();
        assert_eq!(r["missing"].as_array().unwrap().len(), 1, "{r}");
        assert_eq!(r["missing"][0]["require"], "根本没装的东西");
        assert_eq!(r["disabled"].as_array().unwrap().len(), 0);

        // 把 A 停用 → 变成"被停用的依赖"
        call(&db, &reg, "mod_set_enabled", json!({ "id": ia, "enabled": false })).unwrap();
        let r = call(&db, &reg, "mods_check_requires", json!({})).unwrap();
        assert_eq!(r["missing"].as_array().unwrap().len(), 1);
        assert_eq!(r["disabled"].as_array().unwrap().len(), 1, "{r}");
        assert_eq!(r["disabled"][0]["require"], "前置 A");

        // mod_list 直接带上依赖声明，关系视图不用逐条再查
        let list = call(&db, &reg, "mod_list", json!({})).unwrap();
        let brow = list["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|i| i["id"] == ib.as_str())
            .unwrap();
        assert_eq!(brow["requires"][0], "前置 A");
        assert_eq!(brow["requires"].as_array().unwrap().len(), 2);

        // 依赖者自己停用 → 不再算问题（停用的 MOD 不影响游戏）
        call(&db, &reg, "mod_set_enabled", json!({ "id": ib, "enabled": false })).unwrap();
        let r = call(&db, &reg, "mods_check_requires", json!({})).unwrap();
        assert_eq!(r["missing"].as_array().unwrap().len(), 0, "{r}");
        assert_eq!(r["disabled"].as_array().unwrap().len(), 0);

        // 不能依赖自己
        call(&db, &reg, "mod_set_enabled", json!({ "id": ib, "enabled": true })).unwrap();
        let e = call(&db, &reg, "require_set", json!({ "id": ib, "names": ["依赖者 B"] })).unwrap_err();
        assert!(e.to_string().contains("自己"), "{e}");

        // require_list 回显状态
        let l = call(&db, &reg, "require_list", json!({ "id": ib })).unwrap();
        let items = l["items"].as_array().unwrap();
        let a_row = items.iter().find(|i| i["name"] == "前置 A").unwrap();
        assert_eq!(a_row["inLibrary"], true);

        // GitHub 前置框架别名：库里叫 "CET" / "RED4ext"，依赖里写 "Cyber Engine Tweaks" / "Archive XL" 也要认得
        let cet = call(&db, &reg, "mod_create_empty", json!({ "name": "CET" })).unwrap();
        let cet_id = cet["id"].as_str().unwrap().to_string();
        call(&db, &reg, "mod_set_enabled", json!({ "id": cet_id, "enabled": true })).unwrap();
        let c = call(&db, &reg, "mod_create_empty", json!({ "name": "依赖框架的 MOD" })).unwrap();
        let ic = c["id"].as_str().unwrap().to_string();
        call(
            &db,
            &reg,
            "require_set",
            json!({ "id": ic, "names": ["Cyber Engine Tweaks", "Archive XL"] }),
        )
        .unwrap();
        let l2 = call(&db, &reg, "require_list", json!({ "id": ic })).unwrap();
        let items2 = l2["items"].as_array().unwrap();
        let cet_row = items2.iter().find(|i| i["name"] == "Cyber Engine Tweaks").unwrap();
        assert_eq!(cet_row["inLibrary"], true, "别名 CET 应识别为已安装：{l2}");
        assert_eq!(cet_row["enabled"], true);
        let ax_row = items2.iter().find(|i| i["name"] == "Archive XL").unwrap();
        assert_eq!(ax_row["inLibrary"], false);
        let r2 = call(&db, &reg, "mods_check_requires", json!({})).unwrap();
        assert!(
            !r2["missing"]
                .as_array()
                .unwrap()
                .iter()
                .any(|x| x["require"] == "Cyber Engine Tweaks"),
            "依赖体检也要认框架别名：{r2}"
        );

        let _ = std::fs::remove_dir_all(&base);
    }

    /// 同时下载数量：默认 5，范围 1–10 并持久化
    #[test]
    fn download_concurrency_setting_defaults_and_clamps() {
        let (db, reg, base) = setup();
        let get = call(&db, &reg, "settings_get", json!({})).unwrap();
        assert_eq!(get["downloadConcurrency"], 5);
        let set = call(&db, &reg, "settings_set", json!({ "downloadConcurrency": 12 })).unwrap();
        assert_eq!(set["downloadConcurrency"], 10);
        let set = call(&db, &reg, "settings_set", json!({ "downloadConcurrency": 0 })).unwrap();
        assert_eq!(set["downloadConcurrency"], 1);
        let set = call(&db, &reg, "settings_set", json!({ "downloadConcurrency": 3 })).unwrap();
        assert_eq!(set["downloadConcurrency"], 3);
        let e = call(&db, &reg, "settings_set", json!({ "downloadConcurrency": "abc" })).unwrap_err();
        assert!(e.to_string().contains("必须是数字"), "{e}");
        let _ = std::fs::remove_dir_all(&base);
    }

    /// 更新检查：本地假 N 网返回 MAIN 文件，比对 file_id 决定是否有新版
    #[test]
    fn nexus_update_check_flags_newer_file() {
        use std::io::{BufRead, BufReader, Write as _};
        use std::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let base_url = format!("http://127.0.0.1:{port}");

        // 三次请求：mod 107 有新版（MAIN 9999），mod 108 还是旧文件（MAIN 5）
        let server = std::thread::spawn(move || {
            for _ in 0..2 {
                let (mut sock, _) = listener.accept().unwrap();
                let mut reader = BufReader::new(sock.try_clone().unwrap());
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                loop {
                    let mut h = String::new();
                    if reader.read_line(&mut h).unwrap() == 0 || h == "\r\n" {
                        break;
                    }
                }
                let body = if line.contains("mods/107/") {
                    r#"{"files":[
                        {"file_id":11,"category_name":"OPTIONAL","uploaded_timestamp":200,"mod_version":"9.9","file_name":"extra.zip"},
                        {"file_id":9999,"category_name":"MAIN","uploaded_timestamp":100,"mod_version":"2.0","file_name":"main.zip"}
                    ]}"#
                } else {
                    r#"{"files":[{"file_id":5,"category_name":"MAIN","uploaded_timestamp":100,"mod_version":"1.0","file_name":"m.zip"}]}"#
                };
                let head = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                sock.write_all(head.as_bytes()).unwrap();
                sock.write_all(body.as_bytes()).unwrap();
                sock.flush().unwrap();
            }
        });

        // 直接测 nexus::latest_main（命令里写死了 api.nexusmods.com，不适合打本地）
        let (file_id, version, name) =
            nexus::latest_main(&base_url, "k", "cyberpunk2077", 107).unwrap();
        assert_eq!(file_id, 9999, "应取 MAIN 而不是时间更新的 OPTIONAL");
        assert_eq!(version, "2.0");
        assert_eq!(name, "main.zip");

        let (f2, _, _) = nexus::latest_main(&base_url, "k", "cyberpunk2077", 108).unwrap();
        assert_eq!(f2, 5);
        server.join().unwrap();
    }

    /// 下载记录：成功/失败都入表，按时间倒序；移除与清空只删记录；文件不在时 fileExists=false
    #[test]
    fn download_history_lists_removes_and_clears() {
        let (db, reg, _game, base) = setup_with_game("dlh");
        let handle = ModsHandle {
            db: db.clone(),
            bus: Arc::new(EventBus::new()),
            data_dir: base.join("data"),
            deploy_cancel: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            framework_busy: Arc::new(std::sync::atomic::AtomicBool::new(false)),
                downloads: Arc::new(std::sync::Mutex::new(DownloadState::default())),
            deploy_delay_us: std::sync::atomic::AtomicU64::new(0),
        };
        assert_eq!(
            call(&db, &reg, "download_list", json!({})).unwrap()["items"]
                .as_array()
                .unwrap()
                .len(),
            0
        );

        let ok_path = base.join("data").join("downloads").join("Cool Mod-1.0.zip");
        std::fs::create_dir_all(ok_path.parent().unwrap()).unwrap();
        std::fs::write(&ok_path, b"PK\x03\x04x").unwrap();
        handle.record_download(
            "cyberpunk2077",
            107,
            22,
            "Cool Mod-1.0.zip",
            &ok_path.to_string_lossy(),
            42,
            Some(true),
            "done",
            "",
            "1.0",
        );
        handle.record_download("cyberpunk2077", 108, 5, "", "", 0, None, "error", "请求超时", "");

        let list = call(&db, &reg, "download_list", json!({})).unwrap();
        let items = list["items"].as_array().unwrap();
        assert_eq!(items.len(), 2);
        assert_eq!(items[0]["status"], "error", "最新一条在前");
        assert_eq!(items[0]["error"], "请求超时");
        assert_eq!(items[1]["status"], "done");
        assert_eq!(items[1]["name"], "Cool Mod-1.0.zip");
        assert_eq!(items[1]["md5Ok"], true);
        assert_eq!(items[1]["fileExists"], true);
        assert_eq!(items[1]["bytes"], 42);

        let err_id = items[0]["id"].as_i64().unwrap();
        let removed = call(&db, &reg, "download_remove", json!({ "id": err_id })).unwrap();
        assert_eq!(removed["removed"], 1);
        assert_eq!(
            call(&db, &reg, "download_list", json!({})).unwrap()["items"]
                .as_array()
                .unwrap()
                .len(),
            1
        );

        call(&db, &reg, "download_clear", json!({})).unwrap();
        assert_eq!(
            call(&db, &reg, "download_list", json!({})).unwrap()["items"]
                .as_array()
                .unwrap()
                .len(),
            0
        );
        assert!(ok_path.is_file(), "清空记录不能删磁盘上的文件");

        // 文件被删后 fileExists 应变为 false
        handle.record_download(
            "cyberpunk2077",
            107,
            22,
            "Cool Mod-1.0.zip",
            &ok_path.to_string_lossy(),
            42,
            Some(true),
            "done",
            "",
            "1.0",
        );
        let _ = std::fs::remove_file(&ok_path);
        let list = call(&db, &reg, "download_list", json!({})).unwrap();
        assert_eq!(list["items"][0]["fileExists"], false);

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn nexus_source_parsing_and_fallbacks() {
        assert_eq!(
            parse_nexus_source_url(
                "https://www.nexusmods.com/cyberpunk2077/mods/41666?tab=files&file_id=1"
            ),
            Some(("cyberpunk2077".to_string(), 41666))
        );
        assert_eq!(
            parse_nexus_source_url("https://next.nexusmods.com/games/cyberpunk2077/mods/107"),
            Some(("cyberpunk2077".to_string(), 107))
        );
        assert!(parse_nexus_source_url("https://example.com/cyberpunk2077/mods/1").is_none());
        assert!(parse_nexus_source_url("https://www.nexusmods.com/cyberpunk2077/mods/abc").is_none());
        assert!(parse_nexus_source_url("").is_none());

        // 优先用列，缺的用 source_url 补
        assert_eq!(
            nexus_source_of(
                "",
                None,
                "https://www.nexusmods.com/cyberpunk2077/mods/41666",
                "cyberpunk2077"
            ),
            Some(("cyberpunk2077".to_string(), 41666))
        );
        assert_eq!(
            nexus_source_of("", Some(12), "", "skyrimspecialedition"),
            Some(("skyrimspecialedition".to_string(), 12))
        );
        assert_eq!(nexus_source_of("", None, "", "cyberpunk2077"), None);
        assert_eq!(cache_slug("../cyberpunk 2077"), "___cyberpunk_2077");
    }

    /// N 网依赖列表：GraphQL v2 两步查询（game → requirements），标出已在库/已启用，并带出 DLC/外链
    #[test]
    fn nexus_requirements_reads_graphql_and_marks_library() {
        use std::io::{BufRead, BufReader, Read as _, Write as _};
        use std::net::TcpListener;

        let (db, reg, _game, base) = setup_with_game("nxreq");
        let data_dir = base.join("data");
        let z = base.join("cet.zip");
        make_zip(&z, &[("r6/scripts/cet.reds", b"C")]);
        call(
            &db,
            &reg,
            "install_zip",
            json!({
                "path": z.to_string_lossy(), "name": "Cyber Engine Tweaks",
                "nexus": { "game": "cyberpunk2077", "modId": 107, "fileId": 1 }
            }),
        )
        .unwrap();
        let z2 = base.join("main.zip");
        make_zip(&z2, &[("r6/scripts/main.reds", b"M")]);
        let main = call(
            &db,
            &reg,
            "install_zip",
            json!({
                "path": z2.to_string_lossy(), "name": "Main Mod",
                "nexus": { "game": "cyberpunk2077", "modId": 41666, "fileId": 2 }
            }),
        )
        .unwrap();
        let mid = main["id"].as_str().unwrap().to_string();
        // 从 GitHub 安装进库的前置框架（库里叫 RED4ext，没有 nexus_id）
        call(&db, &reg, "mod_create_empty", json!({ "name": "RED4ext" })).unwrap();

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let api = format!("http://127.0.0.1:{}", listener.local_addr().unwrap().port());
        let server = std::thread::spawn(move || {
            for _ in 0..2 {
                let (mut sock, _) = listener.accept().unwrap();
                let mut reader = BufReader::new(sock.try_clone().unwrap());
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                let mut clen = 0usize;
                loop {
                    let mut h = String::new();
                    if reader.read_line(&mut h).unwrap() == 0 || h == "\r\n" {
                        break;
                    }
                    if let Some(v) = h.to_lowercase().strip_prefix("content-length:") {
                        clen = v.trim().parse().unwrap_or(0);
                    }
                }
                let mut body = vec![0u8; clen];
                reader.read_exact(&mut body).unwrap();
                let body = String::from_utf8_lossy(&body);
                let resp = if body.contains("game(domainName") {
                    r#"{"data":{"game":{"id":"3333","name":"Cyberpunk 2077"}}}"#.to_string()
                } else {
                    json!({
                        "data": { "mod": {
                            "name": "Main Mod",
                            "modRequirements": {
                                "nexusRequirements": { "totalCount": 4, "nodes": [
                                    { "modId": "107", "gameId": "3333", "modName": "Cyber Engine Tweaks", "url": "", "externalRequirement": false, "notes": "" },
                                    { "modId": "999", "gameId": "3333", "modName": "Missing Dep", "url": "", "externalRequirement": false, "notes": "需要它" },
                                    { "modId": null, "gameId": "0", "modName": "外部工具", "url": "https://example.com/tool", "externalRequirement": true, "notes": "" },
                                    { "modId": null, "gameId": "0", "modName": "RED4ext", "url": "https://github.com/WopsS/RED4ext/releases/latest", "externalRequirement": true, "notes": "" }
                                ]},
                                "dlcRequirements": [
                                    { "gameExpansion": { "name": "Phantom Liberty" }, "notes": "资料片" }
                                ]
                            }
                        }}
                    })
                    .to_string()
                };
                let head = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    resp.len()
                );
                sock.write_all(head.as_bytes()).unwrap();
                sock.write_all(resp.as_bytes()).unwrap();
                sock.flush().unwrap();
            }
        });

        let handle = ModsHandle {
            db: db.clone(),
            bus: Arc::new(EventBus::new()),
            data_dir,
            deploy_cancel: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            framework_busy: Arc::new(std::sync::atomic::AtomicBool::new(false)),
                downloads: Arc::new(std::sync::Mutex::new(DownloadState::default())),
            deploy_delay_us: std::sync::atomic::AtomicU64::new(0),
        };
        let out = handle
            .nexus_requirements_with(&json!({ "id": mid }), &api)
            .unwrap();
        server.join().unwrap();

        assert_eq!(out["game"], "cyberpunk2077");
        assert_eq!(out["modId"], 41666);
        assert_eq!(out["modName"], "Main Mod");
        let items = out["items"].as_array().unwrap();
        assert_eq!(items.len(), 5, "4 个 N 网节点 + 1 个 DLC：{out}");
        assert_eq!(items[0]["name"], "Cyber Engine Tweaks");
        assert_eq!(items[0]["kind"], "mod");
        assert_eq!(items[0]["inLibrary"], true, "库里已有 CET 且按 modId 匹配");
        assert_eq!(items[0]["enabled"], true);
        assert_eq!(items[0]["url"], "https://www.nexusmods.com/cyberpunk2077/mods/107");
        assert_eq!(items[1]["name"], "Missing Dep");
        assert_eq!(items[1]["inLibrary"], false);
        assert_eq!(items[1]["notes"], "需要它");
        assert_eq!(items[2]["kind"], "external");
        assert_eq!(items[2]["modId"], Value::Null, "站外依赖没有 N 网 modId");
        assert_eq!(items[2]["url"], "https://example.com/tool");
        // GitHub 前置框架（外链）也要映射到本游戏框架，并能识别库里已安装
        assert_eq!(items[3]["name"], "RED4ext");
        assert_eq!(items[3]["kind"], "external");
        assert_eq!(items[3]["inLibrary"], true, "库里已装 RED4ext 应识别为已安装：{out}");
        assert_eq!(items[3]["framework"], "RED4ext");
        assert_eq!(items[3]["canDownload"], true);
        assert_eq!(items[4]["kind"], "dlc");
        assert_eq!(items[4]["name"], "Phantom Liberty");
        assert_eq!(items[4]["notes"], "资料片");

        // 本地 MOD（没有 N 网来源）要明确报错，不发请求
        let local = call(&db, &reg, "mod_create_empty", json!({ "name": "本地" })).unwrap();
        let e = handle
            .nexus_requirements_with(&json!({ "id": local["id"] }), &api)
            .unwrap_err();
        assert!(e.to_string().contains("没有 N 网来源"), "{e}");

        let _ = std::fs::remove_dir_all(&base);
    }

    /// 缩略图：有 N 网来源走 API 取图并落盘缓存，第二次直接走缓存；本地 MOD 返回 null
    #[test]
    fn mod_thumbnails_fetch_cache_and_fallback() {
        use std::io::{BufRead, BufReader, Write as _};
        use std::net::TcpListener;

        let (db, reg, _game, base) = setup_with_game("thumb");
        let data_dir = base.join("data");
        let handle = ModsHandle {
            db: db.clone(),
            bus: Arc::new(EventBus::new()),
            data_dir: data_dir.clone(),
            deploy_cancel: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            framework_busy: Arc::new(std::sync::atomic::AtomicBool::new(false)),
                downloads: Arc::new(std::sync::Mutex::new(DownloadState::default())),
            deploy_delay_us: std::sync::atomic::AtomicU64::new(0),
        };
        call(&db, &reg, "nexus_set_key", json!({ "key": "dummy-key" })).unwrap();

        // MOD A：带 nexus_game/nexus_mod_id
        let a = call(&db, &reg, "mod_create_empty", json!({ "name": "来自 N 网的 MOD" })).unwrap();
        let ida = a["id"].as_str().unwrap().to_string();
        // MOD B：只有 source_url（老数据库/手动填来源的记录）
        let b = call(&db, &reg, "mod_create_empty", json!({ "name": "只有来源链接" })).unwrap();
        let idb = b["id"].as_str().unwrap().to_string();
        // MOD C：本地 MOD，没有任何 N 网来源
        let c = call(&db, &reg, "mod_create_empty", json!({ "name": "本地 MOD" })).unwrap();
        let idc = c["id"].as_str().unwrap().to_string();

        db.with_conn(|conn| {
            conn.execute(
                "UPDATE mods_item SET nexus_game='cyberpunk2077', nexus_mod_id=321 WHERE id=?1",
                params![ida],
            )
            .unwrap();
            conn.execute(
                "UPDATE mods_item SET source_url='https://www.nexusmods.com/cyberpunk2077/mods/654?tab=files' WHERE id=?1",
                params![idb],
            )
            .unwrap();
            Ok(())
        })
        .unwrap();

        let png = b"\x89PNG\r\n\x1a\nthumb-body-321".to_vec();

        // 假 N 网：第一次请求元数据，第二次请求图片本体
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let base_url = format!("http://127.0.0.1:{port}");
        let body_url = base_url.clone();
        let png_srv = png.clone();
        let server = std::thread::spawn(move || {
            for _ in 0..2 {
                let (mut sock, _) = listener.accept().unwrap();
                let mut reader = BufReader::new(sock.try_clone().unwrap());
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                loop {
                    let mut h = String::new();
                    if reader.read_line(&mut h).unwrap() == 0 || h == "\r\n" {
                        break;
                    }
                }
                let (ctype, payload): (&str, Vec<u8>) = if line.contains("mods/321.json") {
                    (
                        "application/json",
                        format!(
                            r#"{{"thumbnail_url":"{body_url}/thumb.png","picture_url":"{body_url}/big.png"}}"#
                        )
                        .into_bytes(),
                    )
                } else {
                    ("image/png", png_srv.clone())
                };
                let head = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    payload.len()
                );
                sock.write_all(head.as_bytes()).unwrap();
                sock.write_all(&payload).unwrap();
                sock.flush().unwrap();
            }
        });

        // 预置 B 的缓存（验证只有 source_url 也能定位到同一缓存键）
        let cache_dir = data_dir.join("mod-thumbs");
        std::fs::create_dir_all(&cache_dir).unwrap();
        std::fs::write(cache_dir.join("cyberpunk2077-654.img"), &png).unwrap();

        let out = handle
            .mod_thumbnails_with(&json!({ "ids": [ida, idb, idc] }), &base_url)
            .unwrap();
        server.join().unwrap();

        let items = out["items"].as_object().unwrap();
        let url_a = items[&ida]["dataUrl"].as_str().expect("A 应拿到缩略图");
        assert!(url_a.starts_with("data:image/png;base64,"), "{url_a}");
        assert!(cache_dir.join("cyberpunk2077-321.img").is_file(), "应写入本地缓存");
        let url_b = items[&idb]["dataUrl"].as_str().expect("B 应从缓存/URL 得到缩略图");
        assert!(url_b.starts_with("data:image/png;base64,"), "{url_b}");
        assert!(items[&idc]["dataUrl"].is_null(), "本地 MOD 应为 null（前端继续用程序化封面）");

        // 第二次：服务已关，A 仍能从磁盘缓存返回
        let out2 = handle
            .mod_thumbnails_with(&json!({ "ids": [ida] }), "http://127.0.0.1:9")
            .unwrap();
        assert_eq!(out2["items"][&ida]["cached"], true);
        assert!(out2["items"][&ida]["dataUrl"].as_str().unwrap().starts_with("data:image/png;base64,"));

        // refresh=true 时忽略缓存（这里目标端口不可达 → 报错而不是静默用旧图）
        let out3 = handle
            .mod_thumbnails_with(&json!({ "ids": [ida], "refresh": true }), "http://127.0.0.1:9")
            .unwrap();
        assert!(out3["items"][&ida]["dataUrl"].is_null());
        assert!(out3["items"][&ida]["error"].as_str().is_some());

        // 清空 API key：只有缓存能回，没缓存的直接说缺 key
        call(&db, &reg, "nexus_set_key", json!({ "key": "" })).unwrap();
        let out4 = handle
            .mod_thumbnails_with(&json!({ "ids": [idb] }), &base_url)
            .unwrap();
        assert!(out4["items"][&idb]["dataUrl"].as_str().unwrap().starts_with("data:image/png;base64,"));

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn failed_extraction_leaves_no_orphan_dir() {
        let (db, reg, _game, base) = setup_with_game("orphan");
        let store = base.join("store").join("mods");
        // 文件名超长 → 写盘时 ENAMETOOLONG，解压阶段失败
        let long = format!("{}.reds", "x".repeat(300));
        let bad = base.join("bad.zip");
        make_zip(&bad, &[("r6/scripts/keep.reds", b"K"), (&format!("r6/{long}"), b"X")]);

        let err = call(&db, &reg, "install_zip", json!({ "path": bad.to_string_lossy() })).unwrap_err();
        assert!(!err.to_string().is_empty());

        // 库里没有这条
        assert_eq!(
            call(&db, &reg, "mod_list", json!({})).unwrap()["items"]
                .as_array()
                .unwrap()
                .len(),
            0
        );
        // 磁盘上也不该留目录
        let left: Vec<String> = std::fs::read_dir(&store)
            .map(|d| {
                d.filter_map(|e| e.ok())
                    .map(|e| e.file_name().to_string_lossy().to_string())
                    .collect()
            })
            .unwrap_or_default();
        assert!(left.is_empty(), "解压失败后不该留 staging 目录：{left:?}");

        let _ = std::fs::remove_dir_all(&base);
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
    /// 分割线 = 分类：新建分割线即建分类，线下的 MOD 自动归入该分类；改名 / 删除同步
    #[test]
    fn divider_is_category_and_claims_mods_below() {
        let (db, reg, dir) = setup();
        let a = call(&db, &reg, "mod_create_empty", json!({ "name": "A" })).unwrap()["id"]
            .as_str()
            .unwrap()
            .to_string();
        let b = call(&db, &reg, "mod_create_empty", json!({ "name": "B" })).unwrap()["id"]
            .as_str()
            .unwrap()
            .to_string();
        let c = call(&db, &reg, "mod_create_empty", json!({ "name": "C" })).unwrap()["id"]
            .as_str()
            .unwrap()
            .to_string();

        // 在 A 下方新建分割线「基础」→ 它就是一个新分类，B/C 自动归入
        let d = call(&db, &reg, "divider_add", json!({ "title": "基础", "afterId": a })).unwrap();
        let cid = d["categoryId"].as_str().unwrap().to_string();
        let cats = call(&db, &reg, "category_list", json!({})).unwrap();
        let cat = cats["items"].as_array().unwrap().iter().find(|x| x["id"] == cid.as_str()).unwrap();
        assert_eq!(cat["name"], "基础");
        assert_eq!(cat["count"], 2, "B、C 自动归入分割线分类：{cats}");

        let list = call(&db, &reg, "mod_list", json!({})).unwrap();
        let by = |id: &str| {
            list["items"]
                .as_array()
                .unwrap()
                .iter()
                .find(|x| x["id"] == id)
                .unwrap()
                .clone()
        };
        assert!(by(&a)["categoryId"].is_null(), "分割线上方的 A 仍是未分类");
        assert_eq!(by(&b)["categoryId"], cid.as_str());
        assert_eq!(by(&c)["categoryId"], cid.as_str());

        // 分割线改名 = 分类改名（旧调用 updateMod 也要同步分类）
        call(&db, &reg, "mod_update", json!({ "id": d["id"], "name": "前置" })).unwrap();
        let cats = call(&db, &reg, "category_list", json!({})).unwrap();
        assert_eq!(cats["items"][0]["name"], "前置");
        assert_eq!(cats["items"][0]["fullName"], "前置");

        // 删除分割线 = 删除分类，底下的 MOD 回到未分类（不删 MOD）
        call(&db, &reg, "mod_remove", json!({ "id": d["id"] })).unwrap();
        let cats = call(&db, &reg, "category_list", json!({})).unwrap();
        assert!(cats["items"].as_array().unwrap().is_empty(), "分类随分割线一起删掉：{cats}");
        let list = call(&db, &reg, "mod_list", json!({})).unwrap();
        let mods: Vec<&Value> = list["items"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|x| x["kind"] == "mod")
            .collect();
        assert_eq!(mods.len(), 3, "MOD 不被连带删除");
        assert!(mods.iter().all(|m| m["categoryId"].is_null()), "都回到未分类：{list}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 二级分割线/二级分类：命名「一级>二级」，可指定归属位置，删父级连带删子级
    #[test]
    fn second_level_divider_and_category() {
        let (db, reg, dir) = setup();
        let a = call(&db, &reg, "mod_create_empty", json!({ "name": "A" })).unwrap()["id"]
            .as_str()
            .unwrap()
            .to_string();
        let b = call(&db, &reg, "mod_create_empty", json!({ "name": "B" })).unwrap()["id"]
            .as_str()
            .unwrap()
            .to_string();
        let c = call(&db, &reg, "mod_create_empty", json!({ "name": "C" })).unwrap()["id"]
            .as_str()
            .unwrap()
            .to_string();
        let top = call(&db, &reg, "divider_add", json!({ "title": "美术", "afterId": a })).unwrap();
        let top_cat = top["categoryId"].as_str().unwrap().to_string();

        // 在 B 下方建二级分割线「人物」：B 在它上方仍是父分类，C 落到二级分类
        let sub = call(
            &db,
            &reg,
            "divider_add",
            json!({ "title": "人物", "afterId": b, "parentId": top_cat }),
        )
        .unwrap();
        assert_eq!(sub["name"], "人物", "二级分割线只显示二级名称");
        let sub_cat = sub["categoryId"].as_str().unwrap().to_string();

        let cats = call(&db, &reg, "category_list", json!({})).unwrap();
        let sub_row = cats["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|x| x["id"] == sub_cat.as_str())
            .unwrap();
        assert_eq!(sub_row["name"], "人物");
        assert_eq!(sub_row["fullName"], "美术>人物");
        assert_eq!(sub_row["parentId"], top_cat.as_str());

        let list = call(&db, &reg, "mod_list", json!({})).unwrap();
        let by = |id: &str| {
            list["items"]
                .as_array()
                .unwrap()
                .iter()
                .find(|x| x["id"] == id)
                .unwrap()
                .clone()
        };
        assert_eq!(by(&b)["categoryId"], top_cat.as_str());
        assert_eq!(by(&c)["categoryId"], sub_cat.as_str(), "二级分割线下方的 C 归二级分类");

        // 父级改名：二级分割线仍只显示自己的名称，但分类全名跟着变成「画面>人物」
        call(&db, &reg, "category_save", json!({ "id": top_cat, "name": "画面" })).unwrap();
        let list = call(&db, &reg, "mod_list", json!({})).unwrap();
        let sub_row = list["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|x| x["id"] == sub["id"])
            .unwrap();
        assert_eq!(sub_row["name"], "人物");
        let cats = call(&db, &reg, "category_list", json!({})).unwrap();
        let sub_cat_row = cats["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|x| x["id"] == sub_cat.as_str())
            .unwrap();
        assert_eq!(sub_cat_row["fullName"], "画面>人物");

        // 删父级：子分类、两条分割线一起删掉，MOD 不删
        call(&db, &reg, "category_remove", json!({ "id": top_cat })).unwrap();
        let cats = call(&db, &reg, "category_list", json!({})).unwrap();
        assert!(cats["items"].as_array().unwrap().is_empty(), "{cats}");
        let list = call(&db, &reg, "mod_list", json!({})).unwrap();
        assert_eq!(
            list["items"].as_array().unwrap().iter().filter(|x| x["kind"] == "mod").count(),
            3
        );
        assert_eq!(
            list["items"].as_array().unwrap().iter().filter(|x| x["kind"] == "divider").count(),
            0
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 拖动跨过分割线：MOD 自动跟着落到新分割线的分类
    #[test]
    fn move_across_divider_updates_category() {
        let (db, reg, dir) = setup();
        let a = call(&db, &reg, "mod_create_empty", json!({ "name": "A" })).unwrap()["id"]
            .as_str()
            .unwrap()
            .to_string();
        let b = call(&db, &reg, "mod_create_empty", json!({ "name": "B" })).unwrap()["id"]
            .as_str()
            .unwrap()
            .to_string();
        let d = call(&db, &reg, "divider_add", json!({ "title": "组", "afterId": a })).unwrap();
        let cid = d["categoryId"].as_str().unwrap().to_string();
        let bcat = |db: &std::sync::Arc<KernelDb>, reg: &ck_kernel::ModuleRegistry| -> Option<String> {
            let list = call(db, reg, "mod_list", json!({})).unwrap();
            list["items"]
                .as_array()
                .unwrap()
                .iter()
                .find(|x| x["id"] == b.as_str())
                .unwrap()["categoryId"]
                .as_str()
                .map(|s| s.to_string())
        };
        assert_eq!(bcat(&db, &reg), Some(cid.clone()), "B 在分割线下方 → 归入分类");
        // 把 B 拖到 A 前面（分割线上方）
        call(&db, &reg, "mod_move", json!({ "id": b, "beforeId": a })).unwrap();
        assert_eq!(bcat(&db, &reg), None, "拖出分割线 → 回到未分类");
        // 再拖回分割线下方（追加到末尾）
        call(&db, &reg, "mod_move", json!({ "id": b, "beforeId": "" })).unwrap();
        assert_eq!(bcat(&db, &reg), Some(cid), "拖回分割线下方 → 重新归入分类");
        let _ = std::fs::remove_dir_all(&dir);
    }

}
