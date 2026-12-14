//! Nexus Mods 集成（阶段 1：接管 `nxm://` 链接下载）。
//!
//! 为什么不自己爬网页：Nexus 的 API 使用政策明确禁止绕过 Premium 下载门槛。
//! 合法的路子有两条，我们只用免费账号也能走的那条：
//!
//! 1. 用户在网页点「Mod Manager Download」→ 浏览器把 `nxm://` 交给我们的协议处理器
//!    → 链接自带 `key` / `expires` → 用它换 CDN 直链（免费账号可用）
//! 2. 应用内直接下载（要 Premium；本模块不涉及）
//!
//! 所以这里**不猜 URL、不拼站内地址**：只认官方给的 nxm 链接。

use ck_kernel::KernelError;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

/// `nxm://<game>/mods/<modId>/files/<fileId>?key=..&expires=..&user_id=..`
#[derive(Debug, Clone, PartialEq)]
pub struct NxmLink {
    pub game: String,
    pub mod_id: i64,
    pub file_id: i64,
    pub key: String,
    pub expires: String,
    pub user_id: Option<String>,
}

fn bad(msg: impl Into<String>) -> KernelError {
    KernelError::Module(msg.into())
}

/// 解析 nxm 链接。
///
/// 只接受官方形式；`nxm://` 后面可能是 `<game>/mods/...`，也可能带 `#` 片段
/// （浏览器有时会带上），这里都按"取路径部分"处理。
pub fn parse_nxm(url: &str) -> Result<NxmLink, KernelError> {
    let rest = url
        .strip_prefix("nxm://")
        .ok_or_else(|| bad("不是 nxm 链接（应以 nxm:// 开头）"))?;
    // 去掉 fragment
    let rest = rest.split('#').next().unwrap_or(rest);
    let (path, query) = match rest.split_once('?') {
        Some((p, q)) => (p, q),
        None => (rest, ""),
    };
    let parts: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
    // <game> / mods / <modId> / files / <fileId>
    if parts.len() < 5 || parts[1] != "mods" || parts[3] != "files" {
        return Err(bad(format!(
            "nxm 链接格式看不懂：{path}（应为 nxm://<游戏>/mods/<id>/files/<id>）"
        )));
    }
    let game = parts[0].to_string();
    let mod_id = parts[2]
        .parse::<i64>()
        .map_err(|_| bad(format!("MOD id 不是数字：{}", parts[2])))?;
    let file_id = parts[4]
        .parse::<i64>()
        .map_err(|_| bad(format!("文件 id 不是数字：{}", parts[4])))?;

    let mut key = String::new();
    let mut expires = String::new();
    let mut user_id = None;
    for kv in query.split('&').filter(|s| !s.is_empty()) {
        let (k, v) = kv.split_once('=').unwrap_or((kv, ""));
        match k {
            "key" => key = v.to_string(),
            "expires" => expires = v.to_string(),
            "user_id" => user_id = Some(v.to_string()),
            _ => {}
        }
    }
    if key.is_empty() || expires.is_empty() {
        return Err(bad(
            "链接缺少 key/expires —— 请从网页的「Mod Manager Download」按钮点开，别手动复制地址",
        ));
    }
    Ok(NxmLink {
        game,
        mod_id,
        file_id,
        key,
        expires,
        user_id,
    })
}

/// 下载结果
#[derive(Debug, Clone)]
pub struct Downloaded {
    pub path: PathBuf,
    pub file_name: String,
    /// API 声明的 MD5（拿不到时为 None）
    pub md5_expected: Option<String>,
    /// 实际算出来的
    pub md5_actual: String,
    pub bytes: u64,
}

impl Downloaded {
    pub fn md5_ok(&self) -> Option<bool> {
        self.md5_expected
            .as_ref()
            .map(|e| e.eq_ignore_ascii_case(&self.md5_actual))
    }
}

fn ua() -> String {
    format!("ConsoleKit/{} (mod manager)", env!("CARGO_PKG_VERSION"))
}

pub(crate) fn get_json(api: &ureq::Agent, url: &str, api_key: &str) -> Result<serde_json::Value, KernelError> {
    let resp = api
        .get(url)
        .set("apikey", api_key)
        .set("User-Agent", &ua())
        .set("Accept", "application/json")
        .call()
        .map_err(|e| match e {
            ureq::Error::Status(401, _) => bad("N 网拒绝了请求（401）：检查 API key 是否正确"),
            ureq::Error::Status(403, _) => {
                bad("N 网拒绝（403）：该文件可能需要 Premium，或链接已过期")
            }
            ureq::Error::Status(429, _) => bad("请求太频繁被限速（429），过几分钟再试"),
            other => bad(format!("请求 N 网失败：{other}")),
        })?;
    resp.into_json::<serde_json::Value>()
        .map_err(|e| bad(format!("N 网返回的不是 JSON：{e}")))
}

/// 走完「nxm → 换直链 → 下载 → MD5 校验」。
///
/// `api_base` 只为测试可替换（默认 `https://api.nexusmods.com`）。
pub fn download(
    link: &NxmLink,
    api_key: &str,
    api_base: &str,
    dest_dir: &Path,
) -> Result<Downloaded, KernelError> {
    if api_key.trim().is_empty() {
        return Err(bad("还没填 N 网 API key（设置 → N 网）"));
    }
    let api = ureq::AgentBuilder::new()
        .timeout_connect(std::time::Duration::from_secs(15))
        .timeout_read(std::time::Duration::from_secs(60))
        .build();

    // ① 用 nxm 自带的 key/expires 换下载直链
    let link_url = format!(
        "{api_base}/v1/games/{game}/mods/{mod_id}/files/{file_id}/download_link.json?key={key}&expires={expires}",
        game = link.game,
        mod_id = link.mod_id,
        file_id = link.file_id,
        key = link.key,
        expires = link.expires
    );
    let arr = get_json(&api, &link_url, api_key)?;
    let first = arr
        .as_array()
        .and_then(|a| a.first())
        .ok_or_else(|| bad("N 网没返回下载地址（链接可能已过期，重新点一次下载按钮）"))?;
    let uri = first
        .get("URI")
        .and_then(|v| v.as_str())
        .ok_or_else(|| bad("下载地址字段缺 URI"))?;
    let file_name = first
        .get("name")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string())
        .unwrap_or_else(|| format!("nexus-{}-{}.zip", link.mod_id, link.file_id));

    // ② 文件元数据里的 MD5（拿不到就不校验，但要告诉调用方）
    let meta_url = format!(
        "{api_base}/v1/games/{game}/mods/{mod_id}/files/{file_id}.json",
        game = link.game,
        mod_id = link.mod_id,
        file_id = link.file_id
    );
    let md5_expected = get_json(&api, &meta_url, api_key)
        .ok()
        .and_then(|v| v.get("md5").and_then(|m| m.as_str()).map(|s| s.to_lowercase()));

    // ③ 下载到临时文件（边下边算 MD5，不重复读盘）
    std::fs::create_dir_all(dest_dir)
        .map_err(|e| bad(format!("建下载目录失败：{e}")))?;
    let safe_name = file_name
        .replace(['/', '\\', ':', '*', '?', '"', '<', '>', '|'], "_");
    let path = dest_dir.join(&safe_name);

    let resp = api
        .get(uri)
        .set("User-Agent", &ua())
        .call()
        .map_err(|e| bad(format!("下载失败：{e}")))?;
    let mut reader = resp.into_reader();
    let mut file = std::fs::File::create(&path)
        .map_err(|e| bad(format!("写文件失败（{}）：{e}", path.display())))?;
    let mut ctx = md5::Context::new();
    let mut buf = [0u8; 64 * 1024];
    let mut total: u64 = 0;
    loop {
        let n = reader
            .read(&mut buf)
            .map_err(|e| bad(format!("下载中断：{e}")))?;
        if n == 0 {
            break;
        }
        ctx.consume(&buf[..n]);
        file.write_all(&buf[..n])
            .map_err(|e| bad(format!("写文件失败：{e}")))?;
        total += n as u64;
    }
    file.flush().map_err(|e| bad(format!("落盘失败：{e}")))?;
    drop(file);

    let md5_actual = format!("{:x}", ctx.compute());
    Ok(Downloaded {
        path,
        file_name: safe_name,
        md5_expected,
        md5_actual,
        bytes: total,
    })
}


/// 最新 MAIN 文件：(file_id, version, file_name)
///
/// 只看 `category_name == "MAIN"`：OPTIONAL/MISC 文件更新不代表本体有新版，
/// 拿它们比会天天提示"有新版本"。
pub fn latest_main(
    api_base: &str,
    api_key: &str,
    game: &str,
    mod_id: i64,
) -> Result<(i64, String, String), KernelError> {
    let api = ureq::AgentBuilder::new()
        .timeout_connect(std::time::Duration::from_secs(15))
        .timeout_read(std::time::Duration::from_secs(30))
        .build();
    let url = format!("{api_base}/v1/games/{game}/mods/{mod_id}/files.json");
    let v = get_json(&api, &url, api_key)?;
    let files = v
        .get("files")
        .and_then(|f| f.as_array())
        .ok_or_else(|| bad("files.json 结构不认识"))?;
    let mut best: Option<(i64, i64, String, String)> = None; // (ts, file_id, version, name)
    for f in files {
        let cat = f.get("category_name").and_then(|x| x.as_str()).unwrap_or("");
        if !cat.eq_ignore_ascii_case("MAIN") && !cat.is_empty() {
            continue;
        }
        let file_id = f.get("file_id").and_then(|x| x.as_i64()).unwrap_or(0);
        if file_id == 0 {
            continue;
        }
        let ts = f.get("uploaded_timestamp").and_then(|x| x.as_i64()).unwrap_or(0);
        let version = f
            .get("mod_version")
            .and_then(|x| x.as_str())
            .filter(|s| !s.is_empty())
            .or_else(|| f.get("version").and_then(|x| x.as_str()))
            .unwrap_or("")
            .to_string();
        let name = f
            .get("file_name")
            .and_then(|x| x.as_str())
            .unwrap_or("")
            .to_string();
        if best.as_ref().map(|b| ts > b.0).unwrap_or(true) {
            best = Some((ts, file_id, version, name));
        }
    }
    let (_, file_id, version, name) = best.ok_or_else(|| bad(format!("MOD {mod_id} 没有 MAIN 文件")))?;
    Ok((file_id, version, name))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_official_nxm() {
        let l = parse_nxm("nxm://cyberpunk2077/mods/107/files/3231?key=abc&expires=1700000000&user_id=9")
            .unwrap();
        assert_eq!(l.game, "cyberpunk2077");
        assert_eq!(l.mod_id, 107);
        assert_eq!(l.file_id, 3231);
        assert_eq!(l.key, "abc");
        assert_eq!(l.expires, "1700000000");
        assert_eq!(l.user_id.as_deref(), Some("9"));
    }

    #[test]
    fn parse_rejects_bad_shapes() {
        // 不是 nxm
        assert!(parse_nxm("https://www.nexusmods.com/cyberpunk2077/mods/107").is_err());
        // 缺 key/expires（手动拼的地址）
        let e = parse_nxm("nxm://cyberpunk2077/mods/107/files/3231").unwrap_err();
        assert!(e.to_string().contains("key/expires"), "{e}");
        // 段不对
        assert!(parse_nxm("nxm://cyberpunk2077/mods/abc/files/1?key=k&expires=1").is_err());
        // 带 fragment 也能认
        assert!(parse_nxm("nxm://cyberpunk2077/mods/1/files/2?key=k&expires=1#x").is_ok());
    }
    /// 端到端：本地起一个假 N 网，验证「换直链 → 下载 → MD5 校验」整条路
    #[test]
    fn download_flow_against_local_server() {
        use std::io::{BufRead, BufReader, Write as _};
        use std::net::TcpListener;

        let body: Vec<u8> = (0..2000u32).map(|i| (i % 251) as u8).collect();
        let body_srv = body.clone();
        let md5_hex = format!("{:x}", md5::compute(&body));

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let base = format!("http://127.0.0.1:{port}");
        let base_json = base.clone();
        let md5_json = md5_hex.clone();

        // 假服务器：按顺序响应 3 个请求（下载直链 / 文件元数据 / 文件本体）
        let server = std::thread::spawn(move || {
            for _ in 0..3 {
                let (mut sock, _) = listener.accept().unwrap();
                let mut reader = BufReader::new(sock.try_clone().unwrap());
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                // 吃掉请求头
                loop {
                    let mut h = String::new();
                    if reader.read_line(&mut h).unwrap() == 0 || h == "\r\n" {
                        break;
                    }
                }
                let (ctype, payload): (&str, Vec<u8>) = if line.contains("download_link.json") {
                    (
                        "application/json",
                        format!(
                            r#"[{{"name":"Cool Mod-1.0.zip","URI":"{base_json}/file"}}]"#
                        )
                        .into_bytes(),
                    )
                } else if line.contains("files/2.json") {
                    (
                        "application/json",
                        format!(r#"{{"md5":"{md5_json}"}}"#).into_bytes(),
                    )
                } else {
                    ("application/zip", body_srv.clone())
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

        let dest = std::env::temp_dir().join(format!("ck-nxm-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dest);
        let link = parse_nxm(
            "nxm://cyberpunk2077/mods/107/files/2?key=k&expires=1700000000",
        )
        .unwrap();
        let got = download(&link, "dummy-key", &base, &dest).unwrap();
        assert_eq!(got.bytes, body.len() as u64);
        assert_eq!(got.file_name, "Cool Mod-1.0.zip");
        assert_eq!(got.md5_ok(), Some(true), "MD5 应与元数据一致");
        assert_eq!(std::fs::read(&got.path).unwrap(), body);
        server.join().unwrap();
        let _ = std::fs::remove_dir_all(&dest);
    }

    /// 没有 API key 就直说，不要发请求
    #[test]
    fn download_requires_api_key() {
        let link = parse_nxm("nxm://cyberpunk2077/mods/1/files/2?key=k&expires=1").unwrap();
        let e = download(&link, "  ", "http://127.0.0.1:9", std::env::temp_dir().as_path())
            .unwrap_err();
        assert!(e.to_string().contains("API key"), "{e}");
    }

}
