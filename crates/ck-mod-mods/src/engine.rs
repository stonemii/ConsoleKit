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
    /// RAR：专有格式，交给系统里的 7-Zip / UnRAR / tar（libarchive）解
    Rar,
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
    // RAR4: Rar!\x1A\x07\x00；RAR5: Rar!\x1A\x07\x01\x00
    if h.starts_with(b"Rar!\x1A\x07") {
        return Ok(ArchiveKind::Rar);
    }
    let ext = path
        .extension()
        .map(|e| e.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    match ext.as_str() {
        "7z" => Ok(ArchiveKind::SevenZ),
        "zip" => Ok(ArchiveKind::Zip),
        "rar" => Ok(ArchiveKind::Rar),
        other => Err(KernelError::Module(format!(
            "不认识的压缩格式（.{other}）：请用 zip / 7z / rar"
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

/// 统一的"看一眼"入口：zip / 7z / rar 都走这里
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
        ArchiveKind::Rar => inspect_rar(path, roots),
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
        ArchiveKind::Rar => extract_rar(path, dest, wrapper, on_progress),
    }
}

// ---------------------------------------------------------------------------
// RAR：没有纯 Rust 的开源解压实现，统一走系统工具（7-Zip / UnRAR / tar）
// Windows 10+ 与 macOS 自带的 tar 都是 libarchive（bsdtar），能直接读 rar/rar5。
// ---------------------------------------------------------------------------

#[derive(Clone)]
enum RarTool {
    SevenZip(String),
    Unrar(String),
    Tar(String),
}

#[cfg(windows)]
fn rar_command(program: &str) -> std::process::Command {
    use std::os::windows::process::CommandExt;
    let mut c = std::process::Command::new(program);
    // GUI 应用调用外部工具时不要弹出控制台黑窗
    c.creation_flags(0x0800_0000);
    c
}
#[cfg(not(windows))]
fn rar_command(program: &str) -> std::process::Command {
    std::process::Command::new(program)
}

fn rar_tools() -> Vec<RarTool> {
    let mut v = Vec::new();
    #[cfg(windows)]
    {
        for env in ["ProgramFiles", "ProgramFiles(x86)"] {
            if let Ok(pf) = std::env::var(env) {
                v.push(RarTool::SevenZip(format!("{pf}\\7-Zip\\7z.exe")));
                v.push(RarTool::Unrar(format!("{pf}\\WinRAR\\UnRAR.exe")));
            }
        }
        for exe in ["7z.exe", "7za.exe", "7zz.exe"] {
            v.push(RarTool::SevenZip(exe.into()));
        }
        v.push(RarTool::Unrar("unrar.exe".into()));
        // ⚠ 必须用 System32 的 bsdtar（libarchive，能读 rar/rar5）：
        // PATH 里如果装了 Git，裸 `tar` 会先命中 GNU tar（不支持 rar）
        let sys_root = std::env::var("SystemRoot").unwrap_or_else(|_| "C:\\Windows".into());
        v.push(RarTool::Tar(format!("{sys_root}\\System32\\tar.exe")));
        v.push(RarTool::Tar("tar.exe".into()));
    }
    #[cfg(not(windows))]
    {
        for exe in ["7z", "7zz", "7za"] {
            v.push(RarTool::SevenZip(exe.into()));
        }
        v.push(RarTool::Unrar("unrar".into()));
        // macOS 的 /usr/bin/tar 是 bsdtar（libarchive），能读 rar
        v.push(RarTool::Tar("/usr/bin/tar".into()));
        v.push(RarTool::Tar("tar".into()));
    }
    v
}

fn run_rar_tool(program: &str, args: &[String]) -> Result<String, KernelError> {
    let out = rar_command(program)
        .args(args)
        .stdin(std::process::Stdio::null())
        .output()
        .map_err(|e| KernelError::Module(format!("{program}: {e}")))?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).to_string())
    } else {
        let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
        let msg: String = if err.is_empty() {
            format!("退出码 {}", out.status.code().unwrap_or(-1))
        } else {
            err.chars().take(300).collect()
        };
        Err(KernelError::Module(format!("{program} 失败：{msg}")))
    }
}

/// 从 `7z l -slt` 输出里解析条目（路径 + 大小，跳过目录）
fn parse_7z_slt(out: &str) -> Vec<(String, u64)> {
    let mut entries = Vec::new();
    let mut in_entries = false;
    let mut path: Option<String> = None;
    let mut size = 0u64;
    let mut dir = false;
    for raw in out.lines() {
        let line = raw.trim_end_matches('\r');
        let t = line.trim();
        if !in_entries {
            if t.starts_with("----------") {
                in_entries = true;
            }
            continue;
        }
        if t.is_empty() {
            if let Some(p) = path.take() {
                if !p.is_empty() && !dir {
                    entries.push((p, size));
                }
            }
            size = 0;
            dir = false;
            continue;
        }
        if let Some(rest) = t.strip_prefix("Path = ") {
            path = Some(rest.to_string());
        } else if let Some(rest) = t.strip_prefix("Size = ") {
            size = rest.trim().parse::<u64>().unwrap_or(0);
        } else if t == "Folder = +" {
            dir = true;
        } else if let Some(rest) = t.strip_prefix("Attributes = ") {
            if rest.trim_start().starts_with('D') {
                dir = true;
            }
        }
    }
    if let Some(p) = path {
        if !p.is_empty() && !dir {
            entries.push((p, size));
        }
    }
    entries
}

fn rar_list_with(tool: &RarTool, path: &Path) -> Result<Vec<(String, u64)>, KernelError> {
    let p = path.to_string_lossy().to_string();
    match tool {
        RarTool::SevenZip(exe) => {
            let out = run_rar_tool(
                exe,
                &["l".into(), "-slt".into(), "-p-".into(), p],
            )?;
            Ok(parse_7z_slt(&out))
        }
        RarTool::Unrar(exe) => {
            let out = run_rar_tool(exe, &["lb".into(), "-p-".into(), p])?;
            Ok(out
                .lines()
                .map(|l| l.trim_end_matches('\r').to_string())
                .filter(|l| !l.trim().is_empty() && !l.ends_with('/') && !l.ends_with('\\'))
                .map(|l| (l, 0))
                .collect())
        }
        RarTool::Tar(exe) => {
            let out = run_rar_tool(exe, &["-tf".into(), p])?;
            Ok(out
                .lines()
                .map(|l| l.trim_end_matches('\r').to_string())
                .filter(|l| !l.trim().is_empty() && !l.ends_with('/'))
                .map(|l| (l, 0))
                .collect())
        }
    }
}

fn rar_list(path: &Path) -> Result<Vec<(String, u64)>, KernelError> {
    let mut last = String::new();
    for tool in rar_tools() {
        match rar_list_with(&tool, path) {
            Ok(v) => return Ok(v),
            Err(e) => last = e.to_string(),
        }
    }
    Err(KernelError::Module(format!(
        "读取 rar 失败：系统里没有可用的解压工具（需要 7-Zip、WinRAR/UnRAR 或系统自带的 tar）。{last}"
    )))
}

fn inspect_rar(
    path: &Path,
    roots: &[&str],
) -> Result<(Vec<PlannedFile>, Option<String>), KernelError> {
    let entries = rar_list(path)?;
    let mut names = Vec::new();
    let mut sizes = Vec::new();
    for (raw, sz) in entries {
        if let Some(rel) = sanitize_rel(&raw) {
            names.push(rel);
            sizes.push(sz);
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

fn rar_extract_with(tool: &RarTool, path: &Path, dest: &Path) -> Result<(), KernelError> {
    std::fs::create_dir_all(dest)
        .map_err(|e| KernelError::Module(format!("创建 staging 失败：{e}")))?;
    let p = path.to_string_lossy().to_string();
    let d = dest.to_string_lossy().to_string();
    match tool {
        RarTool::SevenZip(exe) => {
            // -o 与目录必须连在一起
            run_rar_tool(
                exe,
                &[
                    "x".into(),
                    "-y".into(),
                    "-p-".into(),
                    format!("-o{d}"),
                    p,
                ],
            )?;
        }
        RarTool::Unrar(exe) => {
            let target = if d.ends_with(std::path::MAIN_SEPARATOR) {
                d
            } else {
                format!("{d}{}", std::path::MAIN_SEPARATOR)
            };
            run_rar_tool(
                exe,
                &["x".into(), "-o+".into(), "-p-".into(), "-y".into(), p, target],
            )?;
        }
        RarTool::Tar(exe) => {
            run_rar_tool(exe, &["-xf".into(), p, "-C".into(), d])?;
        }
    }
    Ok(())
}

fn collect_rel_files(base: &Path, dir: &Path, out: &mut Vec<String>) -> Result<(), KernelError> {
    let rd = std::fs::read_dir(dir)
        .map_err(|e| KernelError::Module(format!("读取解压目录失败：{e}")))?;
    for entry in rd.flatten() {
        let p = entry.path();
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        if ft.is_dir() {
            collect_rel_files(base, &p, out)?;
        } else if ft.is_file() {
            if let Ok(rel) = p.strip_prefix(base) {
                let s = rel.to_string_lossy().replace('\\', "/");
                if sanitize_rel(&s).is_some() {
                    out.push(s);
                }
            }
        }
    }
    Ok(())
}

/// 扫描外部工具刚解压出来的文件，算指纹并按 wrapper 上移一层。
fn collect_extracted(
    dest: &Path,
    wrapper: Option<&str>,
    on_progress: &mut dyn FnMut(usize, usize),
) -> Result<Vec<PlannedFile>, KernelError> {
    let (base, wrapped) = match wrapper {
        Some(w) => {
            let b = dest.join(w);
            if b.is_dir() {
                (b, true)
            } else {
                // 顶层目录名大小写可能和列表里不同
                let low = w.to_lowercase();
                let found = std::fs::read_dir(dest).ok().and_then(|rd| {
                    rd.flatten()
                        .find(|e| {
                            e.path().is_dir()
                                && e.file_name().to_string_lossy().to_lowercase() == low
                        })
                        .map(|e| e.path())
                });
                match found {
                    Some(p) => (p, true),
                    None => {
                        // 列表里的顶层目录名可能因编码/大小写对不上；若解压结果只有一个顶层目录且根下没有文件，
                        // 就把它当作 wrapper 剥掉，避免把壳目录一起装进 MOD 库
                        let mut dirs: Vec<PathBuf> = Vec::new();
                        let mut root_files = false;
                        if let Ok(rd) = std::fs::read_dir(dest) {
                            for e in rd.flatten() {
                                if e.path().is_dir() {
                                    dirs.push(e.path());
                                } else {
                                    root_files = true;
                                }
                            }
                        }
                        if dirs.len() == 1 && !root_files {
                            (dirs.remove(0), true)
                        } else {
                            (dest.to_path_buf(), false)
                        }
                    }
                }
            }
        }
        None => (dest.to_path_buf(), false),
    };

    let mut rels = Vec::new();
    collect_rel_files(&base, &base, &mut rels)?;
    rels.sort();
    let total = rels.len();
    on_progress(0, total);

    let mut out = Vec::with_capacity(total);
    let mut done = 0usize;
    for rel in rels {
        let src = base.join(&rel);
        let size = std::fs::metadata(&src).map(|m| m.len()).unwrap_or(0);
        let hash = format!(
            "{:016x}",
            fnv_file(&src).map_err(|e| KernelError::Module(format!("读取解压文件失败：{e}")))?
        );
        if wrapped {
            let target = dest.join(&rel);
            if let Some(parent) = target.parent() {
                std::fs::create_dir_all(parent)
                    .map_err(|e| KernelError::Module(format!("创建目录失败：{e}")))?;
            }
            if src != target && std::fs::rename(&src, &target).is_err() {
                std::fs::copy(&src, &target)
                    .map_err(|e| KernelError::Module(format!("移动解压文件失败：{e}")))?;
                let _ = std::fs::remove_file(&src);
            }
        }
        out.push(PlannedFile { rel, size, hash });
        done += 1;
        on_progress(done, total.max(done));
    }

    if wrapped {
        let _ = std::fs::remove_dir_all(&base);
        // 清掉 wrapper 残留的空目录 / 空顶层目录
        if let Ok(rd) = std::fs::read_dir(dest) {
            for e in rd.flatten() {
                if e.path().is_dir() {
                    let _ = std::fs::remove_dir(e.path());
                }
            }
        }
    }
    Ok(out)
}

fn extract_rar(
    path: &Path,
    dest: &Path,
    wrapper: Option<&str>,
    on_progress: &mut dyn FnMut(usize, usize),
) -> Result<Vec<PlannedFile>, KernelError> {
    let mut last = String::new();
    let mut ok = false;
    for tool in rar_tools() {
        let _ = std::fs::remove_dir_all(dest);
        match rar_extract_with(&tool, path, dest) {
            Ok(()) => {
                ok = true;
                break;
            }
            Err(e) => last = e.to_string(),
        }
    }
    if !ok {
        return Err(KernelError::Module(format!(
            "解压 rar 失败：系统里没有可用的解压工具（需要 7-Zip、WinRAR/UnRAR 或系统自带的 tar）。{last}"
        )));
    }
    let files = collect_extracted(dest, wrapper, on_progress)?;
    if files.is_empty() {
        let _ = std::fs::remove_dir_all(dest);
        return Err(KernelError::Module("rar 里没有可解压的文件".into()));
    }
    Ok(files)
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
            // 胜者（第 0 个）才是覆盖方：每个同路径冲突算覆盖 1 个文件
            //（之前把所有 i>0 的候选也当成覆盖方，导致被覆盖的 MOD 同时显示「覆盖」和「被覆盖」）
            if let Some(win) = cands.first() {
                out.entry(win.mod_id.clone()).or_insert((0, 0)).0 += 1;
            }
            // 其余候选的这个文件被胜者覆盖
            for c in cands.iter().skip(1) {
                out.entry(c.mod_id.clone()).or_insert((0, 0)).1 += 1;
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cand(mod_id: &str, order: i64) -> Candidate {
        Candidate {
            mod_id: mod_id.into(),
            mod_name: mod_id.into(),
            order,
            src: PathBuf::new(),
            size: 0,
            hash: String::new(),
        }
    }

    #[test]
    fn mod_counts_marks_only_winner_as_covering() {
        let mut targets: BTreeMap<String, Vec<Candidate>> = BTreeMap::new();
        targets.insert(
            "a.txt".into(),
            vec![cand("win", 0), cand("lose1", 1), cand("lose2", 2)],
        );
        targets.insert("b.txt".into(), vec![cand("win", 0), cand("lose1", 1)]);
        targets.insert("c.txt".into(), vec![cand("solo", 0)]);
        let plan = Plan { targets };
        let counts = plan.mod_counts();
        assert_eq!(counts.get("win"), Some(&(2, 0)), "胜者只记覆盖，不被记成被覆盖");
        assert_eq!(counts.get("lose1"), Some(&(0, 2)), "败者只记被覆盖");
        assert_eq!(counts.get("lose2"), Some(&(0, 1)));
        assert!(!counts.contains_key("solo"), "无冲突的 MOD 不记覆盖/被覆盖");
    }

    #[test]
    fn detect_kind_reads_rar_magic_and_extension() {
        let dir = std::env::temp_dir().join(format!("ck-rar-kind-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let rar4 = dir.join("a.bin");
        std::fs::write(&rar4, b"Rar!\x1A\x07\x00rest").unwrap();
        assert_eq!(detect_kind(&rar4).unwrap(), ArchiveKind::Rar);
        let rar5 = dir.join("b.bin");
        std::fs::write(&rar5, b"Rar!\x1A\x07\x01\x00rest").unwrap();
        assert_eq!(detect_kind(&rar5).unwrap(), ArchiveKind::Rar);
        let by_ext = dir.join("c.rar");
        std::fs::write(&by_ext, b"not really a rar").unwrap();
        assert_eq!(detect_kind(&by_ext).unwrap(), ArchiveKind::Rar);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
