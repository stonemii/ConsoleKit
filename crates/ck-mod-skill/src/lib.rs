//! 技能域后端（M3）：SkillHub 语义的 Rust 重写。
//! 技能实体以磁盘目录为准（SKILL.md + 附件），DB 只存索引（含选举用元数据）。
//! 覆盖写盘前自动整目录备份；卸载进回收站可还原；扫描/同步走 TaskCenter 逐项进度。

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::Serialize;

use ck_kernel::{CommandEntry, DomainId, DomainModule, DomainStats, EventBus, KernelDb, KernelError};

const MAX_FILE_BYTES: u64 = 512 * 1024;
const MAX_DEPTH: usize = 4;
const META_FILES: [&str; 3] = ["_skillhub_meta.json", "_user_meta.json", "_meta.json"];

#[derive(Clone)]
struct SkillHandle {
    db: Arc<KernelDb>,
    bus: Arc<EventBus>,
    data_dir: Arc<Path>,
}

pub struct SkillModule {
    handle: SkillHandle,
    tasks: Arc<ck_kernel::TaskCenter>,
}

fn now_millis() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn home_dir() -> Option<PathBuf> {
    std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from)
}

/// 只允许相对、无穿越的文件名（SkillHub 同款守卫）
fn is_safe_relative(name: &str) -> bool {
    if name.is_empty() || name.len() > 200 {
        return false;
    }
    if name.starts_with('/') || name.starts_with('\\') || name.contains("..") {
        return false;
    }
    if name.len() > 1 && name.as_bytes()[1] == b':' {
        return false;
    }
    true
}

/// 系统垃圾文件：删目录时不算「内容」，也不该因为它们挡住清理
fn is_junk_file(name: &str) -> bool {
    matches!(name, ".DS_Store" | "Thumbs.db" | "desktop.ini")
}

/// 递归统计一个目录下的文件数（子目录只是容器，本身不计）
fn count_files_recursive(dir: &Path) -> usize {
    let mut n = 0usize;
    let Ok(rd) = std::fs::read_dir(dir) else { return n };
    for item in rd.flatten() {
        let name = item.file_name().to_string_lossy().to_string();
        if is_junk_file(&name) {
            continue;
        }
        match item.file_type() {
            Ok(t) if t.is_dir() => n += count_files_recursive(&item.path()),
            Ok(_) => n += 1,
            Err(_) => {}
        }
    }
    n
}

fn copy_dir(from: &Path, to: &Path) -> Result<(), String> {
    std::fs::create_dir_all(to).map_err(|e| e.to_string())?;
    for entry in std::fs::read_dir(from).map_err(|e| e.to_string())? {
        let entry = entry.map_err(|e| e.to_string())?;
        let path = entry.path();
        let dest = to.join(entry.file_name());
        if path.is_dir() {
            copy_dir(&path, &dest)?;
        } else {
            std::fs::copy(&path, &dest).map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}

fn dir_size(path: &Path) -> u64 {
    let mut total = 0u64;
    if let Ok(entries) = std::fs::read_dir(path) {
        for entry in entries.flatten() {
            let p = entry.path();
            if p.is_dir() {
                total += dir_size(&p);
            } else if let Ok(m) = entry.metadata() {
                total += m.len();
            }
        }
    }
    total
}

/// 宽松 JSON（去尾随逗号，按 char 处理保护 UTF-8 中文）——SkillHub 同款
fn parse_loose_json(text: &str) -> Option<serde_json::Value> {
    if let Ok(v) = serde_json::from_str::<serde_json::Value>(text) {
        return Some(v);
    }
    let cleaned: String = {
        let src = text.trim_start_matches('\u{feff}');
        let chars: Vec<char> = src.chars().collect();
        let mut out = String::with_capacity(src.len());
        let mut i = 0;
        while i < chars.len() {
            let ch = chars[i];
            if ch == ',' {
                let mut j = i + 1;
                while j < chars.len() && chars[j].is_whitespace() {
                    j += 1;
                }
                if j < chars.len() && (chars[j] == ']' || chars[j] == '}') {
                    i += 1;
                    continue;
                }
            }
            out.push(ch);
            i += 1;
        }
        out
    };
    serde_json::from_str::<serde_json::Value>(&cleaned).ok()
}

/// SKILL.md frontmatter：只取 name / description（显示名的兜底链）
fn parse_frontmatter(content: &str) -> (Option<String>, Option<String>, Option<String>) {
    let mut name = None;
    let mut desc = None;
    let mut display = None;
    let mut inside = false;
    for (index, line) in content.lines().enumerate() {
        let trimmed = line.trim();
        if index == 0 && trimmed == "---" {
            inside = true;
            continue;
        }
        if inside && trimmed == "---" {
            break;
        }
        if !inside {
            if index > 0 && !trimmed.is_empty() && !trimmed.starts_with('#') {
                break;
            }
            continue;
        }
        // display_name 先判：name: 是它的前缀，顺序反了会永远取不到
        if let Some(v) = trimmed.strip_prefix("display_name:") {
            display = Some(v.trim().trim_matches(['"', '\'']).to_string());
        } else if let Some(v) = trimmed.strip_prefix("name:") {
            name = Some(v.trim().trim_matches(['"', '\'']).to_string());
        } else if let Some(v) = trimmed.strip_prefix("description:") {
            desc = Some(v.trim().trim_matches(['"', '\'']).to_string());
        }
    }
    (name, desc, display)
}

/// 三个可管理的 SKILL.md 头部声明字段（顺序即写入顺序）
const FM_KEYS: [&str; 3] = ["name", "display_name", "description"];

fn fm_key_index(line: &str) -> Option<usize> {
    let t = line.trim_start();
    // display_name 先判：虽然 `name:` 不会误匹配 `display_name:`，保持与 parse_frontmatter 同序更稳
    if t.starts_with("display_name:") {
        Some(1)
    } else if t.starts_with("name:") {
        Some(0)
    } else if t.starts_with("description:") {
        Some(2)
    } else {
        None
    }
}

/// 写 YAML 标量的安全形式：值里有 `: ` / ` #` 或首字符是 YAML 指示符时加双引号，避免撑断头部
fn fmt_fm_value(raw: &str) -> String {
    let s = raw.replace(['\r', '\n'], " ");
    let s = s.trim();
    let first = s.chars().next().unwrap_or(' ');
    let risky = matches!(
        first,
        '-' | '?' | ':' | ',' | '[' | ']' | '{' | '}' | '#' | '&' | '*' | '!' | '|' | '>'
            | '\'' | '"' | '%' | '@' | '`'
    ) || s.contains(": ")
        || s.contains(" #")
        || s.contains('\t')
        || s.ends_with(':');
    if risky {
        format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""))
    } else {
        s.to_string()
    }
}

/// 改 SKILL.md 的头部声明（frontmatter）：
/// - `None` = 这个字段不动（保持原样，包括原来的行）；`Some("")` = 删除该字段；`Some(v)` = 写入
/// - 其它字段（version / license / 自定义）与正文原样保留
/// - 原来没有 frontmatter 就在最前面新建一段
fn apply_frontmatter_fields(
    content: &str,
    name: Option<&str>,
    display: Option<&str>,
    desc: Option<&str>,
) -> String {
    let content = content.strip_prefix('\u{feff}').unwrap_or(content);
    let normalized = content.replace("\r\n", "\n");
    let lines: Vec<&str> = normalized.split('\n').collect();
    let repl: [Option<&str>; 3] = [name, display, desc];

    let close_idx = if lines.first().map(|l| l.trim() == "---").unwrap_or(false) {
        lines
            .iter()
            .enumerate()
            .skip(1)
            .find(|(_, l)| l.trim() == "---")
            .map(|(i, _)| i)
    } else {
        None
    };

    let mut out: Vec<String> = Vec::new();
    match close_idx {
        Some(ci) => {
            let mut seen = [false; 3];
            let mut fm: Vec<String> = Vec::new();
            for line in &lines[1..ci] {
                if let Some(ki) = fm_key_index(line) {
                    match repl[ki] {
                        None => fm.push(line.to_string()),
                        Some(v) => {
                            if !seen[ki] {
                                seen[ki] = true;
                                if !v.is_empty() {
                                    fm.push(format!("{}: {}", FM_KEYS[ki], fmt_fm_value(v)));
                                }
                            }
                        }
                    }
                } else {
                    fm.push(line.to_string());
                }
            }
            for (ki, v) in repl.iter().enumerate() {
                if let Some(v) = v {
                    if !seen[ki] && !v.is_empty() {
                        fm.push(format!("{}: {}", FM_KEYS[ki], fmt_fm_value(v)));
                    }
                }
            }
            out.push("---".to_string());
            out.extend(fm);
            out.push("---".to_string());
            if ci + 1 < lines.len() {
                out.extend(lines[ci + 1..].iter().map(|s| s.to_string()));
            }
        }
        None => {
            let mut fm: Vec<String> = Vec::new();
            for (ki, v) in repl.iter().enumerate() {
                if let Some(v) = v {
                    if !v.is_empty() {
                        fm.push(format!("{}: {}", FM_KEYS[ki], fmt_fm_value(v)));
                    }
                }
            }
            out.push("---".to_string());
            out.extend(fm);
            out.push("---".to_string());
            if !normalized.is_empty() {
                out.push(String::new());
                out.extend(lines.iter().map(|s| s.to_string()));
            }
        }
    }
    let mut res = out.join("\n");
    if !res.ends_with('\n') {
        res.push('\n');
    }
    res
}

fn read_meta(dir: &Path) -> Option<(String, serde_json::Value)> {
    for file in META_FILES {
        let path = dir.join(file);
        if !path.is_file() {
            continue;
        }
        if let Ok(text) = std::fs::read_to_string(&path) {
            if let Some(value) = parse_loose_json(&text) {
                return Some((file.to_string(), value));
            }
        }
    }
    None
}


/// 从技能的 *_meta.json 里取分类：`category` / `categories[0]` / `tags[0]` 三种写法都认。
/// 技能包自带的分类比"未分类"有用得多，所以列表里未分类的条目用它兜底。
fn meta_category(dir: &Path) -> Option<String> {
    let (_, value) = read_meta(dir)?;
    let pick = |v: &serde_json::Value| -> Option<String> {
        let s = v.as_str()?.trim();
        (!s.is_empty()).then(|| s.to_string())
    };
    if let Some(c) = value.get("category").and_then(pick) {
        return Some(c);
    }
    for key in ["categories", "tags"] {
        if let Some(arr) = value.get(key).and_then(|v| v.as_array()) {
            for item in arr {
                if let Some(c) = pick(item) {
                    return Some(c);
                }
            }
        }
    }
    None
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct ScannedSkill {
    name: String,
    display_name: Option<String>,
    description: String,
    dir: String,
    content: String,
    files: Vec<SkillFile>,
    dirs: Vec<String>,
    updated_at: i64,
    meta_file: Option<String>,
    meta: Option<serde_json::Value>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct SkillFile {
    name: String,
    size: i64,
    content: String,
    /// text（可编辑） / image（可预览） / binary（只能外部打开）
    kind: String,
}

/// 递归收集某个技能目录的文件（≤512KB 的文本）与子目录。
///
/// 文件的 `name` 是**相对技能根的路径**（如 `references/notes.md`），
/// 这样编辑器左侧能按层级画目录树，`save_file` / `file_delete` 也能直接复用。
/// 目录单独收集（含空目录），否则刚新建、还没放文件的文件夹在界面上会凭空消失。
fn collect_files(dir: &Path) -> (Vec<SkillFile>, Vec<String>) {
    let mut files = Vec::new();
    let mut dirs = Vec::new();
    collect_tree(dir, dir, 0, &mut files, &mut dirs);
    files.sort_by_key(|a| a.name.to_lowercase());
    dirs.sort_by_key(|a| a.to_lowercase());
    (files, dirs)
}

/// 文件类型判定：图片可预览、文本可编辑、其余只能外部打开
fn file_kind(name: &str, bytes: &[u8]) -> &'static str {
    let ext = name.rsplit('.').next().unwrap_or("").to_lowercase();
    const IMAGE: &[&str] = &["png", "jpg", "jpeg", "gif", "webp", "bmp", "ico", "svg"];
    if IMAGE.contains(&ext.as_str()) {
        return "image";
    }
    if !bytes.contains(&0u8) && std::str::from_utf8(bytes).is_ok() {
        return "text";
    }
    "binary"
}

/// 递归上限：技能目录一般 1–3 层，超过 6 层的多是自己塞了构建产物
const MAX_TREE_DEPTH: usize = 6;
/// 文件数上限：防止把 node_modules 之类整个吞进来（前端一次渲染上千行也没意义）
const MAX_TREE_FILES: usize = 400;
/// 不进入的目录名（构建/依赖产物，不是技能内容）
const SKIP_DIRS: &[&str] = &["node_modules", "target", "__pycache__", ".venv", "venv", "dist", "build"];

fn collect_tree(
    base: &Path,
    dir: &Path,
    depth: usize,
    files: &mut Vec<SkillFile>,
    dirs: &mut Vec<String>,
) {
    if depth > MAX_TREE_DEPTH || files.len() >= MAX_TREE_FILES {
        return;
    }
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    for item in rd.flatten() {
        if files.len() >= MAX_TREE_FILES {
            return;
        }
        let p = item.path();
        let fname = item.file_name().to_string_lossy().to_string();
        // 跳过隐藏文件；跳过依赖 / 构建产物目录
        if fname.starts_with('.') {
            continue;
        }
        let rel = p
            .strip_prefix(base)
            .unwrap_or(&p)
            .to_string_lossy()
            .replace('\\', "/");
        if p.is_dir() {
            if SKIP_DIRS.contains(&fname.as_str()) {
                continue;
            }
            dirs.push(rel);
            collect_tree(base, &p, depth + 1, files, dirs);
        } else {
            let size = std::fs::metadata(&p).map(|m| m.len()).unwrap_or(0);
            if size > MAX_FILE_BYTES {
                continue;
            }
            let bytes = std::fs::read(&p).unwrap_or_default();
            let kind = file_kind(&fname, &bytes);
            // 只有文本才把内容塞进列表里（图片/二进制走按需读取，别把载荷撑爆）
            let content = if kind == "text" {
                String::from_utf8_lossy(&bytes).to_string()
            } else {
                String::new()
            };
            files.push(SkillFile { name: rel, size: size as i64, content, kind: kind.to_string() });
        }
    }
}

/// 扫描一个根目录（限深 4，找 SKILL.md）
fn scan_root(root: &Path) -> Vec<ScannedSkill> {
    let mut out = Vec::new();
    walk(root, root, MAX_DEPTH, &mut out);
    out
}

fn walk(base: &Path, dir: &Path, depth: usize, out: &mut Vec<ScannedSkill>) {
    if depth == 0 {
        return;
    }
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    for entry in rd.flatten() {
        let p = entry.path();
        if p.is_dir() {
            walk(base, &p, depth - 1, out);
        } else if entry.file_name().eq_ignore_ascii_case("SKILL.md") {
            if std::fs::metadata(&p).map(|m| m.len()).unwrap_or(0) > MAX_FILE_BYTES {
                continue;
            }
            let Ok(content) = std::fs::read_to_string(&p) else { continue };
            let dir = p.parent().unwrap_or(base).to_path_buf();
            let (fm_name, fm_desc, fm_display) = parse_frontmatter(&content);
            let folder = dir.file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
            let name = fm_name.clone().unwrap_or_else(|| folder.clone());
            let (files, dirs) = collect_files(&dir);
            let (meta_file, meta) = match read_meta(&dir) {
                Some((f, v)) => (Some(f), Some(v)),
                None => (None, None),
            };
            let updated_at = std::fs::metadata(&p)
                .and_then(|m| m.modified())
                .ok()
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map(|d| d.as_millis() as i64)
                .unwrap_or(0);
            out.push(ScannedSkill {
                display_name: fm_display,
                description: fm_desc.unwrap_or_default(),
                name,
                dir: dir.to_string_lossy().to_string(),
                content,
                files,
                dirs,
                updated_at,
                meta_file,
                meta,
            });
        }
    }
}

/// 默认候选根（SkillHub 同款集合）
fn default_roots() -> Vec<PathBuf> {
    let Some(home) = home_dir() else { return Vec::new() };
    [".claude/skills", ".codex/skills", ".workbuddy/skills", ".trae/skills", "Doubao/skills"]
        .iter()
        .map(|rel| home.join(rel))
        .filter(|p| p.is_dir())
        .collect()
}

/// 已知 Agent 技能根目录 → 显示名。默认根的最后一段全是 "skills"，
/// 直接取段名会让所有来源同名——按路径特征映射回 Agent 名（SkillHub AGENT_PATHS 回归）。
fn agent_name_for(root: &str) -> Option<&'static str> {
    let p = root.replace('\\', "/").to_lowercase();
    // 关键词匹配（不要求目录名精确：Trae 有 .trae / Trae / trae-cn 等多种形态）
    const TABLE: [(&str, &str); 5] = [
        ("claude", "Claude"),
        ("codex", "Codex"),
        ("workbuddy", "WorkBuddy"),
        ("trae", "Trae"),
        ("doubao", "豆包"),
    ];
    TABLE.iter().find(|(k, _)| p.contains(k)).map(|(_, n)| *n)
}

fn base_name_of(path: &str) -> String {
    let normalized = path.replace('\\', "/");
    let parts: Vec<&str> = normalized.split('/').filter(|s| !s.is_empty()).collect();
    parts.last().map(|s| s.to_string()).unwrap_or_else(|| "自定义目录".into())
}

/// 技能名 → 目录名：保留字母/数字/中文/`_`，其余（空格、标点、路径分隔符）折成单个 `-`。
/// 中文直接保留（Windows/macOS 目录都支持），不做拼音转换。
fn slugify(name: &str) -> String {
    let mut out = String::new();
    let mut dash = false;
    for ch in name.trim().chars() {
        if ch.is_alphanumeric() || ch == '_' {
            out.push(ch);
            dash = false;
        } else if !dash {
            out.push('-');
            dash = true;
        }
    }
    out.trim_matches('-').to_string()
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct SourceRow {
    id: String,
    name: String,
    path: String,
    color: Option<String>,
    readonly: bool,
    enabled: bool,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct IndexRow {
    id: String,
    name: String,
    source_id: String,
    dir: String,
    description: String,
    version: Option<String>,
    updated_at: i64,
    favorite: bool,
    synced_from: Option<String>,
    category: String,
    display_name: String,
}


const COLORS: [&str; 7] = ["#22867C", "#3E6BD4", "#2C8FD6", "#E05252", "#7A63CF", "#DE8B2E", "#1F9D62"];

impl SkillHandle {
    fn uid(&self) -> String {
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let n = SEQ.fetch_add(1, Ordering::Relaxed);
        format!("sk_{:x}{n}", now_millis())
    }

    fn next_color(&self) -> String {
        let n: i64 = self
            .db
            .with_conn(|conn| {
                conn.query_row("SELECT COUNT(*) FROM skill_sources", [], |r| r.get(0))
                    .map_err(|e| KernelError::Db(e.to_string()))
            })
            .unwrap_or(0);
        COLORS[(n as usize) % COLORS.len()].to_string()
    }

    /// 本地管理的技能根目录：便携数据目录下（`data/skills`），跟整个文件夹一起迁移
    fn local_root(&self) -> PathBuf {
        self.data_dir.join("skills")
    }

    /// 确保「本地技能」来源存在并返回其 id（幂等，id 固定为 `local`）
    fn ensure_local_source(&self) -> Result<String, KernelError> {
        const LOCAL_ID: &str = "local";
        let root = self.local_root();
        std::fs::create_dir_all(&root)
            .map_err(|e| KernelError::Module(format!("创建本地技能目录失败：{e}")))?;
        let path = root.to_string_lossy().to_string();
        self.db.with_conn(|conn| {
            // 已经是「本地」来源且路径没变 → 直接用
            let current: Option<String> = match conn.query_row(
                "SELECT path FROM skill_sources WHERE id=?1",
                [LOCAL_ID],
                |r| r.get::<_, String>(0),
            ) {
                Ok(p) => Some(p),
                Err(rusqlite::Error::QueryReturnedNoRows) => None,
                Err(e) => return Err(KernelError::Db(e.to_string())),
            };
            if current.as_deref() == Some(path.as_str()) {
                return Ok(LOCAL_ID.to_string());
            }
            // 用户可能手工把同一目录加成了别的来源：优先复用它，避免两个来源指向同一路径
            let same_path: Option<String> = match conn.query_row(
                "SELECT id FROM skill_sources WHERE path=?1",
                [&path],
                |r| r.get::<_, String>(0),
            ) {
                Ok(id) => Some(id),
                Err(rusqlite::Error::QueryReturnedNoRows) => None,
                Err(e) => return Err(KernelError::Db(e.to_string())),
            };
            if let Some(id) = same_path {
                return Ok(id);
            }
            let updated = conn
                .execute(
                    "UPDATE skill_sources SET name=?1, path=?2, readonly=0, enabled=1 WHERE id=?3",
                    rusqlite::params!["本地技能", path, LOCAL_ID],
                )
                .map_err(|e| KernelError::Db(e.to_string()))?;
            if updated == 0 {
                conn.execute(
                    "INSERT INTO skill_sources (id, name, path, color, readonly, enabled)
                     VALUES (?1, ?2, ?3, ?4, 0, 1)",
                    rusqlite::params![LOCAL_ID, "本地技能", path, "#5B6B7C"],
                )
                .map_err(|e| KernelError::Db(e.to_string()))?;
            }
            Ok(LOCAL_ID.to_string())
        })
    }

    /// 新建技能：落在「本地技能」来源下（`<data>/skills/<slug>/SKILL.md`），
    /// 建完由用户主动「同步」复制到 Claude / Codex 等来源，本地这份始终是主记录。
    fn create(&self, args: &serde_json::Value) -> Result<serde_json::Value, KernelError> {
        let name = str_arg(args, "name")?.trim().to_string();
        if name.is_empty() {
            return Err(KernelError::Module("技能名不能为空".into()));
        }
        if name.chars().count() > 60 {
            return Err(KernelError::Module("技能名超过 60 字".into()));
        }
        if name.contains(['/', '\\']) {
            return Err(KernelError::Module("技能名不能包含路径分隔符".into()));
        }
        // description 会写进 frontmatter：折成单行，别把 YAML 撑断
        let description = opt_str(args, "description")
            .unwrap_or_default()
            .trim()
            .replace(['\r', '\n'], " ");

        let source_id = self.ensure_local_source()?;

        // 本地已有同名（忽略大小写）就拒绝：聚合是按键名分组的，两个同名会互相打架
        let dup: Option<String> = self.db.with_conn(|conn| {
            match conn.query_row(
                "SELECT id FROM skill_index WHERE source_id=?1 AND name=?2 COLLATE NOCASE",
                rusqlite::params![source_id, name],
                |r| r.get::<_, String>(0),
            ) {
                Ok(id) => Ok(Some(id)),
                Err(rusqlite::Error::QueryReturnedNoRows) => Ok(None),
                Err(e) => Err(KernelError::Db(e.to_string())),
            }
        })?;
        if dup.is_some() {
            return Err(KernelError::Module(format!("本地已有同名技能「{name}」")));
        }

        let root = self.local_root();
        let slug = slugify(&name);
        if slug.is_empty() {
            return Err(KernelError::Module("技能名里没有可用作目录名的字符".into()));
        }
        let mut dir = root.join(&slug);
        let mut seq = 2;
        while dir.exists() {
            if seq > 99 {
                return Err(KernelError::Module("同名目录过多，换个名字".into()));
            }
            dir = root.join(format!("{slug}-{seq}"));
            seq += 1;
        }
        std::fs::create_dir_all(&dir)
            .map_err(|e| KernelError::Module(format!("创建技能目录失败：{e}")))?;

        let body = if description.is_empty() {
            "在这里写这个技能的用途、触发时机与步骤。".to_string()
        } else {
            description.clone()
        };
        let content = format!("---\nname: {name}\ndescription: {description}\n---\n\n# {name}\n\n{body}\n");
        let md = dir.join("SKILL.md");
        std::fs::write(&md, &content)
            .map_err(|e| KernelError::Module(format!("写入 SKILL.md 失败：{e}")))?;

        let id = self.uid();
        let dir_str = dir.to_string_lossy().to_string();
        self.db.with_conn(|conn| {
            conn.execute(
                "INSERT INTO skill_index
                   (id, name, source_id, dir, description, version, updated_at, favorite, synced_from, content, meta, category)
                 VALUES (?1, ?2, ?3, ?4, ?5, NULL, ?6, 0, NULL, ?7, NULL, '未分类')",
                rusqlite::params![id, name, source_id, dir_str, description, now_millis(), content],
            )
            .map_err(|e| KernelError::Db(e.to_string()))
        })?;

        Ok(serde_json::json!({
            "id": id, "name": name, "dir": dir_str, "sourceId": source_id,
        }))
    }

    fn list(&self) -> Result<serde_json::Value, KernelError> {
        // 本地技能来源是常驻的：列来源时顺手确保它在（首次运行就有一个可写的落点）
        let local_source = self.ensure_local_source().ok();
        let sources: Vec<SourceRow> = self.db.with_conn(|conn| {
            let mut stmt = conn
                .prepare("SELECT id, name, path, color, readonly, enabled FROM skill_sources ORDER BY CASE WHEN id='local' THEN 0 ELSE 1 END, name")
                .map_err(|e| KernelError::Db(e.to_string()))?;
            let rows = stmt
                .query_map([], |row| {
                    Ok(SourceRow {
                        id: row.get(0)?,
                        name: row.get(1)?,
                        path: row.get(2)?,
                        color: row.get(3)?,
                        readonly: row.get::<_, i64>(4)? != 0,
                        enabled: row.get::<_, i64>(5)? != 0,
                    })
                })
                .map_err(|e| KernelError::Db(e.to_string()))?;
            rows.collect::<Result<Vec<_>, _>>().map_err(|e| KernelError::Db(e.to_string()))
        })?;
        // 索引不含 content（slim，选举聚合在前端做）
        let skills: Vec<IndexRow> = self.db.with_conn(|conn| {
            let mut stmt = conn
                .prepare(
                    "SELECT id, name, source_id, dir, COALESCE(description,''), version, updated_at, favorite, synced_from, COALESCE(category,'未分类'), COALESCE(display_name,'')
                     FROM skill_index ORDER BY updated_at DESC",
                )
                .map_err(|e| KernelError::Db(e.to_string()))?;
            let rows = stmt
                .query_map([], |row| {
                    Ok(IndexRow {
                        id: row.get(0)?,
                        name: row.get(1)?,
                        source_id: row.get(2)?,
                        dir: row.get(3)?,
                        description: row.get(4)?,
                        version: row.get(5)?,
                        updated_at: row.get(6)?,
                        favorite: row.get::<_, i64>(7)? != 0,
                        synced_from: row.get(8)?,
                        category: row.get(9)?,
                        display_name: row.get(10)?,
                    })
                })
                .map_err(|e| KernelError::Db(e.to_string()))?;
            rows.collect::<Result<Vec<_>, _>>().map_err(|e| KernelError::Db(e.to_string()))
        })?;
        // 未分类的技能：用 *_meta.json 里声明的分类兜底
        let mut skills = skills;
        for row in skills.iter_mut() {
            if row.category.trim().is_empty() || row.category == "未分类" {
                if let Some(c) = meta_category(Path::new(&row.dir)) {
                    row.category = c;
                }
            }
        }
        let sync_at: i64 = self
            .db
            .with_conn(|conn| {
                conn.query_row(
                    "SELECT COALESCE(MAX(at), 0) FROM skill_sync_log",
                    [],
                    |r| r.get(0),
                )
                .map_err(|e| KernelError::Db(e.to_string()))
            })
            .unwrap_or(0);
        // 标记聚合（S3）：marks 定义 + 每个技能的标记 id
        let marks = self.mark_list()?;
        let links: Vec<(String, i64)> = self
            .db
            .with_conn(|conn| {
                let mut stmt = conn
                    .prepare("SELECT skill_id, mark_id FROM skill_mark_links")
                    .map_err(|e| KernelError::Db(e.to_string()))?;
                let rows = stmt
                    .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))
                    .map_err(|e| KernelError::Db(e.to_string()))?
                    .collect::<Result<Vec<_>, _>>()
                    .map_err(|e| KernelError::Db(e.to_string()))?;
                Ok(rows)
            })
            .unwrap_or_default();
        Ok(serde_json::json!({
            "sources": sources,
            "skills": skills,
            "syncAt": sync_at,
            "marks": marks["marks"],
            "markLinks": links,
            "localSourceId": local_source,
            "localRoot": self.local_root().to_string_lossy(),
        }))
    }

    fn detail(&self, args: &serde_json::Value) -> Result<serde_json::Value, KernelError> {
        let id = args
            .get("id")
            .and_then(|v| v.as_str())
            .ok_or_else(|| KernelError::Module("detail: missing id".into()))?;
        type DetailRow = (
            String,
            String,
            String,
            Option<String>,
            Option<String>,
            Option<i64>,
            Option<String>,
            String,
        );
        let row: DetailRow =
            self.db.with_conn(|conn| {
                conn.query_row(
                    "SELECT name, dir, COALESCE(description,''), version, content, updated_at, synced_from, COALESCE(display_name,'')
                     FROM skill_index WHERE id=?1",
                    [id],
                    |r| {
                        Ok((
                            r.get(0)?,
                            r.get(1)?,
                            r.get(2)?,
                            r.get(3)?,
                            r.get(4)?,
                            r.get(5)?,
                            r.get(6)?,
                            r.get(7)?,
                        ))
                    },
                )
                .map_err(|e| KernelError::Db(e.to_string()))
            })?;
        let dir = PathBuf::from(&row.1);
        let (files, dirs) = collect_files(&dir);
        let meta = read_meta(&dir).map(|(f, v)| serde_json::json!({ "fileName": f, "data": v }));
        Ok(serde_json::json!({
            "id": id, "name": row.0, "dir": row.1, "description": row.2,
            "version": row.3, "content": row.4, "updatedAt": row.5, "syncedFrom": row.6,
            "displayName": row.7,
            "files": files, "dirs": dirs, "meta": meta,
        }))
    }

    fn upsert_source(&self, args: &serde_json::Value) -> Result<serde_json::Value, KernelError> {
        let name = str_arg(args, "name")?;
        let path = str_arg(args, "path")?;
        let readonly = args.get("readonly").and_then(|v| v.as_bool()).unwrap_or(false);
        let id = args.get("id").and_then(|v| v.as_str()).map(|s| s.to_string());
        let path_expanded = shellexpand_home(&path);
        // ⚠ parking_lot Mutex 不可重入：next_color() 里也要锁连接，
        // 必须在 with_conn 闭包外先取好，否则同线程嵌套加锁 = 死锁（M3 实测踩坑）
        let color = self.next_color();
        self.db.with_conn(|conn| match id {
            Some(id) => {
                conn.execute(
                    "UPDATE skill_sources SET name=?1, path=?2, readonly=?3 WHERE id=?4",
                    rusqlite::params![name, path_expanded, readonly as i64, id],
                )
                .map_err(|e| KernelError::Db(e.to_string()))?;
                Ok(serde_json::json!({ "id": id }))
            }
            None => {
                conn.execute(
                    "INSERT INTO skill_sources (id, name, path, color, readonly, enabled) VALUES (?1, ?2, ?3, ?4, ?5, 1)",
                    rusqlite::params![self.uid(), name, path_expanded, color, readonly as i64],
                )
                .map_err(|e| KernelError::Db(e.to_string()))?;
                Ok(serde_json::json!({ "id": conn.last_insert_rowid() }))
            }
        })
    }

    fn delete_source(&self, args: &serde_json::Value) -> Result<serde_json::Value, KernelError> {
        let id = str_arg(args, "id")?;
        // 本地来源是新建技能的落点，删掉就没有可写的地方了（下次 list 又会重建，反而更迷惑）
        if id == "local" {
            return Err(KernelError::Module("「本地技能」是内置来源，不能删除".into()));
        }
        self.db.with_conn(|conn| {
            conn.execute("DELETE FROM skill_index WHERE source_id=?1", [id.clone()])
                .map_err(|e| KernelError::Db(e.to_string()))?;
            conn.execute("DELETE FROM skill_sources WHERE id=?1", [id.clone()])
                .map_err(|e| KernelError::Db(e.to_string()))?;
            Ok(serde_json::json!({ "deleted": id }))
        })
    }

    /// 扫描（TaskCenter 逐根进度）：重建 skill_index，按 (source_id, name) 保留 id 与收藏
    fn scan(&self, tc: &Arc<ck_kernel::TaskCenter>, args: &serde_json::Value) -> Result<serde_json::Value, KernelError> {
        let custom: Option<Vec<String>> = args.get("roots").and_then(|v| v.as_array()).map(|a| {
            a.iter().filter_map(|x| x.as_str()).map(|s| s.to_string()).collect()
        });
        let handle = self.clone();
        let task_id = tc.spawn("skill", "扫描技能目录", 1, move |_ctx| {
            let roots: Vec<String> = custom
                .map(|v| v.into_iter().map(|s| shellexpand_home(&s)).collect())
                .unwrap_or_else(|| {
                    let mut v: Vec<String> = default_roots()
                        .into_iter()
                        .map(|p| p.to_string_lossy().to_string())
                        .collect();
                    // 已配置的来源也纳入扫描
                    if let Ok(rows) = handle.db.with_conn(|conn| {
                        let mut stmt = conn.prepare("SELECT path FROM skill_sources")?;
                        let rows = stmt
                            .query_map([], |r| r.get::<_, String>(0))?
                            .collect::<Result<Vec<String>, _>>()?;
                        Ok(rows)
                    }) {
                        for p in rows {
                            if !v.contains(&p) {
                                v.push(p);
                            }
                        }
                    }
                    v
                });

            let total = roots.len() as u64;
            let mut found = 0u64;
            for (i, root) in roots.iter().enumerate() {
                let scanned = scan_root(Path::new(root));
                found += scanned.len() as u64;

                // 根目录 → 来源（匹配已有 path，否则自动建）
                let source_id = handle.ensure_source(root)?;

                // 保留 id / 收藏：按 (source_id, name-lower)
                let prev: Vec<(String, String, bool)> = handle
                    .db
                    .with_conn(|conn| {
                        let mut stmt =
                            conn.prepare("SELECT id, name, favorite FROM skill_index WHERE source_id=?1")?;
                        let rows = stmt
                            .query_map([&source_id], |r| {
                                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, i64>(2)? != 0))
                            })?
                            .collect::<Result<Vec<_>, _>>()?;
                        Ok(rows)
                    })
                    .unwrap_or_default();
                let prev_by_key: std::collections::HashMap<String, (String, bool)> = prev
                    .into_iter()
                    .map(|(id, name, fav)| (name.to_lowercase(), (id, fav)))
                    .collect();

                handle.db.with_conn(|conn| {
                    conn.execute("DELETE FROM skill_index WHERE source_id=?1", [&source_id])
                        .map_err(|e| KernelError::Db(e.to_string()))?;
                    for sc in &scanned {
                        let key = sc.name.to_lowercase();
                        let (old_id, fav) = prev_by_key
                            .get(&key)
                            .map(|(id, f)| (id.clone(), *f))
                            .unwrap_or((handle.uid(), false));
                        let category = sc
                            .meta
                            .as_ref()
                            .and_then(|m| m.get("category"))
                            .and_then(|v| v.as_str())
                            .map(|s| s.to_string())
                            .unwrap_or_else(|| "未分类".into());
                        conn.execute(
                            "INSERT INTO skill_index (id, name, source_id, dir, description, version, updated_at, favorite, synced_from, content, meta, category, display_name)
                             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, NULL, ?9, ?10, ?11, ?12)",
                            rusqlite::params![
                                old_id,
                                sc.name,
                                source_id,
                                sc.dir,
                                sc.description,
                                sc.meta.as_ref().and_then(|m| m.get("version")).and_then(|v| v.as_str()),
                                sc.updated_at,
                                fav as i64,
                                sc.content,
                                sc.meta.as_ref().map(|m| m.to_string()),
                                category,
                                sc.display_name,
                            ],
                        )
                        .map_err(|e| KernelError::Db(e.to_string()))?;
                    }
                    Ok(())
                })?;

                handle.bus.publish(
                    "skill.scan.progress",
                    &serde_json::json!({ "done": (i + 1) as u64, "total": total, "root": root, "skills": scanned.len() }),
                );
            }
            Ok(serde_json::json!({ "found": found, "roots": total }))
        });
        Ok(serde_json::json!({ "taskId": task_id }))
    }

    /// 根目录 → 来源 id（匹配 path；没有则自动创建来源）
    fn ensure_source(&self, root: &str) -> Result<String, KernelError> {
        let existing: Vec<(String, String)> = self.db.with_conn(|conn| {
            let mut stmt = conn.prepare("SELECT id, path FROM skill_sources")?;
            let rows = stmt
                .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
                .collect::<Result<Vec<_>, _>>()?;
            Ok(rows)
        })
        .unwrap_or_default();
        let display_name = agent_name_for(root)
            .map(|n| n.to_string())
            .unwrap_or_else(|| base_name_of(root));
        for (id, path) in existing {
            if shellexpand_home(&path) == root {
                // 旧库纠正：历史版本把所有来源都叫 "skills"，扫描时顺手改名
                if agent_name_for(root).is_some() {
                    let _ = self.db.with_conn(|conn| {
                        conn.execute(
                            "UPDATE skill_sources SET name=?1 WHERE id=?2 AND name IN ('skills', 'skill')",
                            rusqlite::params![display_name, id],
                        )
                        .map_err(|e| KernelError::Db(e.to_string()))
                    });
                }
                return Ok(id);
            }
        }
        let color = self.next_color();
        let id = self.uid();
        self.db.with_conn(|conn| {
            conn.execute(
                "INSERT INTO skill_sources (id, name, path, color, readonly, enabled) VALUES (?1, ?2, ?3, ?4, 0, 1)",
                rusqlite::params![id, display_name, root, color],
            )
            .map_err(|e| KernelError::Db(e.to_string()))
        })?;
        Ok(id)
    }

    /// 同步（TaskCenter 逐宿主进度）：precheck → 备份 → 写盘 → 日志
    /// args: { skillName, sourceId, targetId? } —— targetId 缺省 = 所有未安装且可写来源
    fn sync(&self, tc: &Arc<ck_kernel::TaskCenter>, args: &serde_json::Value) -> Result<serde_json::Value, KernelError> {

        let skill_name = str_arg(args, "skillName")?;
        let source_id = str_arg(args, "sourceId")?;
        let target_id = args.get("targetId").and_then(|v| v.as_str()).map(|s| s.to_string());
        let handle = self.clone();

        // 主记录（选举在 DB 侧简化：同来源唯一记录即主）
        let (content, dir, description): (String, String, String) = self.db.with_conn(|conn| {
            conn.query_row(
                "SELECT content, dir, COALESCE(description,'') FROM skill_index
                 WHERE name=?1 COLLATE NOCASE AND source_id=?2",
                rusqlite::params![skill_name, source_id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .map_err(|e| KernelError::Db(e.to_string()))
        })?;
        if content.trim().is_empty() {
            return Err(KernelError::Module("SKILL.md 内容为空，无法同步".into()));
        }

        // 目标集合
        let targets: Vec<SourceRow> = {
            let all: Vec<SourceRow> = self.db.with_conn(|conn| {
                let mut stmt = conn
                    .prepare("SELECT id, name, path, color, readonly, enabled FROM skill_sources WHERE enabled=1 ORDER BY CASE WHEN id='local' THEN 0 ELSE 1 END, name")
                    .map_err(|e| KernelError::Db(e.to_string()))?;
                let rows = stmt
                    .query_map([], |row| {
                        Ok(SourceRow {
                            id: row.get(0)?,
                            name: row.get(1)?,
                            path: row.get(2)?,
                            color: row.get(3)?,
                            readonly: row.get::<_, i64>(4)? != 0,
                            enabled: row.get::<_, i64>(5)? != 0,
                        })
                    })
                    .map_err(|e| KernelError::Db(e.to_string()))?;
                rows.collect::<Result<Vec<_>, _>>().map_err(|e| KernelError::Db(e.to_string()))
            })?;
            match &target_id {
                Some(t) => all.into_iter().filter(|s| &s.id == t).collect(),
                None => all
                    .into_iter()
                    .filter(|s| s.id != source_id && !s.readonly)
                    .collect(),
            }
        };

        let total = targets.len() as u64;

        let task_id = tc.spawn("skill", "同步技能", total, move |ctx| {

            let mut summary: std::collections::HashMap<String, u64> = std::collections::HashMap::new();
            for (i, target) in targets.iter().enumerate() {

                let (status, reason) = sync_one(&handle, &skill_name, &source_id, &content, &dir, &description, target);

                *summary.entry(status.clone()).or_insert(0) += 1;
                let _ = handle.db.with_conn(|conn| {
                    conn.execute(
                        "INSERT INTO skill_sync_log (skill_name, target_id, status, reason, at) VALUES (?1, ?2, ?3, ?4, ?5)",
                        rusqlite::params![skill_name, target.id, status, reason, now_millis()],
                    )
                    .map_err(|e| KernelError::Db(e.to_string()))
                });
                handle.bus.publish(
                    "skill.sync.progress",
                    &serde_json::json!({
                        "done": (i + 1) as u64, "total": total,
                        "target": target.name, "status": status, "reason": reason,
                    }),
                );
                ctx.report((i + 1) as u64);
            }
            let summary_json: serde_json::Map<String, serde_json::Value> = summary
                .into_iter()
                .map(|(k, v)| (k, serde_json::Value::from(v)))
                .collect();
            Ok(serde_json::json!({ "summary": summary_json }))
        });
        Ok(serde_json::json!({ "taskId": task_id, "total": total }))
    }

    /// 卸载一个安装点（移入回收站，可还原）
    fn uninstall(&self, args: &serde_json::Value) -> Result<serde_json::Value, KernelError> {
        let id = str_arg(args, "id")?;
        let row: (String, String, String) = self.db.with_conn(|conn| {
            conn.query_row(
                "SELECT name, dir, source_id FROM skill_index WHERE id=?1",
                [id.clone()],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .map_err(|e| KernelError::Db(e.to_string()))
        })?;
        let readonly: bool = self
            .db
            .with_conn(|conn| {
                conn.query_row(
                    "SELECT readonly FROM skill_sources WHERE id=?1",
                    [&row.2],
                    |r| r.get::<_, i64>(0),
                )
                .map(|v| v != 0)
                .map_err(|e| KernelError::Db(e.to_string()))
            })
            .unwrap_or(false);
        if readonly {
            return Err(KernelError::Module("只读目录无法卸载".into()));
        }

        let dir = PathBuf::from(&row.1);
        if dir.exists() {
            let trash = self
                .data_dir
                .join("trash")
                .join(now_millis().to_string());
            std::fs::create_dir_all(&trash).map_err(|e| KernelError::Module(e.to_string()))?;
            let dest = trash.join(&row.0);
            let meta = serde_json::json!({
                "name": row.0,
                "originalPath": row.1,
                "deletedAt": now_millis(),
                "sizeBytes": dir_size(&dir),
            });
            std::fs::write(
                trash.join("_origin.json"),
                serde_json::to_string_pretty(&meta).unwrap_or_default(),
            )
            .map_err(|e| KernelError::Module(e.to_string()))?;
            if std::fs::rename(&dir, &dest).is_err() {
                copy_dir(&dir, &dest).map_err(KernelError::Module)?;
                std::fs::remove_dir_all(&dir).map_err(|e| KernelError::Module(e.to_string()))?;
            }
        }
        let remaining: i64 = self.db.with_conn(|conn| {
            conn.execute("DELETE FROM skill_index WHERE id=?1", [id.clone()])
                .map_err(|e| KernelError::Db(e.to_string()))?;
            conn.query_row(
                "SELECT COUNT(*) FROM skill_index WHERE name=?1 COLLATE NOCASE",
                [&row.0],
                |r| r.get(0),
            )
            .map_err(|e| KernelError::Db(e.to_string()))
        })?;
        Ok(serde_json::json!({ "removed": id, "remaining": remaining }))
    }

    fn trash_list(&self) -> Result<serde_json::Value, KernelError> {
        let trash_root = self.data_dir.join("trash");
        let mut entries = Vec::new();
        if let Ok(rd) = std::fs::read_dir(&trash_root) {
            for item in rd.flatten() {
                let origin = item.path().join("_origin.json");
                if let Ok(text) = std::fs::read_to_string(&origin) {
                    if let Ok(mut v) = serde_json::from_str::<serde_json::Value>(&text) {
                        v["id"] = serde_json::Value::String(
                            item.file_name().to_string_lossy().to_string(),
                        );
                        entries.push(v);
                    }
                }
            }
        }
        entries.sort_by(|a, b| {
            b.get("deletedAt")
                .and_then(|v| v.as_i64())
                .unwrap_or(0)
                .cmp(&a.get("deletedAt").and_then(|v| v.as_i64()).unwrap_or(0))
        });
        Ok(serde_json::json!({ "entries": entries }))
    }

    fn trash_restore(&self, args: &serde_json::Value) -> Result<serde_json::Value, KernelError> {
        let id = str_arg(args, "id")?;
        let entry = self.data_dir.join("trash").join(id.clone()).join("_origin.json");
        let meta: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&entry).map_err(|e| KernelError::Module(e.to_string()))?)
                .map_err(|e| KernelError::Module(e.to_string()))?;
        let name = meta["name"].as_str().unwrap_or("skill").to_string();
        let original = shellexpand_home(meta["originalPath"].as_str().unwrap_or(""));
        let from = self.data_dir.join("trash").join(id.clone()).join(&name);
        if !from.exists() {
            return Err(KernelError::Module("回收站条目已损坏".into()));
        }
        if let Some(parent) = Path::new(&original).parent() {
            std::fs::create_dir_all(parent).map_err(|e| KernelError::Module(e.to_string()))?;
        }
        std::fs::rename(&from, &original).map_err(|e| KernelError::Module(e.to_string()))?;
        std::fs::remove_dir_all(self.data_dir.join("trash").join(id.clone()))
            .map_err(|e| KernelError::Module(e.to_string()))?;
        Ok(serde_json::json!({ "restored": name }))
    }

    fn trash_purge(&self, args: &serde_json::Value) -> Result<serde_json::Value, KernelError> {
        let id = str_arg(args, "id")?;
        let dir = self.data_dir.join("trash").join(id.clone());
        if dir.exists() {
            std::fs::remove_dir_all(&dir).map_err(|e| KernelError::Module(e.to_string()))?;
        }
        Ok(serde_json::json!({ "purged": id }))
    }

    /// 导出打包（G-01 ★★）：技能目录 → zip，存 data/exports/
    fn export_skill(&self, args: &serde_json::Value) -> Result<serde_json::Value, KernelError> {
        let id = str_arg(args, "id")?;
        let row: (String, String) = self.db.with_conn(|conn| {
            conn.query_row(
                "SELECT name, dir FROM skill_index WHERE id=?1",
                [&id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .map_err(|e| KernelError::Db(e.to_string()))
        })?;
        let dir = PathBuf::from(&row.1);
        if !dir.is_dir() {
            return Err(KernelError::Module("技能目录不存在".into()));
        }

        let out_dir = self.data_dir.join("exports");
        std::fs::create_dir_all(&out_dir).map_err(|e| KernelError::Module(e.to_string()))?;
        let out_path = out_dir.join(format!("{}-{}.zip", row.0, now_millis()));
        let file = std::fs::File::create(&out_path).map_err(|e| KernelError::Module(e.to_string()))?;
        let mut zip = czip::ZipWriter::new(file);
        let options: czip::write::SimpleFileOptions = czip::write::SimpleFileOptions::default()
            .compression_method(czip::CompressionMethod::Deflated);

        fn walk_zip(
            zip: &mut czip::ZipWriter<std::fs::File>,
            opts: &czip::write::SimpleFileOptions,
            dir: &Path,
            rel: &str,
        ) -> Result<(), String> {
            for entry in std::fs::read_dir(dir).map_err(|e| e.to_string())? {
                let entry = entry.map_err(|e| e.to_string())?;
                let path = entry.path();
                let name = entry.file_name().to_string_lossy().to_string();
                if name.starts_with('.') {
                    continue;
                }
                let arc = if rel.is_empty() { name.clone() } else { format!("{rel}/{name}") };
                if path.is_dir() {
                    walk_zip(zip, opts, &path, &arc)?;
                } else {
                    zip.start_file(arc, *opts)
                        .map_err(|e| format!("zip start_file: {e}"))?;
                    let bytes = std::fs::read(&path).map_err(|e| e.to_string())?;
                    std::io::Write::write_all(zip, &bytes).map_err(|e| e.to_string())?;
                }
            }
            Ok(())
        }
        walk_zip(&mut zip, &options, &dir, "").map_err(KernelError::Module)?;
        zip.finish().map_err(|e| KernelError::Module(e.to_string()))?;

        Ok(serde_json::json!({
            "path": out_path.to_string_lossy(),
            "name": row.0,
        }))
    }

    /// 导入向导第一步：解析 zip 元信息（不落盘）
    fn import_preview(&self, args: &serde_json::Value) -> Result<serde_json::Value, KernelError> {
        let path = str_arg(args, "path")?;
        let file = std::fs::File::open(&path).map_err(|e| KernelError::Module(format!("打开 zip 失败：{e}")))?;
        let mut archive = czip::ZipArchive::new(file).map_err(|e| KernelError::Module(format!("解析 zip 失败：{e}")))?;

        // 找 SKILL.md（可能在根或某层目录下）
        let mut skill_md: Option<(String, String)> = None;
        let mut files = 0usize;
        for i in 0..archive.len() {
            let mut f = archive.by_index(i).map_err(|e| KernelError::Module(e.to_string()))?;
            if f.is_dir() {
                continue;
            }
            files += 1;
            let name = f.name().to_string();
            if name.ends_with("/SKILL.md") || name == "SKILL.md" {
                let mut content = String::new();
                std::io::Read::read_to_string(&mut f, &mut content)
                    .map_err(|e| KernelError::Module(e.to_string()))?;
                let (fm_name, fm_desc, _fm_display) = parse_frontmatter(&content);
                skill_md = Some((
                    fm_name.unwrap_or_default(),
                    fm_desc.unwrap_or_default(),
                ));
            }
        }
        let (name, description) =
            skill_md.ok_or_else(|| KernelError::Module("zip 中未找到 SKILL.md".into()))?;
        let name = if name.is_empty() {
            Path::new(&path)
                .file_stem()
                .map(|s| s.to_string_lossy().to_string())
                .unwrap_or_default()
        } else {
            name
        };
        Ok(serde_json::json!({
            "name": name,
            "description": description,
            "files": files,
        }))
    }

    /// 导入向导第二步：写盘到目标来源（覆盖前备份）+ 建索引
    fn import_zip(&self, args: &serde_json::Value) -> Result<serde_json::Value, KernelError> {
        let path = str_arg(args, "path")?;
        let target_id = str_arg(args, "targetId")?;
        let target: (String, String) = self.db.with_conn(|conn| {
            conn.query_row(
                "SELECT name, path FROM skill_sources WHERE id=?1",
                [&target_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .map_err(|e| KernelError::Db(e.to_string()))
        })?;
        if target.1.trim().is_empty() {
            return Err(KernelError::Module("目标目录为空".into()));
        }

        let file = std::fs::File::open(&path).map_err(|e| KernelError::Module(format!("打开 zip 失败：{e}")))?;
        let mut archive = czip::ZipArchive::new(file).map_err(|e| KernelError::Module(format!("解析 zip 失败：{e}")))?;

        // 取 SKILL.md 内容与公共前缀（根 or 单层目录）
        let mut skill_md: Option<(String, String)> = None;
        let mut prefix: Option<String> = None;
        for i in 0..archive.len() {
            let mut f = archive.by_index(i).map_err(|e| KernelError::Module(e.to_string()))?;
            if f.is_dir() {
                continue;
            }
            let name = f.name().to_string();
            if name.ends_with("/SKILL.md") || name == "SKILL.md" {
                let mut content = String::new();
                std::io::Read::read_to_string(&mut f, &mut content)
                    .map_err(|e| KernelError::Module(e.to_string()))?;
                let base = name.trim_end_matches("SKILL.md").trim_end_matches('/').to_string();
                prefix = Some(base);
                let (fm_name, fm_desc, _fm_display) = parse_frontmatter(&content);
                skill_md = Some((
                    fm_name.unwrap_or_default(),
                    content,
                ));
                let _ = fm_desc;
                break;
            }
        }
        let (skill_name, content) =
            skill_md.ok_or_else(|| KernelError::Module("zip 中未找到 SKILL.md".into()))?;
        let skill_name = if skill_name.is_empty() {
            Path::new(&path)
                .file_stem()
                .map(|s| s.to_string_lossy().to_string())
                .unwrap_or_else(|| "skill".into())
        } else {
            skill_name
        };

        let root = shellexpand_home(&target.1);
        let root_path = PathBuf::from(&root);
        std::fs::create_dir_all(&root_path).map_err(|e| KernelError::Module(e.to_string()))?;
        let dest = root_path.join(&skill_name);

        // 覆盖前备份（与 sync 同一链路）
        let existed = dest.exists();
        if existed {
            let backup = self
                .data_dir
                .join("backups")
                .join(format!("{}-{}", now_millis(), skill_name));
            copy_dir(&dest, &backup).map_err(KernelError::Module)?;
        }
        std::fs::create_dir_all(&dest).map_err(|e| KernelError::Module(e.to_string()))?;

        // 解包全部文件（跳过目录项与 SKILL.md 外的公共前缀）
        let files_added = std::cell::RefCell::new(0u64);
        for i in 0..archive.len() {
            let mut f = archive.by_index(i).map_err(|e| KernelError::Module(e.to_string()))?;
            if f.is_dir() {
                continue;
            }
            let name = f.name().to_string();
            let rel = match &prefix {
                Some(p) if !p.is_empty() => {
                    let rel = name.strip_prefix(&format!("{p}/")).unwrap_or(&name);
                    if rel == "SKILL.md" {
                        continue; // 已单独写入
                    }
                    rel.to_string()
                }
                _ => {
                    if name == "SKILL.md" {
                        continue;
                    }
                    name.clone()
                }
            };
            if !is_safe_relative(&rel) {
                continue;
            }
            let out = dest.join(&rel);
            if let Some(parent) = out.parent() {
                std::fs::create_dir_all(parent).map_err(|e| KernelError::Module(e.to_string()))?;
            }
            let mut buf = Vec::new();
            std::io::Read::read_to_end(&mut f, &mut buf).map_err(|e| KernelError::Module(e.to_string()))?;
            std::fs::write(&out, &buf).map_err(|e| KernelError::Module(format!("写入失败：{e}")))?;
            *files_added.borrow_mut() += 1;
        }
        std::fs::write(dest.join("SKILL.md"), &content)
            .map_err(|e| KernelError::Module(format!("写入失败：{e}")))?;
        let (_fm_name, fm_desc, _fm_display) = parse_frontmatter(&content);
        let desc = fm_desc.unwrap_or_default();

        // 索引：已存在则更新内容，否则新建
        let id = self.uid();
        self.db.with_conn(|conn| {
            let updated = conn.execute(
                "UPDATE skill_index SET content=?1, updated_at=?2, dir=?3 WHERE name=?4 COLLATE NOCASE AND source_id=?5",
                rusqlite::params![content, now_millis(), dest.to_string_lossy(), skill_name, target_id],
            )
            .map_err(|e| KernelError::Db(e.to_string()))?;
            if updated == 0 {
                conn.execute(
                    "INSERT INTO skill_index (id, name, source_id, dir, description, updated_at, favorite, synced_from, content, category)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, 0, NULL, ?7, '未分类')",
                    rusqlite::params![
                        id,
                        skill_name,
                        target_id,
                        dest.to_string_lossy(),
                        desc,
                        now_millis(),
                        content,
                    ],
                )
                .map_err(|e| KernelError::Db(e.to_string()))?;
            }
            Ok(())
        })?;

        Ok(serde_json::json!({
            "name": skill_name,
            "target": target.0,
            "replaced": existed,
            "files": files_added.into_inner() + 1,
        }))
    }

    fn set_favorite(&self, args: &serde_json::Value) -> Result<serde_json::Value, KernelError> {
        let id = str_arg(args, "id")?;
        let fav = args.get("favorite").and_then(|v| v.as_bool()).unwrap_or(false);
        self.db.with_conn(|conn| {
            conn.execute(
                "UPDATE skill_index SET favorite=?1 WHERE id=?2",
                rusqlite::params![fav as i64, id],
            )
            .map_err(|e| KernelError::Db(e.to_string()))
        })?;
        Ok(serde_json::json!({ "ok": true }))
    }

    /// 标记列表（含每个标记下的技能数）
    fn mark_list(&self) -> Result<serde_json::Value, KernelError> {
        self.db.with_conn(|conn| {
            let mut stmt = conn
                .prepare(
                    "SELECT m.id, m.name, m.color,
                            (SELECT COUNT(*) FROM skill_mark_links l WHERE l.mark_id=m.id)
                     FROM skill_marks m ORDER BY m.id",
                )
                .map_err(|e| KernelError::Db(e.to_string()))?;
            let rows = stmt
                .query_map([], |r| {
                    Ok(serde_json::json!({
                        "id": r.get::<_, i64>(0)?,
                        "name": r.get::<_, String>(1)?,
                        "color": r.get::<_, String>(2)?,
                        "count": r.get::<_, i64>(3)?,
                    }))
                })
                .map_err(|e| KernelError::Db(e.to_string()))?
                .collect::<Result<Vec<_>, _>>()
                .map_err(|e| KernelError::Db(e.to_string()))?;
            Ok(serde_json::json!({ "marks": rows }))
        })
    }

    /// 标记新增 / 改名改色
    fn mark_save(&self, args: &serde_json::Value) -> Result<serde_json::Value, KernelError> {
        let name = str_arg(args, "name")?;
        let color = opt_str(args, "color").unwrap_or_else(|| "#5B6B7C".into());
        let id = opt_i64(args, "id");
        self.db.with_conn(|conn| match id {
            Some(mid) => {
                conn.execute(
                    "UPDATE skill_marks SET name=?1, color=?2 WHERE id=?3",
                    rusqlite::params![name, color, mid],
                )
                .map_err(|e| KernelError::Db(e.to_string()))?;
                Ok(serde_json::json!({ "id": mid }))
            }
            None => {
                conn.execute(
                    "INSERT OR IGNORE INTO skill_marks (name, color) VALUES (?1, ?2)",
                    rusqlite::params![name, color],
                )
                .map_err(|e| KernelError::Db(e.to_string()))?;
                Ok(serde_json::json!({ "id": conn.last_insert_rowid() }))
            }
        })
    }

    fn mark_delete(&self, args: &serde_json::Value) -> Result<serde_json::Value, KernelError> {
        let id = opt_i64(args, "id")
            .ok_or_else(|| KernelError::Module("mark_delete: missing id".into()))?;
        self.db.with_conn(|conn| {
            conn.execute("DELETE FROM skill_mark_links WHERE mark_id=?1", [id])
                .map_err(|e| KernelError::Db(e.to_string()))?;
            conn.execute("DELETE FROM skill_marks WHERE id=?1", [id])
                .map_err(|e| KernelError::Db(e.to_string()))?;
            Ok(serde_json::json!({ "ok": true }))
        })
    }

    /// 给技能打/取消标记（按技能名聚合，作用于全部安装点）
    fn mark_assign(&self, args: &serde_json::Value) -> Result<serde_json::Value, KernelError> {
        let mark_id = opt_i64(args, "markId")
            .ok_or_else(|| KernelError::Module("mark_assign: missing markId".into()))?;
        let on = args.get("on").and_then(|v| v.as_bool()).unwrap_or(true);
        let ids: Vec<String> = args
            .get("skillIds")
            .and_then(|v| v.as_array())
            .map(|a| {
                a.iter()
                    .filter_map(|x| x.as_str())
                    .map(|x| x.to_string())
                    .collect()
            })
            .unwrap_or_default();
        self.db.with_conn(|conn| {
            for sid in &ids {
                if on {
                    conn.execute(
                        "INSERT OR IGNORE INTO skill_mark_links (skill_id, mark_id) VALUES (?1, ?2)",
                        rusqlite::params![sid, mark_id],
                    )
                    .map_err(|e| KernelError::Db(e.to_string()))?;
                } else {
                    conn.execute(
                        "DELETE FROM skill_mark_links WHERE skill_id=?1 AND mark_id=?2",
                        rusqlite::params![sid, mark_id],
                    )
                    .map_err(|e| KernelError::Db(e.to_string()))?;
                }
            }
            Ok(serde_json::json!({ "ok": true }))
        })
    }

    /// 某技能名下的标记 id 列表（前端选中态用）
    fn mark_of(&self, args: &serde_json::Value) -> Result<serde_json::Value, KernelError> {
        let id = str_arg(args, "id")?;
        let rows: Vec<i64> = self.db.with_conn(|conn| {
            let mut stmt = conn
                .prepare("SELECT mark_id FROM skill_mark_links WHERE skill_id=?1")
                .map_err(|e| KernelError::Db(e.to_string()))?;
            let rows = stmt
                .query_map([&id], |r| r.get::<_, i64>(0))
                .map_err(|e| KernelError::Db(e.to_string()))?
                .collect::<Result<Vec<_>, _>>()
                .map_err(|e| KernelError::Db(e.to_string()))?;
            Ok(rows)
        })?;
        Ok(serde_json::json!({ "marks": rows }))
    }

    /// S2 编辑器：删除技能目录内的文件
    fn file_delete(&self, args: &serde_json::Value) -> Result<serde_json::Value, KernelError> {
        let dir = str_arg(args, "dir")?;
        let name = str_arg(args, "name")?;
        if !is_safe_relative(&name) {
            return Err(KernelError::Module(format!("非法的文件名：{name}")));
        }
        if name.eq_ignore_ascii_case("SKILL.md") {
            return Err(KernelError::Module("SKILL.md 是技能主体，不能删除".into()));
        }
        let dir_path = PathBuf::from(shellexpand_home(&dir));
        let target = dir_path.join(&name);
        if !target.exists() {
            return Err(KernelError::Module("文件不存在".into()));
        }
        // 写盘前整目录备份（与保存同链路）
        let backup_root = self.data_dir.join("backups");
        let dest = backup_root.join(format!(
            "{}-{}",
            now_millis(),
            dir_path
                .file_name()
                .map(|s| s.to_string_lossy().to_string())
                .unwrap_or_default()
        ));
        std::fs::create_dir_all(&dest).map_err(|e| KernelError::Module(e.to_string()))?;
        copy_dir(&dir_path, &dest).map_err(KernelError::Module)?;
        std::fs::remove_file(&target).map_err(|e| KernelError::Module(format!("删除失败：{e}")))?;
        Ok(serde_json::json!({ "ok": true }))
    }

    /// 批量设置分类（S-07 右键归类 / S-03 分类管理重命名）
    fn set_category(&self, args: &serde_json::Value) -> Result<serde_json::Value, KernelError> {
        let category = str_arg(args, "category")?;
        let ids: Vec<String> = args
            .get("ids")
            .and_then(|v| v.as_array())
            .map(|a| a.iter().filter_map(|x| x.as_str()).map(|s| s.to_string()).collect())
            .unwrap_or_default();
        let (sql, params): (&str, Vec<String>) = if ids.is_empty() {
            // 无 ids = 整个分类重命名（oldCategory → category）
            let from = str_arg(args, "from")?;
            (
                "UPDATE skill_index SET category=?1 WHERE COALESCE(category,'未分类')=?2",
                vec![category, from],
            )
        } else {
            (
                "UPDATE skill_index SET category=?1 WHERE id IN (SELECT value FROM json_each(?2))",
                vec![category, serde_json::to_string(&ids).unwrap_or_else(|_| "[]".into())],
            )
        };
        self.db.with_conn(|conn| {
            conn.execute(sql, rusqlite::params![params[0], params[1]])
                .map_err(|e| KernelError::Db(e.to_string()))
        })?;
        Ok(serde_json::json!({ "ok": true }))
    }

    /// 新建文件夹 / 子文件夹：name 可含 `/`，一次把中间层一起建出来（同 mkdir -p）
    fn dir_create(&self, args: &serde_json::Value) -> Result<serde_json::Value, KernelError> {
        let dir = str_arg(args, "dir")?;
        let name = str_arg(args, "name")?;
        let rel = name.trim().trim_matches('/').to_string();
        if rel.is_empty() || !is_safe_relative(&rel) {
            return Err(KernelError::Module(format!("非法的文件夹名：{name}")));
        }
        let root = PathBuf::from(shellexpand_home(&dir));
        if !root.is_dir() {
            return Err(KernelError::Module("技能目录不存在".into()));
        }
        let target = root.join(&rel);
        if target.exists() && !target.is_dir() {
            return Err(KernelError::Module(format!("「{rel}」已存在且不是文件夹")));
        }
        std::fs::create_dir_all(&target)
            .map_err(|e| KernelError::Module(format!("创建文件夹失败：{e}")))?;
        Ok(serde_json::json!({ "created": target.to_string_lossy() }))
    }

    /// 删除文件夹：**只允许空目录**。有内容的先删文件，
    /// 免得一次点击把整棵树连文件一起带走（技能目录里常有 references/ 之类的素材）。
    fn dir_delete(&self, args: &serde_json::Value) -> Result<serde_json::Value, KernelError> {
        let dir = str_arg(args, "dir")?;
        let name = str_arg(args, "name")?;
        let rel = name.trim().trim_matches('/').to_string();
        if rel.is_empty() || !is_safe_relative(&rel) {
            return Err(KernelError::Module(format!("非法的文件夹名：{name}")));
        }
        let root = PathBuf::from(shellexpand_home(&dir));
        let target = root.join(&rel);
        if !target.is_dir() {
            return Err(KernelError::Module(format!("文件夹不存在：{rel}")));
        }
        // 递归看整棵子树：只要还有文件就拒绝（避免误删内容）；
        // 全是空目录时连子目录一起删掉——多层嵌套的空壳原来删不掉。
        let files = count_files_recursive(&target);
        if files > 0 {
            return Err(KernelError::Module(format!(
                "「{rel}」里还有 {files} 个文件，请先删除文件（空子文件夹会一起删掉）"
            )));
        }
        std::fs::remove_dir_all(&target)
            .map_err(|e| KernelError::Module(format!("删除文件夹失败：{e}")))?;
        Ok(serde_json::json!({ "deleted": rel }))
    }

    /// 重命名技能目录内的文件 / 文件夹（相对路径；只改磁盘上的名字，索引里只记技能根）
    fn rename(&self, args: &serde_json::Value) -> Result<serde_json::Value, KernelError> {
        let dir = str_arg(args, "dir")?;
        let from = str_arg(args, "from")?;
        let to = str_arg(args, "to")?;
        let from_rel = from.trim().trim_matches('/').to_string();
        let to_rel = to.trim().trim_matches('/').to_string();
        if !is_safe_relative(&from_rel) || !is_safe_relative(&to_rel) {
            return Err(KernelError::Module("非法的文件路径".into()));
        }
        if from_rel == to_rel {
            return Ok(serde_json::json!({ "from": from_rel, "to": to_rel, "changed": false }));
        }
        if from_rel.eq_ignore_ascii_case("SKILL.md") {
            return Err(KernelError::Module("SKILL.md 是技能主体，不能改名".into()));
        }
        let root = PathBuf::from(shellexpand_home(&dir));
        let src = root.join(&from_rel);
        let dst = root.join(&to_rel);
        if !src.exists() {
            return Err(KernelError::Module(format!("找不到 {from_rel}")));
        }
        if dst.exists() {
            return Err(KernelError::Module(format!("「{to_rel}」已存在")));
        }
        if let Some(parent) = dst.parent() {
            std::fs::create_dir_all(parent).map_err(|e| KernelError::Module(e.to_string()))?;
        }
        std::fs::rename(&src, &dst)
            .map_err(|e| KernelError::Module(format!("重命名失败：{e}")))?;
        Ok(serde_json::json!({ "from": from_rel, "to": to_rel, "changed": true }))
    }

    /// 读取图片文件并转 data URL（编辑器里内联预览；不把二进制塞进列表）
    fn file_data_url(&self, args: &serde_json::Value) -> Result<serde_json::Value, KernelError> {
        let dir = str_arg(args, "dir")?;
        let name = str_arg(args, "name")?;
        if !is_safe_relative(&name) {
            return Err(KernelError::Module(format!("非法的文件名：{name}")));
        }
        let root = PathBuf::from(shellexpand_home(&dir));
        let path = root.join(&name);
        if !path.is_file() {
            return Err(KernelError::Module(format!("文件不存在：{name}")));
        }
        let size = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
        if size > 8 * 1024 * 1024 {
            return Err(KernelError::Module("图片超过 8MB，无法内联预览".into()));
        }
        let bytes = std::fs::read(&path)
            .map_err(|e| KernelError::Module(format!("读取失败：{e}")))?;
        let ext = name.rsplit('.').next().unwrap_or("").to_lowercase();
        let mime = match ext.as_str() {
            "svg" => "image/svg+xml",
            "jpg" | "jpeg" => "image/jpeg",
            "gif" => "image/gif",
            "webp" => "image/webp",
            "bmp" => "image/bmp",
            "ico" => "image/x-icon",
            _ => "image/png",
        };
        use base64::Engine as _;
        let b64 = base64::engine::general_purpose::STANDARD.encode(&bytes);
        Ok(serde_json::json!({ "dataUrl": format!("data:{mime};base64,{b64}") }))
    }

    /// 编辑器保存：写盘前自动整目录备份（brief S-02/S-03）
    fn save_file(&self, args: &serde_json::Value) -> Result<serde_json::Value, KernelError> {
        let dir = str_arg(args, "dir")?;
        let name = str_arg(args, "name")?;
        let content = str_arg(args, "content")?;
        if !is_safe_relative(&name) {
            return Err(KernelError::Module(format!("非法的文件名：{name}")));
        }
        let dir_path = PathBuf::from(shellexpand_home(&dir));
        if !dir_path.is_dir() {
            return Err(KernelError::Module("技能目录不存在".into()));
        }
        // 整目录备份
        let backup_root = self.data_dir.join("backups");
        let dest = backup_root.join(format!("{}-{}", now_millis(), dir_path.file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or_default()));
        std::fs::create_dir_all(&dest).map_err(|e| KernelError::Module(e.to_string()))?;
        copy_dir(&dir_path, &dest).map_err(KernelError::Module)?;

        let target = dir_path.join(&name);
        // 写到子路径（references/notes.md）时把中间目录补出来，等价于 mkdir -p
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| KernelError::Module(format!("创建目录失败：{e}")))?;
        }
        std::fs::write(&target, &content).map_err(|e| KernelError::Module(format!("写入失败：{e}")))?;
        // SKILL.md 变更同步回索引
        if name.eq_ignore_ascii_case("SKILL.md") {
            self.db.with_conn(|conn| {
                conn.execute(
                    "UPDATE skill_index SET content=?1, updated_at=?2 WHERE dir=?3",
                    rusqlite::params![content, now_millis(), dir],
                )
                .map_err(|e| KernelError::Db(e.to_string()))
            })?;
        }
        Ok(serde_json::json!({ "saved": target.to_string_lossy(), "backup": dest.to_string_lossy() }))
    }

    /// 配置 SKILL.md 头部声明：name / display_name / description
    ///
    /// 与 save_file 同样「先整目录备份再写盘」；写后同步更新索引里的
    /// name / display_name / description / content（详情与列表都从索引读这几个字段）。
    fn frontmatter_set(&self, args: &serde_json::Value) -> Result<serde_json::Value, KernelError> {
        let dir = str_arg(args, "dir")?;
        let root = PathBuf::from(shellexpand_home(&dir));
        let md = root.join("SKILL.md");
        if !md.is_file() {
            return Err(KernelError::Module("技能目录里找不到 SKILL.md".into()));
        }
        // content 可选：编辑器在 SKILL.md 有未保存修改时把当前文本传上来作为底稿
        // （否则只按盘上的版本改，会把同桌未保存的编辑冲掉）
        let old = match args.get("content").and_then(|v| v.as_str()) {
            Some(c) => c.to_string(),
            None => std::fs::read_to_string(&md)
                .map_err(|e| KernelError::Module(format!("读取 SKILL.md 失败：{e}")))?,
        };

        let clean = |s: &str| s.replace(['\r', '\n'], " ").trim().to_string();
        let name_arg = args.get("name").and_then(|v| v.as_str()).map(clean);
        let display_arg = args
            .get("displayName")
            .or_else(|| args.get("display_name"))
            .and_then(|v| v.as_str())
            .map(clean);
        let desc_arg = args
            .get("description")
            .and_then(|v| v.as_str())
            .map(clean);

        if let Some(n) = &name_arg {
            if n.is_empty() {
                return Err(KernelError::Module("name 不能为空".into()));
            }
            if n.chars().count() > 120 {
                return Err(KernelError::Module("name 太长（最多 120 字）".into()));
            }
            // 同一来源下不能出现同名技能（列表按名字分组聚合，重名会互相打架）
            let dup: Option<String> = self.db.with_conn(|conn| {
                let row: Option<(String,)> = conn
                    .query_row(
                        "SELECT source_id FROM skill_index WHERE dir=?1",
                        [&dir],
                        |r| Ok((r.get::<_, String>(0)?,)),
                    )
                    .ok();
                let Some((source_id,)) = row else {
                    return Ok(None);
                };
                let hit: Option<String> = conn
                    .query_row(
                        "SELECT name FROM skill_index WHERE source_id=?1 AND name=?2 COLLATE NOCASE AND dir<>?3 LIMIT 1",
                        rusqlite::params![source_id, n, dir],
                        |r| r.get(0),
                    )
                    .ok();
                Ok(hit)
            })?;
            if let Some(hit) = dup {
                return Err(KernelError::Module(format!(
                    "同一来源下已有同名技能「{hit}」，换一个 name"
                )));
            }
        }

        let new_content = apply_frontmatter_fields(
            &old,
            name_arg.as_deref(),
            display_arg.as_deref(),
            desc_arg.as_deref(),
        );

        // 读当前索引里的值：没改的字段要保留（parse 出来的空值不能把已有名字清掉）
        let (cur_name, cur_desc, cur_display): (String, String, String) = self.db.with_conn(|conn| {
            conn.query_row(
                "SELECT name, COALESCE(description,''), COALESCE(display_name,'') FROM skill_index WHERE dir=?1",
                [&dir],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .map_err(|e| KernelError::Db(e.to_string()))
        })?;
        let (fm_name, fm_desc, fm_display) = parse_frontmatter(&new_content);
        let final_name = match &name_arg {
            Some(v) => v.clone(),
            None => fm_name.filter(|s| !s.is_empty()).unwrap_or(cur_name),
        };
        let final_desc = match &desc_arg {
            Some(v) => v.clone(),
            None => fm_desc.unwrap_or(cur_desc),
        };
        let final_display = match &display_arg {
            Some(v) => v.clone(),
            None => fm_display.unwrap_or(cur_display),
        };

        if new_content == old {
            return Ok(serde_json::json!({
                "content": new_content, "name": final_name,
                "displayName": final_display, "description": final_desc,
                "changed": false, "backup": null,
            }));
        }

        // 整目录备份（同 save_file：写盘前自动备份）
        let backup_root = self.data_dir.join("backups");
        let dest = backup_root.join(format!(
            "{}-{}",
            now_millis(),
            root.file_name()
                .map(|s| s.to_string_lossy().to_string())
                .unwrap_or_default()
        ));
        std::fs::create_dir_all(&dest).map_err(|e| KernelError::Module(e.to_string()))?;
        copy_dir(&root, &dest).map_err(KernelError::Module)?;
        std::fs::write(&md, &new_content)
            .map_err(|e| KernelError::Module(format!("写入 SKILL.md 失败：{e}")))?;

        let now = now_millis();
        let display_opt = if final_display.is_empty() {
            None
        } else {
            Some(final_display.clone())
        };
        self.db.with_conn(|conn| {
            conn.execute(
                "UPDATE skill_index SET name=?1, description=?2, display_name=?3, content=?4, updated_at=?5 WHERE dir=?6",
                rusqlite::params![final_name, final_desc, display_opt, new_content, now, dir],
            )
            .map_err(|e| KernelError::Db(e.to_string()))?;
            Ok(())
        })?;

        Ok(serde_json::json!({
            "content": new_content,
            "name": final_name,
            "displayName": final_display,
            "description": final_desc,
            "changed": true,
            "backup": dest.to_string_lossy(),
        }))
    }

}

fn opt_str(args: &serde_json::Value, key: &str) -> Option<String> {
    args.get(key).and_then(|v| v.as_str()).map(|s| s.to_string())
}

fn opt_i64(args: &serde_json::Value, key: &str) -> Option<i64> {
    args.get(key).and_then(|v| v.as_i64())
}

fn str_arg(args: &serde_json::Value, key: &str) -> Result<String, KernelError> {
    args.get(key)
        .and_then(|v| v.as_str())
        .map(|s| s.to_string())
        .ok_or_else(|| KernelError::Module(format!("missing string arg \"{key}\"")))
}

fn shellexpand_home(path: &str) -> String {
    if let Some(rest) = path.strip_prefix("~/").or(path.strip_prefix("~\\")) {
        if let Some(home) = std::env::var_os("USERPROFILE")
            .or_else(|| std::env::var_os("HOME"))
            .map(PathBuf::from)
        {
            return home.join(rest).to_string_lossy().to_string();
        }
    }
    path.to_string()
}

/// 单宿主同步：内容一致 → skipped；否则备份 + 写盘 + 更新/新增索引
fn sync_one(
    handle: &SkillHandle,
    skill_name: &str,
    source_id: &str,
    content: &str,
    _dir: &str,
    description: &str,
    target: &SourceRow,
) -> (String, String) {
    if target.readonly {
        return ("failed".into(), format!("{} 是只读目录，无法写入", target.name));
    }
    let root = shellexpand_home(&target.path);

    if root.trim().is_empty() {
        return ("failed".into(), "目标目录为空".into());
    }

    // 目标上是否已有同名技能（索引）
    let existing: Option<(String, String)> = handle
        .db
        .with_conn(|conn| {
            conn.query_row(
                "SELECT id, content FROM skill_index WHERE name=?1 COLLATE NOCASE AND source_id=?2",
                rusqlite::params![skill_name, target.id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .map_err(|e| KernelError::Db(e.to_string()))
        })
        .ok();

    if let Some((_, existing_content)) = &existing {
        if existing_content.trim() == content.trim() {
            return ("skipped".into(), "内容已一致".into());
        }
    }

    // 写盘（覆盖前备份整个目标技能目录）
    let root_path = PathBuf::from(&root);
    if std::fs::create_dir_all(&root_path).is_err() {
        return ("failed".into(), "创建目标目录失败".into());
    }
    let target_dir = root_path.join(skill_name);
    if target_dir.exists() {
        let backup = handle.data_dir.join("backups")
            .join(format!("{}-{}", now_millis(), skill_name));
        if copy_dir(&target_dir, &backup).is_err() {
            return ("failed".into(), "备份失败，已中止写入".into());
        }
        // 只覆盖传入文件：SKILL.md 全量覆盖（附件保留原样，避免静默丢失超限大文件）
    }
    if std::fs::create_dir_all(&target_dir).is_err() {
        return ("failed".into(), "创建技能目录失败".into());
    }
    let skill_md = target_dir.join("SKILL.md");
    if std::fs::write(&skill_md, content).is_err() {
        return ("failed".into(), "写入 SKILL.md 失败".into());
    }

    // 索引更新/新增
    match existing {
        Some((id, _)) => {
            let _ = handle.db.with_conn(|conn| {
                conn.execute(
                    "UPDATE skill_index SET content=?1, description=?2, updated_at=?3, synced_from=?4 WHERE id=?5",
                    rusqlite::params![content, description, now_millis(), source_id, id],
                )
                .map_err(|e| KernelError::Db(e.to_string()))
            });
            ("updated".into(), "已覆盖目标上的旧版本".into())
        }
        None => {
            let _ = handle.db.with_conn(|conn| {
                conn.execute(
                    "INSERT INTO skill_index (id, name, source_id, dir, description, updated_at, favorite, synced_from, content)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, 0, ?7, ?8)",
                    rusqlite::params![
                        handle.uid(),
                        skill_name,
                        target.id,
                        target_dir.to_string_lossy(),
                        description,
                        now_millis(),
                        source_id,
                        content,
                    ],
                )
                .map_err(|e| KernelError::Db(e.to_string()))
            });
            ("added".into(), format!("已安装到 {}", target.name))
        }
    }
}

impl SkillHandle {}

impl DomainModule for SkillModule {
    fn id(&self) -> DomainId {
        DomainId::Skill
    }

    fn migrate(&self, db: &KernelDb) -> Result<(), KernelError> {
        for (version, sql) in MIGRATIONS {
            db.migrate("skill", *version, sql)?;
        }
        Ok(())
    }

    fn stats(&self, db: &KernelDb) -> Result<DomainStats, KernelError> {
        let count = db.with_conn(|conn| {
            conn.query_row(
                "SELECT COUNT(DISTINCT name) FROM skill_index",
                [],
                |row| row.get::<_, u64>(0),
            )
            .map_err(|e| KernelError::Db(e.to_string()))
        })?;
        Ok(DomainStats { count, status: "idle".into() })
    }

    fn commands(&self) -> Vec<CommandEntry> {
        vec![
            wrap("list", {
                let m = self.handle.clone();
                move |_| m.list()
            }),
            wrap("detail", {
                let m = self.handle.clone();
                move |args| m.detail(&args)
            }),
            wrap("create", {
                let m = self.handle.clone();
                move |args| m.create(&args)
            }),
            wrap("scan", {
                let m = self.handle.clone();
                let tc = self.tasks.clone();
                move |args| m.scan(&tc, &args)
            }),
            wrap("source_add", {
                let m = self.handle.clone();
                move |args| m.upsert_source(&args)
            }),
            wrap("source_delete", {
                let m = self.handle.clone();
                move |args| m.delete_source(&args)
            }),
            wrap("sync", {
                let m = self.handle.clone();
                let tc = self.tasks.clone();
                move |args| m.sync(&tc, &args)
            }),
            wrap("uninstall", {
                let m = self.handle.clone();
                move |args| m.uninstall(&args)
            }),
            wrap("trash_list", {
                let m = self.handle.clone();
                move |_| m.trash_list()
            }),
            wrap("trash_restore", {
                let m = self.handle.clone();
                move |args| m.trash_restore(&args)
            }),
            wrap("trash_purge", {
                let m = self.handle.clone();
                move |args| m.trash_purge(&args)
            }),
            wrap("mark_list", {
                let m = self.handle.clone();
                move |_args| m.mark_list()
            }),
            wrap("mark_save", {
                let m = self.handle.clone();
                move |args| m.mark_save(&args)
            }),
            wrap("mark_delete", {
                let m = self.handle.clone();
                move |args| m.mark_delete(&args)
            }),
            wrap("mark_assign", {
                let m = self.handle.clone();
                move |args| m.mark_assign(&args)
            }),
            wrap("mark_of", {
                let m = self.handle.clone();
                move |args| m.mark_of(&args)
            }),
            wrap("file_delete", {
                let m = self.handle.clone();
                move |args| m.file_delete(&args)
            }),
            wrap("rename", {
                let m = self.handle.clone();
                move |args| m.rename(&args)
            }),
            wrap("set_category", {
                let m = self.handle.clone();
                move |args| m.set_category(&args)
            }),
            wrap("set_favorite", {
                let m = self.handle.clone();
                move |args| m.set_favorite(&args)
            }),
            wrap("export_skill", {
                let m = self.handle.clone();
                move |args| m.export_skill(&args)
            }),
            wrap("import_preview", {
                let m = self.handle.clone();
                move |args| m.import_preview(&args)
            }),
            wrap("import_zip", {
                let m = self.handle.clone();
                move |args| m.import_zip(&args)
            }),
            wrap("save_file", {
                let m = self.handle.clone();
                move |args| m.save_file(&args)
            }),
            wrap("frontmatter_set", {
                let m = self.handle.clone();
                move |args| m.frontmatter_set(&args)
            }),
            wrap("file_data_url", {
                let m = self.handle.clone();
                move |args| m.file_data_url(&args)
            }),
            wrap("dir_create", {
                let m = self.handle.clone();
                move |args| m.dir_create(&args)
            }),
            wrap("dir_delete", {
                let m = self.handle.clone();
                move |args| m.dir_delete(&args)
            }),
        ]
    }
}

impl SkillModule {
    pub fn new(db: Arc<KernelDb>, bus: Arc<EventBus>, data_dir: PathBuf) -> Self {
        let _ = std::fs::create_dir_all(&data_dir);
        let data_dir: Arc<Path> = Arc::from(data_dir.as_path());
        Self {
            handle: SkillHandle { db, bus: bus.clone(), data_dir },
            tasks: Arc::new(ck_kernel::TaskCenter::new(bus)),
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

const MIGRATIONS: &[(i64, &str)] = &[(1,
    "CREATE TABLE IF NOT EXISTS skill_sources (
        id TEXT PRIMARY KEY,
        name TEXT NOT NULL,
        path TEXT NOT NULL,
        color TEXT,
        readonly INTEGER NOT NULL DEFAULT 0,
        enabled INTEGER NOT NULL DEFAULT 1,
        native_path TEXT
    );
    CREATE TABLE IF NOT EXISTS skill_index (
        id TEXT PRIMARY KEY,
        name TEXT NOT NULL,
        source_id TEXT NOT NULL REFERENCES skill_sources(id),
        dir TEXT NOT NULL,
        description TEXT,
        version TEXT,
        updated_at INTEGER,
        favorite INTEGER NOT NULL DEFAULT 0,
        synced_from TEXT,
        content TEXT,
        meta TEXT,
        category TEXT
    );
    CREATE TABLE IF NOT EXISTS skill_sync_log (
        id INTEGER PRIMARY KEY,
        skill_name TEXT,
        target_id TEXT,
        status TEXT,
        reason TEXT,
        at INTEGER
    );"),
    // 标记系统（S3）：自定义标记（名称 + 颜色）与技能多对多关联
    (
        9,
        "CREATE TABLE IF NOT EXISTS skill_marks (
            id INTEGER PRIMARY KEY,
            name TEXT NOT NULL UNIQUE,
            color TEXT NOT NULL DEFAULT '#5B6B7C'
        );
        CREATE TABLE IF NOT EXISTS skill_mark_links (
            skill_id TEXT NOT NULL,
            mark_id INTEGER NOT NULL REFERENCES skill_marks(id) ON DELETE CASCADE,
            PRIMARY KEY (skill_id, mark_id)
        );",
    ),
    // v10：SKILL.md frontmatter 的 display_name（展示名），name 退为辅助
    (10, "ALTER TABLE skill_index ADD COLUMN display_name TEXT;"),
];

#[cfg(test)]
mod tests {
    use super::*;
    use ck_kernel::ModuleRegistry;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::mpsc;

    static TEST_SEQ: AtomicU64 = AtomicU64::new(0);

    fn setup() -> (Arc<KernelDb>, Arc<EventBus>, ModuleRegistry, PathBuf) {
        let db = Arc::new(KernelDb::open_in_memory().unwrap());
        let bus = Arc::new(EventBus::new());
        let seq = TEST_SEQ.fetch_add(1, Ordering::Relaxed);
        let data_dir = std::env::temp_dir().join(format!("ck-skill-{}-{seq}", std::process::id()));
        let _ = std::fs::remove_dir_all(&data_dir);
        let mut registry = ModuleRegistry::new();
        registry.register(Arc::new(SkillModule::new(db.clone(), bus.clone(), data_dir.clone())));
        registry.migrate_all(&db).unwrap();
        (db, bus, registry, data_dir)
    }

    /// 复现「新建文件后立刻改名」：save_file 建空文件 → rename 改掉
    #[test]
    fn create_then_rename_new_file() {
        let (db, _bus, registry, data) = setup();
        let root = std::env::temp_dir().join(format!("ck-skill-newname-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let skill = make_skill_dir(&root, "demo", "x");
        registry
            .call(&db, DomainId::Skill, "scan", serde_json::json!({ "roots": [root.to_string_lossy()] }))
            .unwrap();
        let dir = skill.to_string_lossy().to_string();

        // 根目录新建文件
        registry
            .call(
                &db,
                DomainId::Skill,
                "save_file",
                serde_json::json!({ "dir": dir, "name": "新建文件.md", "content": "" }),
            )
            .unwrap();
        assert!(skill.join("新建文件.md").exists(), "save_file 应真的落盘");
        registry
            .call(
                &db,
                DomainId::Skill,
                "rename",
                serde_json::json!({ "dir": dir, "from": "新建文件.md", "to": "readme.md" }),
            )
            .unwrap();
        assert!(!skill.join("新建文件.md").exists());
        assert!(skill.join("readme.md").exists());

        // 子目录里新建文件（名字里带父路径）
        registry
            .call(
                &db,
                DomainId::Skill,
                "save_file",
                serde_json::json!({ "dir": dir, "name": "drafts/新建文件.md", "content": "" }),
            )
            .unwrap();
        registry
            .call(
                &db,
                DomainId::Skill,
                "rename",
                serde_json::json!({ "dir": dir, "from": "drafts/新建文件.md", "to": "drafts/a.md" }),
            )
            .unwrap();
        assert!(skill.join("drafts/a.md").exists(), "子目录里的新建+改名应成功");

        // 新建文件夹后改名
        registry
            .call(
                &db,
                DomainId::Skill,
                "dir_create",
                serde_json::json!({ "dir": dir, "name": "新建文件夹" }),
            )
            .unwrap();
        registry
            .call(
                &db,
                DomainId::Skill,
                "rename",
                serde_json::json!({ "dir": dir, "from": "新建文件夹", "to": "assets" }),
            )
            .unwrap();
        assert!(skill.join("assets").is_dir());

        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::remove_dir_all(&data);
    }

    fn make_skill_dir(root: &Path, name: &str, body: &str) -> PathBuf {
        let dir = root.join(name);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("SKILL.md"),
            format!("---\nname: {name}\ndescription: 测试技能 {name}\n---\n\n{body}"),
        )
        .unwrap();
        dir
    }

    /// 头部声明配置：改 name / display_name / description，保留其它字段与正文，并同步索引
    #[test]
    fn frontmatter_set_updates_header_and_index() {
        let (db, _bus, registry, data) = setup();
        let created = registry
            .call(&db, DomainId::Skill, "create", serde_json::json!({ "name": "orig", "description": "旧描述" }))
            .unwrap();
        let id = created["id"].as_str().unwrap().to_string();
        let dir = created["dir"].as_str().unwrap().to_string();
        let md = PathBuf::from(&dir).join("SKILL.md");
        // 手写一份带额外字段（license）的头部声明
        std::fs::write(
            &md,
            "---\nname: orig\nlicense: MIT\ndisplay_name: 旧展示\ndescription: 旧描述\n---\n\n# 正文\n\n约定内容\n",
        )
        .unwrap();

        let r = registry
            .call(
                &db,
                DomainId::Skill,
                "frontmatter_set",
                serde_json::json!({
                    "dir": dir, "name": "new-name", "displayName": "新展示名", "description": "新描述"
                }),
            )
            .unwrap();
        assert_eq!(r["changed"], true);
        let content = r["content"].as_str().unwrap();
        assert!(content.contains("name: new-name"), "{content}");
        assert!(content.contains("display_name: 新展示名"), "{content}");
        assert!(content.contains("description: 新描述"), "{content}");
        assert!(content.contains("license: MIT"), "其它字段原样保留：{content}");
        assert!(content.contains("# 正文"), "正文保留：{content}");
        assert!(!content.contains("旧展示"));
        let i_name = content.find("name: new-name").unwrap();
        let i_disp = content.find("display_name:").unwrap();
        let i_desc = content.find("description:").unwrap();
        assert!(i_name < i_disp && i_disp < i_desc, "顺序保持 name → display_name → description");
        // 写盘两份一致
        assert_eq!(std::fs::read_to_string(&md).unwrap(), content);
        // 备份目录真的生成了
        assert!(r["backup"].as_str().map(|s| Path::new(s).exists()).unwrap_or(false));

        // 索引与 detail 同步（library 用索引列，不是每次解析文件）
        let d = registry.call(&db, DomainId::Skill, "detail", serde_json::json!({ "id": id })).unwrap();
        assert_eq!(d["name"], "new-name");
        assert_eq!(d["displayName"], "新展示名");
        assert_eq!(d["description"], "新描述");
        assert!(d["content"].as_str().unwrap().contains("new-name"));

        // 清空 display_name → 删除该行；其它不动
        let r2 = registry
            .call(
                &db,
                DomainId::Skill,
                "frontmatter_set",
                serde_json::json!({ "dir": dir, "name": "new-name", "displayName": "", "description": "新描述" }),
            )
            .unwrap();
        let c2 = r2["content"].as_str().unwrap();
        assert!(!c2.contains("display_name:"), "空的可选字段应删行：{c2}");
        let d2 = registry.call(&db, DomainId::Skill, "detail", serde_json::json!({ "id": id })).unwrap();
        assert_eq!(d2["displayName"], "");
        let _ = std::fs::remove_dir_all(&data);
    }

    /// 没有 frontmatter 时新建一段；需要引号的描述加引号；name 空 / 同来源重名要拒绝
    #[test]
    fn frontmatter_set_creates_block_and_validates() {
        let (db, _bus, registry, data) = setup();
        let created = registry
            .call(&db, DomainId::Skill, "create", serde_json::json!({ "name": "plain" }))
            .unwrap();
        let dir = created["dir"].as_str().unwrap().to_string();
        let md = PathBuf::from(&dir).join("SKILL.md");
        std::fs::write(&md, "# 只有正文\n\n第二行\n").unwrap();

        let r = registry
            .call(
                &db,
                DomainId::Skill,
                "frontmatter_set",
                serde_json::json!({
                    "dir": dir, "name": "plain", "displayName": "", "description": "带冒号: 的描述"
                }),
            )
            .unwrap();
        let c = r["content"].as_str().unwrap();
        assert!(c.starts_with("---\nname: plain\n"), "{c}");
        assert!(c.contains("description: \"带冒号: 的描述\""), "{c}");
        assert!(!c.contains("display_name"), "空的可选字段不写：{c}");
        assert!(c.contains("# 只有正文"), "{c}");

        // name 为空 / 全空白
        let err = registry
            .call(&db, DomainId::Skill, "frontmatter_set", serde_json::json!({ "dir": dir, "name": "  " }))
            .unwrap_err();
        assert!(err.to_string().contains("name 不能为空"), "{err}");

        // 同来源下已有同名 → 拒绝
        registry
            .call(&db, DomainId::Skill, "create", serde_json::json!({ "name": "second" }))
            .unwrap();
        let err2 = registry
            .call(&db, DomainId::Skill, "frontmatter_set", serde_json::json!({ "dir": dir, "name": "second" }))
            .unwrap_err();
        assert!(err2.to_string().contains("同名"), "{err2}");

        // 没变化时 changed=false 且不产生备份
        let r3 = registry
            .call(
                &db,
                DomainId::Skill,
                "frontmatter_set",
                serde_json::json!({ "dir": dir, "name": "plain", "displayName": "", "description": "带冒号: 的描述" }),
            )
            .unwrap();
        assert_eq!(r3["changed"], false, "{r3}");
        let _ = std::fs::remove_dir_all(&data);
    }

    fn wait_topic(rx: &mpsc::Receiver<String>, topic: &str, ms: u64) -> bool {
        let mut seen = false;
        for _ in 0..(ms / 10) {
            if let Ok(t) = rx.recv_timeout(std::time::Duration::from_millis(10)) {
                if t == topic {
                    seen = true;
                    break;
                }
            }
        }
        seen
    }

    /// M3 核心：扫描建索引 + 同名聚合（前端选举的数据源）
    #[test]
    fn scan_builds_index() {
        let (db, bus, registry, _data) = setup();
        let (tx, rx) = mpsc::channel::<String>();
        bus.subscribe_all(Box::new(move |t, _p| tx.send(t.to_string()).unwrap()));

        let root = std::env::temp_dir().join(format!("ck-skill-scan-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        make_skill_dir(&root, "alpha", "内容 A");
        make_skill_dir(&root, "beta", "内容 B");

        registry
            .call(&db, DomainId::Skill, "scan", serde_json::json!({ "roots": [root.to_string_lossy()] }))
            .unwrap();
        assert!(wait_topic(&rx, "task.done", 3000), "scan must finish");

        let list = registry.call(&db, DomainId::Skill, "list", serde_json::json!({})).unwrap();
        assert_eq!(list["skills"].as_array().unwrap().len(), 2);
        // 来源里有常驻的「本地技能」（新建技能的落点），外加扫描自动建的那条
        let sources = list["sources"].as_array().unwrap();
        assert_eq!(sources.len(), 2, "sources: {sources:?}");
        assert!(sources.iter().any(|s| s["id"] == "local"), "本地来源应常驻");
        // frontmatter 提到 name
        let names: Vec<&str> = list["skills"].as_array().unwrap().iter().map(|s| s["name"].as_str().unwrap()).collect();
        assert!(names.contains(&"alpha") && names.contains(&"beta"));

        // detail 带 content
        let id = list["skills"][0]["id"].as_str().unwrap();
        let detail = registry
            .call(&db, DomainId::Skill, "detail", serde_json::json!({ "id": id }))
            .unwrap();
        assert!(
            detail["content"].as_str().unwrap().contains("SKILL")
                || !detail["content"].as_str().unwrap().is_empty()
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    /// M3 核心：同步 = 备份 + 写盘 + 日志；重复同步 → skipped
    #[test]
    fn sync_writes_and_skips() {
        let (db, bus, registry, data) = setup();
        let (tx, rx) = mpsc::channel::<String>();
        bus.subscribe_all(Box::new(move |t, _p| tx.send(t.to_string()).unwrap()));

        let src_root = std::env::temp_dir().join(format!("ck-skill-src-{}", std::process::id()));
        let dst_root = std::env::temp_dir().join(format!("ck-skill-dst-{}", std::process::id()));
        make_skill_dir(&src_root, "alpha", "内容 V1");

        registry
            .call(&db, DomainId::Skill, "scan", serde_json::json!({ "roots": [src_root.to_string_lossy()] }))
            .unwrap();

        assert!(wait_topic(&rx, "task.done", 3000), "scan done");


        let list = registry.call(&db, DomainId::Skill, "list", serde_json::json!({})).unwrap();

        // 「本地技能」来源现在恒排第一，扫描来源要从其余来源里找
        let source_id = list["sources"]
            .as_array()
            .unwrap()
            .iter()
            .find(|s| s["id"] != "local")
            .expect("扫描来源应在列表里")["id"]
            .as_str()
            .unwrap()
            .to_string();

        // 建目标来源

        registry
            .call(
                &db,
                DomainId::Skill,
                "source_add",
                serde_json::json!({ "name": "目标Agent", "path": dst_root.to_string_lossy() }),
            )
            .unwrap();

        let list2 = registry.call(&db, DomainId::Skill, "list", serde_json::json!({})).unwrap();
        let target_id = list2["sources"]
            .as_array()
            .unwrap()
            .iter()
            .find(|s| s["name"] == "目标Agent")
            .unwrap()["id"]
            .as_str()
            .unwrap()
            .to_string();

        registry
            .call(
                &db,
                DomainId::Skill,
                "sync",
                serde_json::json!({ "skillName": "alpha", "sourceId": source_id, "targetId": target_id }),
            )
            .unwrap();

        assert!(wait_topic(&rx, "skill.sync.progress", 3000), "sync progress");


        // 目标盘上应有 SKILL.md
        let written = dst_root.join("alpha").join("SKILL.md");
        assert!(written.exists(), "skill file must be written");
        assert!(std::fs::read_to_string(&written).unwrap().contains("内容 V1"));

        // 索引里出现第二个安装点
        let list3 = registry.call(&db, DomainId::Skill, "list", serde_json::json!({})).unwrap();
        assert_eq!(list3["skills"].as_array().unwrap().len(), 2, "two install points");

        // 重复同步 → 内容一致 → skipped（进度事件仍发）
        registry
            .call(
                &db,
                DomainId::Skill,
                "sync",
                serde_json::json!({ "skillName": "alpha", "sourceId": source_id, "targetId": target_id }),
            )
            .unwrap();
        assert!(wait_topic(&rx, "skill.sync.progress", 3000));

        // 备份目录：尚未覆盖时无（首次是新增不是覆盖）
        let backups = data.join("backups");
        let _ = backups;

        let _ = std::fs::remove_dir_all(&src_root);
        let _ = std::fs::remove_dir_all(&dst_root);
    }

    /// M3 核心：卸载进回收站可还原
    #[test]
    fn uninstall_to_trash_and_restore() {
        let (db, _bus, registry, data) = setup();

        let root = std::env::temp_dir().join(format!("ck-skill-del-{}", std::process::id()));
        make_skill_dir(&root, "gamma", "内容 G");

        registry
            .call(&db, DomainId::Skill, "scan", serde_json::json!({ "roots": [root.to_string_lossy()] }))
            .unwrap();
        std::thread::sleep(std::time::Duration::from_millis(300));

        let list = registry.call(&db, DomainId::Skill, "list", serde_json::json!({})).unwrap();
        let id = list["skills"][0]["id"].as_str().unwrap().to_string();

        registry
            .call(&db, DomainId::Skill, "uninstall", serde_json::json!({ "id": id }))
            .unwrap();

        // 盘上目录应消失
        assert!(!root.join("gamma").exists(), "dir moved to trash");
        let list2 = registry.call(&db, DomainId::Skill, "list", serde_json::json!({})).unwrap();
        assert_eq!(list2["skills"].as_array().unwrap().len(), 0, "index row removed");

        // 回收站有条目
        let trash = registry.call(&db, DomainId::Skill, "trash_list", serde_json::json!({})).unwrap();
        let entries = trash["entries"].as_array().unwrap();
        assert_eq!(entries.len(), 1);
        let trash_id = entries[0]["id"].as_str().unwrap().to_string();

        // 还原：目录回到原位
        registry
            .call(&db, DomainId::Skill, "trash_restore", serde_json::json!({ "id": trash_id }))
            .unwrap();
        assert!(root.join("gamma").join("SKILL.md").exists(), "restored");
        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::remove_dir_all(&data);
    }

    /// 来源命名：/.claude/ 路径 → "Claude"（agent_name_for 映射回归）
    #[test]
    fn agent_source_naming() {
        let (db, _bus, registry, data) = setup();
        let home = std::env::temp_dir().join(format!("ck-agent-home-{}", std::process::id()));
        let claude_root = home.join(".claude").join("skills");
        make_skill_dir(&claude_root, "alpha", "内容 A");

        registry
            .call(&db, DomainId::Skill, "scan", serde_json::json!({ "roots": [claude_root.to_string_lossy()] }))
            .unwrap();
        std::thread::sleep(std::time::Duration::from_millis(300));

        let list = registry.call(&db, DomainId::Skill, "list", serde_json::json!({})).unwrap();
        let sources = list["sources"].as_array().unwrap();
        // 跳过常驻的「本地技能」，看扫描建出来的那条
        let scanned = sources
            .iter()
            .find(|s| s["id"] != "local")
            .expect("扫描来源应在列表里");
        assert_eq!(scanned["name"], "Claude", "agent path maps to agent name");

        let _ = std::fs::remove_dir_all(&home);
        let _ = std::fs::remove_dir_all(&data);
    }

    #[test]
    fn maps_known_agents() {
        assert_eq!(
            agent_name_for("C:////Users////me/.claude/skills"),
            Some("Claude")
        );
        assert_eq!(agent_name_for("/home/u/.workbuddy/skills"), Some("WorkBuddy"));
        assert_eq!(agent_name_for("/x/Doubao/skills"), Some("豆包"));
        assert_eq!(agent_name_for("/random/dir"), None);
    }

    /// G-01 ★★ 导入导出往返：export → zip 落盘 → import_zip 写到新来源 + 建索引
    #[test]
    fn export_import_roundtrip() {
        let (db, _bus, registry, data) = setup();

        let src = std::env::temp_dir().join(format!("ck-skill-exp-src-{}", std::process::id()));
        let dst = std::env::temp_dir().join(format!("ck-skill-exp-dst-{}", std::process::id()));
        // 源技能带附件
        let dir = make_skill_dir(&src, "delta", "内容 D");
        std::fs::write(dir.join("assets.txt"), "附件内容").unwrap();

        registry
            .call(&db, DomainId::Skill, "scan", serde_json::json!({ "roots": [src.to_string_lossy()] }))
            .unwrap();
        std::thread::sleep(std::time::Duration::from_millis(300));

        let list = registry.call(&db, DomainId::Skill, "list", serde_json::json!({})).unwrap();
        let sid = list["skills"][0]["id"].as_str().unwrap().to_string();

        // 导出
        let exp = registry
            .call(&db, DomainId::Skill, "export_skill", serde_json::json!({ "id": sid }))
            .unwrap();
        let zip_path = exp["path"].as_str().unwrap().to_string();
        assert!(std::path::Path::new(&zip_path).exists(), "zip written");

        // 目标来源 + 导入预览
        registry
            .call(
                &db,
                DomainId::Skill,
                "source_add",
                serde_json::json!({ "name": "导入目标", "path": dst.to_string_lossy() }),
            )
            .unwrap();
        let list2 = registry.call(&db, DomainId::Skill, "list", serde_json::json!({})).unwrap();
        let tid = list2["sources"]
            .as_array()
            .unwrap()
            .iter()
            .find(|x| x["name"] == "导入目标")
            .unwrap()["id"]
            .as_str()
            .unwrap()
            .to_string();

        let preview = registry
            .call(&db, DomainId::Skill, "import_preview", serde_json::json!({ "path": zip_path }))
            .unwrap();
        assert_eq!(preview["name"], "delta");
        assert_eq!(preview["files"], 2, "SKILL.md + assets.txt");

        // 导入
        let imp = registry
            .call(
                &db,
                DomainId::Skill,
                "import_zip",
                serde_json::json!({ "path": zip_path, "targetId": tid }),
            )
            .unwrap();
        assert_eq!(imp["replaced"], false);
        assert!(dst.join("delta").join("SKILL.md").exists(), "SKILL.md written");
        assert!(dst.join("delta").join("assets.txt").exists(), "attachment written");
        assert!(std::fs::read_to_string(dst.join("delta").join("assets.txt")).unwrap().contains("附件内容"));

        // 索引出现第二个安装点
        let list3 = registry.call(&db, DomainId::Skill, "list", serde_json::json!({})).unwrap();
        assert_eq!(list3["skills"].as_array().unwrap().len(), 2);

        let _ = std::fs::remove_dir_all(&src);
        let _ = std::fs::remove_dir_all(&dst);
        let _ = std::fs::remove_dir_all(&data);
    }

    /// 分类兜底：*_meta.json 里声明的分类要能顶替「未分类」
    #[test]
    fn category_from_meta_json() {
        let (db, bus, registry, data) = setup();
        let (tx, rx) = mpsc::channel::<String>();
        bus.subscribe_all(Box::new(move |t, _p| tx.send(t.to_string()).unwrap()));
        let root = std::env::temp_dir().join(format!("ck-skill-meta-cat-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let dir = make_skill_dir(&root, "gamma", "正文");
        std::fs::write(
            dir.join("_meta.json"),
            r#"{"name":"gamma","category":"写作","tags":["周报"]}"#,
        )
        .unwrap();

        registry
            .call(
                &db,
                DomainId::Skill,
                "scan",
                serde_json::json!({ "roots": [root.to_string_lossy()] }),
            )
            .unwrap();
        assert!(wait_topic(&rx, "task.done", 3000), "scan done");

        let list = registry.call(&db, DomainId::Skill, "list", serde_json::json!({})).unwrap();
        let cat = list["skills"]
            .as_array()
            .unwrap()
            .iter()
            .find(|s| s["name"] == "gamma")
            .unwrap()["category"]
            .as_str()
            .unwrap()
            .to_string();
        assert_eq!(cat, "写作", "meta.json 的分类应生效");

        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::remove_dir_all(&data);
    }

    /// 编辑器目录树：多级文件夹可建、可列、非空拒绝删除；嵌套文件以相对路径出现在 files 里
    #[test]
    fn editor_tree_dirs_and_nested_files() {
        let (db, bus, registry, data) = setup();
        let (tx, rx) = mpsc::channel::<String>();
        bus.subscribe_all(Box::new(move |t, _p| tx.send(t.to_string()).unwrap()));
        let root = std::env::temp_dir().join(format!("ck-skill-tree-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        make_skill_dir(&root, "beta", "正文");

        registry
            .call(
                &db,
                DomainId::Skill,
                "scan",
                serde_json::json!({ "roots": [root.to_string_lossy()] }),
            )
            .unwrap();
        assert!(wait_topic(&rx, "task.done", 3000), "scan done");
        let list = registry.call(&db, DomainId::Skill, "list", serde_json::json!({})).unwrap();
        let skill = &list["skills"][0];
        let id = skill["id"].as_str().unwrap().to_string();
        let dir = skill["dir"].as_str().unwrap().to_string();

        // 一次建多级子文件夹（mkdir -p）
        registry
            .call(
                &db,
                DomainId::Skill,
                "dir_create",
                serde_json::json!({ "dir": dir, "name": "references/drafts" }),
            )
            .unwrap();
        assert!(Path::new(&dir).join("references/drafts").is_dir());

        // 往子目录写文件：save_file 自动补中间目录
        registry
            .call(
                &db,
                DomainId::Skill,
                "save_file",
                serde_json::json!({ "dir": dir, "name": "references/drafts/notes.md", "content": "# 笔记" }),
            )
            .unwrap();

        let d = registry
            .call(&db, DomainId::Skill, "detail", serde_json::json!({ "id": id }))
            .unwrap();
        let names: Vec<String> = d["files"]
            .as_array()
            .unwrap()
            .iter()
            .map(|f| f["name"].as_str().unwrap().to_string())
            .collect();
        assert!(names.contains(&"references/drafts/notes.md".to_string()), "nested file: {names:?}");
        let dirs: Vec<String> = d["dirs"]
            .as_array()
            .unwrap()
            .iter()
            .map(|x| x.as_str().unwrap().to_string())
            .collect();
        assert!(dirs.contains(&"references".to_string()), "dirs: {dirs:?}");
        assert!(dirs.contains(&"references/drafts".to_string()), "dirs: {dirs:?}");

        // 非空目录不许删
        let refused = registry.call(
            &db,
            DomainId::Skill,
            "dir_delete",
            serde_json::json!({ "dir": dir, "name": "references/drafts" }),
        );
        assert!(refused.is_err(), "non-empty dir must be rejected");

        // 删掉文件后就能删空目录
        registry
            .call(
                &db,
                DomainId::Skill,
                "file_delete",
                serde_json::json!({ "dir": dir, "name": "references/drafts/notes.md" }),
            )
            .unwrap();
        registry
            .call(
                &db,
                DomainId::Skill,
                "dir_delete",
                serde_json::json!({ "dir": dir, "name": "references/drafts" }),
            )
            .unwrap();
        assert!(!Path::new(&dir).join("references/drafts").exists());

        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::remove_dir_all(&data);
    }

    /// 新建技能：落本地来源、SKILL.md 带 frontmatter、同名被拒、detail 能打开
    #[test]
    fn create_local_skill() {
        let (db, _bus, registry, data) = setup();

        let made = registry
            .call(
                &db,
                DomainId::Skill,
                "create",
                serde_json::json!({ "name": "周报生成", "description": "从工作日志生成结构化周报" }),
            )
            .unwrap();
        let dir = made["dir"].as_str().unwrap().to_string();
        assert_eq!(made["sourceId"], "local", "新技能应落在本地来源");
        assert_eq!(
            Path::new(&dir).file_name().map(|s| s.to_string_lossy().to_string()),
            Some("周报生成".to_string()),
            "目录名应来自技能名：{dir}"
        );
        assert_eq!(
            Path::new(&dir).parent().and_then(|p| p.file_name()).map(|s| s.to_string_lossy().to_string()),
            Some("skills".to_string()),
            "本地技能应落在 data/skills 下：{dir}"
        );
        let md = std::fs::read_to_string(Path::new(&dir).join("SKILL.md")).unwrap();
        assert!(md.starts_with("---\nname: 周报生成"), "frontmatter 缺失：{md}");
        assert!(md.contains("description: 从工作日志生成结构化周报"), "描述应写进 frontmatter：{md}");

        let list = registry.call(&db, DomainId::Skill, "list", serde_json::json!({})).unwrap();
        let sources = list["sources"].as_array().unwrap();
        assert!(
            sources.iter().any(|s| s["id"] == "local" && s["name"] == "本地技能" && s["readonly"] == false),
            "本地来源应存在且可写：{sources:?}"
        );
        assert_eq!(list["localSourceId"], "local");
        let hit = list["skills"]
            .as_array()
            .unwrap()
            .iter()
            .find(|s| s["name"] == "周报生成")
            .expect("新技能应在索引里");
        assert_eq!(hit["sourceId"], "local");

        // 编辑器打开依赖 detail
        let detail = registry
            .call(&db, DomainId::Skill, "detail", serde_json::json!({ "id": hit["id"] }))
            .unwrap();
        assert_eq!(detail["files"][0]["name"], "SKILL.md");

        // 同名（忽略大小写）再建 → 拒绝
        let again = registry.call(
            &db,
            DomainId::Skill,
            "create",
            serde_json::json!({ "name": "周报生成" }),
        );
        assert!(again.is_err(), "本地同名技能应被拒绝");

        // 目录名冲突但技能名不同（slug 相同）→ 自动加序号
        let no_space = registry
            .call(&db, DomainId::Skill, "create", serde_json::json!({ "name": "周报/生成2" }));
        assert!(no_space.is_err(), "技能名含路径分隔符应被拒绝");

        let _ = std::fs::remove_dir_all(&data);
    }

    /// 嵌套空目录可整棵删掉；只要有任何文件就拒绝，且文件不能被误删
    #[test]
    fn dir_delete_handles_nested_empty_tree() {
        let (db, bus, registry, data) = setup();
        let (tx, rx) = mpsc::channel::<String>();
        bus.subscribe_all(Box::new(move |t, _p| tx.send(t.to_string()).unwrap()));
        // ⚠ 目录名必须各自唯一：cargo test 多线程并行，与 uninstall_to_trash_and_restore
        // 共用 ck-skill-del-{pid} 时会互相删对方的根目录，表现为偶发「dir moved to trash」失败
        let root = std::env::temp_dir().join(format!("ck-skill-del-nested-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        make_skill_dir(&root, "delta", "正文 D");
        registry
            .call(
                &db,
                DomainId::Skill,
                "scan",
                serde_json::json!({ "roots": [root.to_string_lossy()] }),
            )
            .unwrap();
        assert!(wait_topic(&rx, "task.done", 3000), "scan done");

        let list = registry.call(&db, DomainId::Skill, "list", serde_json::json!({})).unwrap();
        let dir = list["skills"][0]["dir"].as_str().unwrap().to_string();

        // 三层空目录：a/b/c
        for name in ["a", "a/b", "a/b/c"] {
            registry
                .call(&db, DomainId::Skill, "dir_create", serde_json::json!({ "dir": dir, "name": name }))
                .unwrap();
        }
        assert!(Path::new(&dir).join("a/b/c").is_dir());
        registry
            .call(&db, DomainId::Skill, "dir_delete", serde_json::json!({ "dir": dir, "name": "a" }))
            .unwrap();
        assert!(!Path::new(&dir).join("a").exists(), "整棵空目录应被删掉");

        // 有文件的目录：拒绝，且文件必须还在
        for name in ["x", "x/y"] {
            registry
                .call(&db, DomainId::Skill, "dir_create", serde_json::json!({ "dir": dir, "name": name }))
                .unwrap();
        }
        registry
            .call(
                &db,
                DomainId::Skill,
                "save_file",
                serde_json::json!({ "dir": dir, "name": "x/y/keep.md", "content": "别删我" }),
            )
            .unwrap();
        let err = registry.call(
            &db,
            DomainId::Skill,
            "dir_delete",
            serde_json::json!({ "dir": dir, "name": "x" }),
        );
        assert!(err.is_err(), "含文件的目录应拒绝删除");
        assert!(Path::new(&dir).join("x/y/keep.md").is_file(), "拒绝时不能动文件");

        // 只删掉文件后，整棵又能删
        registry
            .call(&db, DomainId::Skill, "file_delete", serde_json::json!({ "dir": dir, "name": "x/y/keep.md" }))
            .unwrap();
        registry
            .call(&db, DomainId::Skill, "dir_delete", serde_json::json!({ "dir": dir, "name": "x" }))
            .unwrap();
        assert!(!Path::new(&dir).join("x").exists());

        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::remove_dir_all(&data);
    }

    /// 重命名：文件改名、目录改名（连带里面的内容）、重名拒绝、SKILL.md 保护
    #[test]
    fn rename_file_and_dir() {
        let (db, _bus, registry, data) = setup();
        let root = std::env::temp_dir().join(format!("ck-skill-rename-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        make_skill_dir(&root, "gamma", "内容 G");
        registry
            .call(&db, DomainId::Skill, "scan", serde_json::json!({ "roots": [root.to_string_lossy()] }))
            .unwrap();
        std::thread::sleep(std::time::Duration::from_millis(300));

        let dir = root.join("gamma").to_string_lossy().to_string();

        // 建个文件再改名
        registry
            .call(&db, DomainId::Skill, "save_file", serde_json::json!({ "dir": dir, "name": "草稿.md", "content": "# 草稿" }))
            .unwrap();
        registry
            .call(&db, DomainId::Skill, "rename", serde_json::json!({ "dir": dir, "from": "草稿.md", "to": "notes.md" }))
            .unwrap();
        assert!(!Path::new(&dir).join("草稿.md").exists());
        assert!(Path::new(&dir).join("notes.md").is_file());

        // 目录改名，里面的文件跟着走
        registry
            .call(&db, DomainId::Skill, "dir_create", serde_json::json!({ "dir": dir, "name": "旧目录" }))
            .unwrap();
        registry
            .call(&db, DomainId::Skill, "save_file", serde_json::json!({ "dir": dir, "name": "旧目录/a.md", "content": "a" }))
            .unwrap();
        registry
            .call(&db, DomainId::Skill, "rename", serde_json::json!({ "dir": dir, "from": "旧目录", "to": "新目录" }))
            .unwrap();
        assert!(Path::new(&dir).join("新目录/a.md").is_file());

        // 重名 / 非法路径 / SKILL.md 都应被挡
        assert!(
            registry
                .call(&db, DomainId::Skill, "rename", serde_json::json!({ "dir": dir, "from": "notes.md", "to": "新目录" }))
                .is_err(),
            "目标已存在应拒绝"
        );
        assert!(
            registry
                .call(&db, DomainId::Skill, "rename", serde_json::json!({ "dir": dir, "from": "notes.md", "to": "../逃逸.md" }))
                .is_err(),
            "跳出技能根应拒绝"
        );
        assert!(
            registry
                .call(&db, DomainId::Skill, "rename", serde_json::json!({ "dir": dir, "from": "SKILL.md", "to": "README.md" }))
                .is_err(),
            "SKILL.md 不能改名"
        );

        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::remove_dir_all(&data);
    }
}
