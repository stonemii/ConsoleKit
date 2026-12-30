//! 安装 / 部署 / 卸载 / 漂移（M2）。
//!
//! 三条设计约束（规格 §4）：
//! 1. **只给赢家写**：先算每个目标路径的胜者，再落盘。不做"先写后覆盖"。
//! 2. **卸载靠清单**：`mods_file` 记录每个 MOD 会落地哪些路径；删之前先确认这路径是我们清单里的。
//! 3. **硬链接要求同卷**：跨盘（EXDEV）自动降级复制，并如实回报降级了几个。

use std::collections::{BTreeMap, HashMap};
use std::io::Read;
use std::path::{Path, PathBuf};

use ck_kernel::KernelError;

/// 兜底的目标根目录（各游戏的权威列表在 `game.rs` 里，这里只在没传时用）
pub const KNOWN_ROOTS: &[&str] = &[
    "archive", "r6", "bin", "red4ext", "mods", "engine", "tools", "user",
];

/// 路径规范化：反斜杠转正斜杠、去掉开头的 `/` 与 `./`、拒绝 `..`
pub fn sanitize_rel(raw: &str) -> Option<String> {
    let p = raw.replace('\\', "/");
    let p = p.trim_start_matches('/').trim_start_matches("./");
    if p.is_empty() || p.contains("..") {
        return None;
    }
    // 盘符与协议头都要挡掉
    if p.len() > 1 && p.as_bytes()[1] == b':' {
        return None;
    }
    Some(p.to_string())
}

/// 压缩包里常见「外面套一层 <MOD 名>/」：若所有条目共享同一个顶层目录，
/// 且这个目录不是已知游戏根，就把这层剥掉。
pub fn strip_wrapper(paths: &[String], roots: &[&str]) -> (Vec<String>, Option<String>) {
    let Some(first) = paths.first() else {
        return (Vec::new(), None);
    };
    let Some(top) = first.split('/').next().filter(|s| !s.is_empty()) else {
        return (paths.to_vec(), None);
    };
    let all_share = paths
        .iter()
        .all(|p| p.split('/').next().map(|t| t == top).unwrap_or(false));
    // 顶层本身就是文件（没有目录层）时不算 wrapper
    let has_dir = paths.iter().any(|p| p.starts_with(&format!("{top}/")));
    let known = if roots.is_empty() { KNOWN_ROOTS } else { roots };
    if !all_share || !has_dir || known.contains(&top.to_lowercase().as_str()) {
        return (paths.to_vec(), None);
    }
    let stripped = paths
        .iter()
        .filter_map(|p| p.strip_prefix(&format!("{top}/")).map(|s| s.to_string()))
        .collect();
    (stripped, Some(top.to_string()))
}

/// 文件内容的廉价指纹（FNV-1a 64）：只用于漂移检测，不做安全用途
pub fn fnv1a64(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in bytes {
        h ^= *b as u64;
        h = h.wrapping_mul(0x1000_0000_01b3);
    }
    h
}

pub fn fnv_file(path: &Path) -> std::io::Result<u64> {
    let mut f = std::fs::File::open(path)?;
    let mut buf = vec![0u8; 64 * 1024];
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        for b in &buf[..n] {
            h ^= *b as u64;
            h = h.wrapping_mul(0x1000_0000_01b3);
        }
    }
    Ok(h)
}

#[derive(Debug, Clone)]
pub struct PlannedFile {
    pub rel: String,
    pub size: u64,
    pub hash: String,
}

/// 读 zip 目录：返回（规范化后的相对路径, 解压后大小, 被剥掉的 wrapper 目录）
pub fn inspect_zip(
    zip_path: &Path,
    roots: &[&str],
) -> Result<(Vec<PlannedFile>, Option<String>), KernelError> {
    let f = std::fs::File::open(zip_path)
        .map_err(|e| KernelError::Module(format!("打开压缩包失败：{e}")))?;
    let mut zip = zip::ZipArchive::new(f)
        .map_err(|e| KernelError::Module(format!("不是有效的 zip：{e}")))?;

    let mut names = Vec::new();
    let mut sizes = Vec::new();
    for i in 0..zip.len() {
        let entry = zip
            .by_index(i)
            .map_err(|e| KernelError::Module(format!("读取压缩包条目失败：{e}")))?;
        if entry.is_dir() {
            continue;
        }
        let raw = entry.name().to_string();
        if let Some(rel) = sanitize_rel(&raw) {
            names.push(rel);
            sizes.push(entry.size());
        }
    }
    let (stripped, wrapper) = strip_wrapper(&names, roots);
    let size_map: HashMap<&str, u64> = names
        .iter()
        .zip(sizes.iter())
        .map(|(n, s)| (n.as_str(), *s))
        .collect();
    let files = stripped
        .into_iter()
        .map(|rel| PlannedFile {
            size: *size_map.get(rel.as_str()).unwrap_or(&0),
            rel,
            hash: String::new(),
        })
        .collect();
    Ok((files, wrapper))
}

/// 解压到 staging 目录（返回落地的文件清单，含内容指纹）。
/// `on_progress(已处理文件数, 总文件数)` 用于前端展示真实解压进度。
pub fn extract_zip(
    zip_path: &Path,
    dest: &Path,
    wrapper: Option<&str>,
    on_progress: &mut dyn FnMut(usize, usize),
) -> Result<Vec<PlannedFile>, KernelError> {
    let f = std::fs::File::open(zip_path)
        .map_err(|e| KernelError::Module(format!("打开压缩包失败：{e}")))?;
    let mut zip = zip::ZipArchive::new(f)
        .map_err(|e| KernelError::Module(format!("不是有效的 zip：{e}")))?;
    std::fs::create_dir_all(dest)
        .map_err(|e| KernelError::Module(format!("创建 staging 失败：{e}")))?;

    // 先数一遍会落地的条目数，进度才有真实分母
    let w_prefix = wrapper.map(|w| format!("{w}/"));
    let mut total = 0usize;
    for i in 0..zip.len() {
        let entry = zip
            .by_index(i)
            .map_err(|e| KernelError::Module(format!("读取压缩包条目失败：{e}")))?;
        if entry.is_dir() {
            continue;
        }
        if let Some(rel) = sanitize_rel(entry.name()) {
            if w_prefix.as_deref().is_none_or(|p| rel.starts_with(p)) {
                total += 1;
            }
        }
    }

    let mut out = Vec::new();
    let mut done = 0usize;
    on_progress(0, total);
    for i in 0..zip.len() {
        let mut entry = zip
            .by_index(i)
            .map_err(|e| KernelError::Module(format!("读取压缩包条目失败：{e}")))?;
        if entry.is_dir() {
            continue;
        }
        let Some(mut rel) = sanitize_rel(entry.name()) else {
            continue;
        };
        if let Some(w) = wrapper {
            match rel.strip_prefix(&format!("{w}/")) {
                Some(s) => rel = s.to_string(),
                None => continue,
            }
        }
        let target = dest.join(&rel);
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| KernelError::Module(format!("创建目录失败：{e}")))?;
        }
        let mut buf = Vec::with_capacity(entry.size() as usize);
        entry
            .read_to_end(&mut buf)
            .map_err(|e| KernelError::Module(format!("解压 {rel} 失败：{e}")))?;
        std::fs::write(&target, &buf)
            .map_err(|e| KernelError::Module(format!("写入 {rel} 失败：{e}")))?;
        out.push(PlannedFile {
            rel,
            size: buf.len() as u64,
            hash: format!("{:016x}", fnv1a64(&buf)),
        });
        done += 1;
        on_progress(done, total.max(done));
    }
    Ok(out)
}


/// 压缩包类型：按扩展名 + 魔数双判（扩展名可以骗人）
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArchiveKind {
    Zip,
    SevenZ,
}

pub fn detect_kind(path: &Path) -> Result<ArchiveKind, KernelError> {
    let mut head = [0u8; 8];
    let n = std::fs::File::open(path)
        .and_then(|mut f| f.read(&mut head))
        .map_err(|e| KernelError::Module(format!("打开压缩包失败：{e}")))?;
    let h = &head[..n];
    if h.starts_with(b"7z\xBC\xAF\x27\x1C") {
        return Ok(ArchiveKind::SevenZ);
    }
    if h.starts_with(b"PK\x03\x04") || h.starts_with(b"PK\x05\x06") {
        return Ok(ArchiveKind::Zip);
    }
    let ext = path
        .extension()
        .map(|e| e.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    match ext.as_str() {
        "7z" => Ok(ArchiveKind::SevenZ),
        "zip" => Ok(ArchiveKind::Zip),
        "rar" => Err(KernelError::Module(
            "rar 暂不支持：请解压后重新打包为 zip 或 7z".into(),
        )),
        other => Err(KernelError::Module(format!(
            "不认识的压缩格式（.{other}）：请用 zip 或 7z"
        ))),
    }
}

/// 7z 的条目列表（与 inspect_zip 对齐：剥壳前的相对路径 + 原始大小）
fn sevenz_entries(path: &Path) -> Result<Vec<(String, u64)>, KernelError> {
    use sevenz_rust::{Password, SevenZReader};
    let reader = SevenZReader::open(path, Password::empty())
        .map_err(|e| KernelError::Module(format!("不是有效的 7z：{e}")))?;
    let mut out = Vec::new();
    for entry in reader.archive().files.iter() {
        if entry.is_directory() {
            continue;
        }
        if let Some(rel) = sanitize_rel(entry.name()) {
            out.push((rel, entry.size()));
        }
    }
    Ok(out)
}

/// 统一的"看一眼"入口：zip / 7z 都走这里
pub fn inspect_archive(
    path: &Path,
    roots: &[&str],
) -> Result<(Vec<PlannedFile>, Option<String>), KernelError> {
    match detect_kind(path)? {
        ArchiveKind::Zip => inspect_zip(path, roots),
        ArchiveKind::SevenZ => {
            let entries = sevenz_entries(path)?;
            let names: Vec<String> = entries.iter().map(|(n, _)| n.clone()).collect();
            let size_map: HashMap<String, u64> = entries.into_iter().collect();
            let (stripped, wrapper) = strip_wrapper(&names, roots);
            let files = stripped
                .into_iter()
                .map(|rel| PlannedFile {
                    size: *size_map.get(&rel).unwrap_or(&0),
                    rel,
                    hash: String::new(),
                })
                .collect();
            Ok((files, wrapper))
        }
    }
}

/// 统一的解压入口
pub fn extract_archive(
    path: &Path,
    dest: &Path,
    wrapper: Option<&str>,
    on_progress: &mut dyn FnMut(usize, usize),
) -> Result<Vec<PlannedFile>, KernelError> {
    match detect_kind(path)? {
        ArchiveKind::Zip => extract_zip(path, dest, wrapper, on_progress),
        ArchiveKind::SevenZ => extract_sevenz(path, dest, wrapper, on_progress),
    }
}

fn extract_sevenz(
    path: &Path,
    dest: &Path,
    wrapper: Option<&str>,
    on_progress: &mut dyn FnMut(usize, usize),
) -> Result<Vec<PlannedFile>, KernelError> {
    use sevenz_rust::{Password, SevenZReader};
    let mut reader = SevenZReader::open(path, Password::empty())
        .map_err(|e| KernelError::Module(format!("不是有效的 7z：{e}")))?;
    std::fs::create_dir_all(dest)
        .map_err(|e| KernelError::Module(format!("创建 staging 失败：{e}")))?;

    // 与 zip 一致：先按归档条目数算真实分母（目录 / wrapper 外的条目不计数）
    let w_prefix = wrapper.map(|w| format!("{w}/"));
    let total = reader
        .archive()
        .files
        .iter()
        .filter(|e| {
            if e.is_directory() {
                return false;
            }
            sanitize_rel(e.name())
                .is_some_and(|rel| w_prefix.as_deref().is_none_or(|p| rel.starts_with(p)))
        })
        .count();
    let mut done = 0usize;
    on_progress(0, total);

    let mut out = Vec::new();
    reader
        .for_each_entries(|entry, rd| {
            if entry.is_directory() {
                return Ok(true);
            }
            let Some(mut rel) = sanitize_rel(entry.name()) else {
                return Ok(true);
            };
            if let Some(w) = wrapper {
                match rel.strip_prefix(&format!("{w}/")) {
                    Some(s) => rel = s.to_string(),
                    None => return Ok(true),
                }
            }
            let target = dest.join(&rel);
            if let Some(parent) = target.parent() {
                std::fs::create_dir_all(parent).map_err(|e| {
                    sevenz_rust::Error::Other(format!("创建目录失败：{e}").into())
                })?;
            }
            let mut buf = Vec::with_capacity(entry.size() as usize);
            std::io::Read::read_to_end(rd, &mut buf)
                .map_err(|e| sevenz_rust::Error::Other(format!("解压 {rel} 失败：{e}").into()))?;
            std::fs::write(&target, &buf).map_err(|e| {
                sevenz_rust::Error::Other(format!("写入 {rel} 失败：{e}").into())
            })?;
            out.push(PlannedFile {
                rel,
                size: buf.len() as u64,
                hash: format!("{:016x}", fnv1a64(&buf)),
            });
            done += 1;
            on_progress(done, total.max(done));
            Ok(true)
        })
        .map_err(|e| KernelError::Module(format!("解压 7z 失败：{e}")))?;
    Ok(out)
}

/// 部署计划：每个目标路径的候选（按优先级升序）与胜者
pub struct Plan {
    /// rel_path → 候选列表（第 0 个是胜者）
    pub targets: BTreeMap<String, Vec<Candidate>>,
}

#[derive(Debug, Clone)]
pub struct Candidate {
    pub mod_id: String,
    pub mod_name: String,
    /// 生效顺序下标（0 最早；由覆盖规则 + 名称基准决定，与列表展示顺序无关）
    pub order: i64,
    pub src: PathBuf,
    pub size: u64,
    pub hash: String,
}

impl Plan {
    pub fn conflicts(&self) -> impl Iterator<Item = (&String, &Vec<Candidate>)> {
        self.targets.iter().filter(|(_, c)| c.len() > 1)
    }

    pub fn winners(&self) -> impl Iterator<Item = (&String, &Candidate)> {
        self.targets.iter().filter_map(|(rel, c)| c.first().map(|w| (rel, w)))
    }

    /// 每个 MOD 的「覆盖 / 被覆盖」计数（UI 用）
    pub fn mod_counts(&self) -> BTreeMap<String, (u32, u32)> {
        let mut out: BTreeMap<String, (u32, u32)> = BTreeMap::new();
        for cands in self.targets.values() {
            if cands.len() < 2 {
                continue;
            }
            for (i, c) in cands.iter().enumerate() {
                let e = out.entry(c.mod_id.clone()).or_insert((0, 0));
                if i > 0 {
                    e.0 += 1; // 它覆盖了别人
                }
                if i > 0 {
                    // 被覆盖：胜者之外的都是被覆盖
                    let _ = &c.mod_name;
                }
            }
            // 除胜者外都算"被覆盖"
            for c in cands.iter().skip(1) {
                out.entry(c.mod_id.clone()).or_insert((0, 0)).1 += 1;
            }
        }
        out
    }
}
