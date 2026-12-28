//! GitHub Releases 集成：部署中心自动补齐前置框架用。
//!
//! 前置框架（RED4ext / redscript / ArchiveXL / TweakXL / Codeware / CET / Input Loader）
//! 都由作者在 GitHub 官方发布，最新主包可直接公开下载，不需要 Nexus API key / Premium，
//! 也不消耗 Nexus API 配额。本模块只做两件事：
//! 1. 读 `repos/<owner>/<repo>/releases/latest`，挑出当前平台的主安装包（排除 pdb / symbols / macOS / Linux 等）；
//! 2. 流式下载 zip 到 `mods/downloads/frameworks/`，带进度回调与文件头校验。

use ck_kernel::KernelError;
use serde_json::Value;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

fn bad(msg: impl Into<String>) -> KernelError {
    KernelError::Module(msg.into())
}

fn ua() -> String {
    format!("ConsoleKit/{} (mod manager)", env!("CARGO_PKG_VERSION"))
}

#[derive(Debug, Clone, PartialEq)]
pub struct ReleaseAsset {
    pub name: String,
    pub url: String,
    pub size: u64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ReleaseInfo {
    pub tag: String,
    pub html_url: String,
    pub asset: ReleaseAsset,
}

/// 给发布资产打分：越小越优先；`None` 表示不是可自动安装的包。
///
/// 只认 zip，排除调试符号 / 非 Windows 平台 / 依赖包；名字里带 windows 的优先。
fn asset_score(name: &str) -> Option<u8> {
    let n = name.to_lowercase();
    if !n.ends_with(".zip") {
        return None;
    }
    const SKIP: &[&str] = &[
        "pdb",
        "symbol",
        "debug",
        "macos",
        "darwin",
        "linux",
        "arm64",
        "aarch64",
        "requirements",
        "source",
    ];
    if SKIP.iter().any(|s| n.contains(s)) {
        return None;
    }
    let mut score = 1u8;
    if n.contains("windows") || n.contains("win64") || n.contains("win32") {
        score = 0;
    }
    Some(score)
}

/// 从 GitHub Release JSON 中挑出主安装包
pub fn pick_release(v: &Value) -> Result<ReleaseInfo, KernelError> {
    let tag = v
        .get("tag_name")
        .and_then(|x| x.as_str())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| bad("GitHub 发布信息里缺少 tag_name"))?;
    let html_url = v
        .get("html_url")
        .and_then(|x| x.as_str())
        .unwrap_or("")
        .to_string();
    let assets = v
        .get("assets")
        .and_then(|x| x.as_array())
        .cloned()
        .unwrap_or_default();
    let mut best: Option<(u8, ReleaseAsset)> = None;
    for a in &assets {
        let name = a.get("name").and_then(|x| x.as_str()).unwrap_or("");
        let url = a
            .get("browser_download_url")
            .and_then(|x| x.as_str())
            .unwrap_or("");
        if name.is_empty() || url.is_empty() {
            continue;
        }
        let Some(score) = asset_score(name) else {
            continue;
        };
        let size = a.get("size").and_then(|x| x.as_u64()).unwrap_or(0);
        if best.as_ref().map(|(s, _)| score < *s).unwrap_or(true) {
            best = Some((
                score,
                ReleaseAsset {
                    name: name.to_string(),
                    url: url.to_string(),
                    size,
                },
            ));
        }
    }
    let (_, asset) = best.ok_or_else(|| bad("该 GitHub 发布里没有可自动安装的 zip 安装包"))?;
    Ok(ReleaseInfo {
        tag,
        html_url,
        asset,
    })
}

/// 查询某个仓库的最新 Release。
///
/// `api_base` 仅为测试可替换（默认 `https://api.github.com`）。
pub fn latest_release_from(repo: &str, api_base: &str) -> Result<ReleaseInfo, KernelError> {
    let repo = repo.trim();
    let mut segs = repo.split('/');
    let (Some(owner), Some(name), None) = (segs.next(), segs.next(), segs.next()) else {
        return Err(bad(format!("GitHub 仓库名格式不对：{repo}（应为 owner/repo）")));
    };
    if owner.is_empty()
        || name.is_empty()
        || !repo
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '/'))
    {
        return Err(bad(format!("GitHub 仓库名不合法：{repo}")));
    }
    let url = format!(
        "{}/repos/{repo}/releases/latest",
        api_base.trim_end_matches('/')
    );
    let agent = super::nexus::agent_for(&url);
    let resp = agent
        .get(&url)
        .set("User-Agent", &ua())
        .set("Accept", "application/vnd.github+json")
        .call()
        .map_err(|e| match e {
            ureq::Error::Status(404, _) => {
                bad(format!("找不到 {repo} 的正式发布（仓库不存在或还没有 Release）"))
            }
            ureq::Error::Status(403, _) | ureq::Error::Status(429, _) => {
                bad("GitHub 接口被限流了（匿名每小时 60 次），稍后再试")
            }
            other => bad(format!("请求 GitHub 失败：{other}")),
        })?;
    let v = resp
        .into_json::<Value>()
        .map_err(|e| bad(format!("GitHub 返回的不是 JSON：{e}")))?;
    pick_release(&v)
}

pub fn latest_release(repo: &str) -> Result<ReleaseInfo, KernelError> {
    latest_release_from(repo, "https://api.github.com")
}

fn safe_asset_name(raw: &str) -> String {
    let mut out: String = raw
        .chars()
        .map(|c| {
            if c.is_control() || matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|') {
                '_'
            } else {
                c
            }
        })
        .take(120)
        .collect();
    if out.trim().is_empty() {
        out = "framework.zip".into();
    }
    if !out.to_lowercase().ends_with(".zip") {
        out.push_str(".zip");
    }
    let stem = out
        .trim_end_matches(".zip")
        .trim_end_matches(".ZIP")
        .trim()
        .trim_end_matches('.');
    if stem.is_empty() {
        "framework.zip".into()
    } else {
        format!("{stem}.zip")
    }
}

/// 流式下载一个 Release 资产到 `dest_dir`，返回落盘路径。
///
/// `progress(done, total)` 会在下载过程中被节流调用（约每 256 KB 一次），`total == 0` 表示未知大小。
pub fn download_asset(
    asset: &ReleaseAsset,
    dest_dir: &Path,
    progress: &mut dyn FnMut(u64, u64),
) -> Result<PathBuf, KernelError> {
    if !asset.url.starts_with("https://") && !super::nexus::is_local_target(&asset.url) {
        return Err(bad(format!("不支持的下载地址（只允许 https）：{}", asset.url)));
    }
    std::fs::create_dir_all(dest_dir)
        .map_err(|e| bad(format!("创建前置下载目录失败：{e}")))?;
    let safe_name = safe_asset_name(&asset.name);
    let final_path = dest_dir.join(&safe_name);
    let tmp_path = dest_dir.join(format!("{safe_name}.part"));
    let _ = std::fs::remove_file(&tmp_path);

    let agent = super::nexus::agent_for(&asset.url);
    let resp = agent
        .get(&asset.url)
        .set("User-Agent", &ua())
        .set("Accept", "application/octet-stream")
        .call()
        .map_err(|e| match e {
            ureq::Error::Status(404, _) => bad("下载地址返回 404（发布资产可能已被删除）"),
            ureq::Error::Status(403, _) | ureq::Error::Status(429, _) => {
                bad("下载被 GitHub 限流（403/429），稍后再试")
            }
            other => bad(format!("下载前置包失败：{other}")),
        })?;
    let total = resp
        .header("Content-Length")
        .and_then(|s| s.parse::<u64>().ok())
        .unwrap_or(asset.size);
    progress(0, total);

    let mut reader = resp.into_reader();
    let mut file = std::fs::File::create(&tmp_path)
        .map_err(|e| bad(format!("写临时文件失败（{}）：{e}", tmp_path.display())))?;
    let mut head = [0u8; 4];
    let mut head_len = 0usize;
    let mut buf = [0u8; 64 * 1024];
    let mut done: u64 = 0;
    let mut last_emit: u64 = 0;
    let result: Result<(), KernelError> = (|| {
        loop {
            let n = reader
                .read(&mut buf)
                .map_err(|e| bad(format!("下载中断：{e}")))?;
            if n == 0 {
                break;
            }
            if head_len < head.len() {
                let take = n.min(head.len() - head_len);
                head[head_len..head_len + take].copy_from_slice(&buf[..take]);
                head_len += take;
            }
            file.write_all(&buf[..n])
                .map_err(|e| bad(format!("写文件失败：{e}")))?;
            done += n as u64;
            if done - last_emit >= 256 * 1024 || (total > 0 && done >= total) {
                last_emit = done;
                progress(done, total);
            }
        }
        file.flush().map_err(|e| bad(format!("落盘失败：{e}")))?;
        Ok(())
    })();
    drop(file);
    if let Err(e) = result {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(e);
    }
    if head_len < 2 || &head[..2] != b"PK" {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(bad(format!(
            "{} 下载到的不是 zip（可能被网络代理或登录页拦截）",
            asset.name
        )));
    }
    if done == 0 {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(bad("下载到的是空文件"));
    }
    // Windows 上 rename 不能覆盖已存在的目标文件
    if final_path.exists() {
        let _ = std::fs::remove_file(&final_path);
    }
    std::fs::rename(&tmp_path, &final_path)
        .map_err(|e| bad(format!("保存前置包失败：{e}")))?;
    progress(done, total.max(done));
    Ok(final_path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader};
    use std::net::TcpListener;

    #[test]
    fn pick_release_skips_symbols_pdb_and_other_platforms() {
        // RED4ext：主包 + symbols
        let red4ext = serde_json::json!({
            "tag_name": "v1.32.3",
            "html_url": "https://github.com/WopsS/RED4ext/releases/tag/v1.32.3",
            "assets": [
                { "name": "red4ext-symbols-1.32.3.zip", "browser_download_url": "https://example/a.zip", "size": 10 },
                { "name": "red4ext-1.32.3.zip", "browser_download_url": "https://example/b.zip", "size": 20 }
            ]
        });
        let r = pick_release(&red4ext).unwrap();
        assert_eq!(r.tag, "v1.32.3");
        assert_eq!(r.asset.name, "red4ext-1.32.3.zip");
        assert_eq!(r.asset.url, "https://example/b.zip");
        assert_eq!(r.asset.size, 20);

        // redscript：macOS / Windows / exe 混在一起 → 只选 windows zip
        let redscript = serde_json::json!({
            "tag_name": "v1.0.6",
            "html_url": "https://github.com/jac3km4/redscript/releases/tag/v1.0.6",
            "assets": [
                { "name": "redscript-cli-aarch64-darwin", "browser_download_url": "https://example/cli" },
                { "name": "redscript-cli.exe", "browser_download_url": "https://example/cli.exe" },
                { "name": "redscript-v1.0.6-macos.zip", "browser_download_url": "https://example/mac.zip" },
                { "name": "redscript-v1.0.6-windows.zip", "browser_download_url": "https://example/win.zip" }
            ]
        });
        let r = pick_release(&redscript).unwrap();
        assert_eq!(r.asset.name, "redscript-v1.0.6-windows.zip");

        // ArchiveXL：排除 pdb
        let archive_xl = serde_json::json!({
            "tag_name": "v1.29.5",
            "html_url": "https://github.com/psiberx/cp2077-archive-xl/releases/tag/v1.29.5",
            "assets": [
                { "name": "ArchiveXL-1.29.5-pdb.zip", "browser_download_url": "https://example/pdb.zip" },
                { "name": "ArchiveXL-1.29.5.zip", "browser_download_url": "https://example/main.zip" }
            ]
        });
        let r = pick_release(&archive_xl).unwrap();
        assert_eq!(r.asset.name, "ArchiveXL-1.29.5.zip");

        // 没有可用 zip → 明确报错
        let none = serde_json::json!({ "tag_name": "v1", "html_url": "", "assets": [{ "name": "a.7z", "browser_download_url": "https://example/a.7z" }] });
        assert!(pick_release(&none).unwrap_err().to_string().contains("zip"));
        // 缺少 tag
        assert!(pick_release(&serde_json::json!({ "assets": [] })).unwrap_err().to_string().contains("tag_name"));
    }

    #[test]
    fn latest_release_rejects_bad_repo_names() {
        assert!(latest_release_from("", "http://127.0.0.1:9").is_err());
        assert!(latest_release_from("owner", "http://127.0.0.1:9").is_err());
        assert!(latest_release_from("a/b/c", "http://127.0.0.1:9").is_err());
        assert!(latest_release_from("a b/c", "http://127.0.0.1:9").is_err());
    }

    fn serve_once(body: Vec<u8>, ctype: &'static str) -> (String, std::thread::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://127.0.0.1:{}", listener.local_addr().unwrap().port());
        let server = std::thread::spawn(move || {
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
            let head = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            sock.write_all(head.as_bytes()).unwrap();
            sock.write_all(&body).unwrap();
            sock.flush().unwrap();
        });
        (base, server)
    }

    #[test]
    fn download_asset_streams_zip_and_reports_progress() {
        let zip_bytes: Vec<u8> = b"PK\x03\x04rest-of-zip".to_vec();
        let (base, server) = serve_once(zip_bytes.clone(), "application/octet-stream");
        let dir = std::env::temp_dir().join(format!("ck-gh-dl-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let asset = ReleaseAsset {
            name: "ArchiveXL-1.2.3.zip".into(),
            url: format!("{base}/ArchiveXL-1.2.3.zip"),
            size: zip_bytes.len() as u64,
        };
        let mut calls: Vec<(u64, u64)> = Vec::new();
        let path = download_asset(&asset, &dir, &mut |done, total| calls.push((done, total))).unwrap();
        assert_eq!(path.file_name().unwrap(), "ArchiveXL-1.2.3.zip");
        assert_eq!(std::fs::read(&path).unwrap(), zip_bytes);
        assert!(calls.first().is_some_and(|(d, t)| *d == 0 && *t > 0));
        assert!(calls.last().is_some_and(|(d, t)| *d == *t));
        assert!(!dir.join("ArchiveXL-1.2.3.zip.part").exists());
        server.join().unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn download_asset_rejects_non_zip_and_unsafe_url() {
        let (base, server) = serve_once(b"<html>login</html>".to_vec(), "text/html");
        let dir = std::env::temp_dir().join(format!("ck-gh-bad-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let asset = ReleaseAsset {
            name: "x.zip".into(),
            url: format!("{base}/x.zip"),
            size: 0,
        };
        let err = download_asset(&asset, &dir, &mut |_, _| {}).unwrap_err();
        assert!(err.to_string().contains("不是 zip"), "{err}");
        assert!(!dir.join("x.zip").exists());
        assert!(!dir.join("x.zip.part").exists());
        server.join().unwrap();

        let file_asset = ReleaseAsset {
            name: "x.zip".into(),
            url: "file:///etc/passwd".into(),
            size: 0,
        };
        assert!(download_asset(&file_asset, &dir, &mut |_, _| {})
            .unwrap_err()
            .to_string()
            .contains("https"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
