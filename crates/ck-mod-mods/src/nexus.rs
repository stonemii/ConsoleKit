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
use std::time::Duration;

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
    /// 该文件在 N 网声明的版本号（拿不到为空串）
    pub version: String,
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

/// 查询参数转义：nxm 链接的 key 可能含 `+` / `=` / `/`，直拼进 URL 会被服务端当成空格或分隔符
fn query_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// 回环地址直连，不走系统代理（同时也保证本地测试不受代理影响）。
/// 按 authority 精确匹配，避免 `127.0.0.1.evil.example` 之类前缀误判。
pub(crate) fn is_local_target(url: &str) -> bool {
    let Some((_, rest)) = url.split_once("://") else {
        return false;
    };
    let authority = rest.split('/').next().unwrap_or("");
    let authority = authority.rsplit('@').next().unwrap_or("");
    let host = if let Some(inner) = authority
        .strip_prefix('[')
        .and_then(|s| s.split_once(']').map(|(h, _)| h))
    {
        inner
    } else {
        authority.split(':').next().unwrap_or("")
    };
    matches!(host, "127.0.0.1" | "localhost" | "::1")
}

/// 解析 Windows ProxyServer：`http=h:7890;https=h:7890` 或 `h:7890`，优先取 https
#[cfg(any(windows, test))]
fn pick_win_proxy_server(server: &str) -> Option<&str> {
    let s = server.trim();
    if s.is_empty() {
        return None;
    }
    if s.contains('=') {
        let entries: Vec<(&str, &str)> = s
            .split(';')
            .filter_map(|kv| {
                let (k, v) = kv.split_once('=')?;
                Some((k.trim(), v.trim()))
            })
            .collect();
        entries
            .iter()
            .find(|(k, v)| k.eq_ignore_ascii_case("https") && !v.is_empty())
            .or_else(|| entries.iter().find(|(k, v)| k.eq_ignore_ascii_case("http") && !v.is_empty()))
            .map(|(_, v)| *v)
    } else {
        let first = s.split(';').next().unwrap_or("").trim();
        (!first.is_empty()).then_some(first)
    }
}

/// 读取 Windows「系统代理」：Clash / v2rayN 等只写 HKCU 注册表，不会设置环境变量
#[cfg(windows)]
fn system_proxy_server_windows() -> Option<String> {
    use winreg::enums::HKEY_CURRENT_USER;
    use winreg::RegKey;
    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    let key = hkcu
        .open_subkey(r"Software\Microsoft\Windows\CurrentVersion\Internet Settings")
        .ok()?;
    let enabled: u32 = key.get_value("ProxyEnable").unwrap_or(0);
    if enabled == 0 {
        return None;
    }
    let server: String = key.get_value("ProxyServer").unwrap_or_default();
    pick_win_proxy_server(&server).map(str::to_string)
}

/// 检测下载实际会走的网络出口：本地直连 / 环境变量代理 / Windows 系统代理 / 直连。
///
/// 暴露给 UI 做诊断：MO2/Vortex 走系统网络栈，如果这里显示「直连」而浏览器开了系统代理，
/// 说明系统代理配置没被读到（例如 PAC / 未启用的注册表项），排查时一眼能看出来。
#[derive(Debug, Clone, PartialEq)]
pub struct ProxyInfo {
    /// "local" | "env" | "windows-system" | "direct"
    pub source: &'static str,
    pub proxy: Option<String>,
    /// 环境变量来源（source == "env" 时）
    pub env_var: Option<String>,
}

fn env_proxy_value(url: &str) -> Option<(String, String)> {
    let https = url.starts_with("https://");
    let keys: &[&str] = if https {
        &["HTTPS_PROXY", "https_proxy", "ALL_PROXY", "all_proxy"]
    } else {
        &["HTTP_PROXY", "http_proxy", "ALL_PROXY", "all_proxy"]
    };
    for k in keys {
        if let Ok(v) = std::env::var(k) {
            let v = v.trim();
            if !v.is_empty() {
                return Some(((*k).to_string(), v.to_string()));
            }
        }
    }
    // 与 ureq / 浏览器习惯一致：https 目标也可能只配了 HTTP_PROXY
    if https {
        for k in ["HTTP_PROXY", "http_proxy"] {
            if let Ok(v) = std::env::var(k) {
                let v = v.trim();
                if !v.is_empty() {
                    return Some((k.to_string(), v.to_string()));
                }
            }
        }
    }
    None
}

pub fn proxy_info(url: &str) -> ProxyInfo {
    if is_local_target(url) {
        return ProxyInfo {
            source: "local",
            proxy: None,
            env_var: None,
        };
    }
    // Windows：浏览器与 MO2/Vortex 都走 WinINET「系统代理」（HKCU 注册表），
    // 优先于环境变量——避免机器上有旧的 HTTP(S)_PROXY 残留时把下载带偏。
    #[cfg(windows)]
    if let Some(server) = system_proxy_server_windows() {
        return ProxyInfo {
            source: "windows-system",
            proxy: Some(server),
            env_var: None,
        };
    }
    if let Some((var, value)) = env_proxy_value(url) {
        return ProxyInfo {
            source: "env",
            proxy: Some(value),
            env_var: Some(var),
        };
    }
    ProxyInfo {
        source: "direct",
        proxy: None,
        env_var: None,
    }
}

/// 构造 Nexus HTTP 客户端：跟随系统代理（环境变量 + Windows 注册表）并信任系统根证书。
///
/// 免费账号的 nxm 换直链必须走浏览器所在的网络出口；MO2/Vortex 用系统网络栈，
/// ureq 2 默认既不读 Windows 系统代理也不认系统证书库，这里显式补齐。
///
/// 下载大文件会读很久，read timeout 放宽到 120s（仍在单次读写层面生效）。
pub(crate) fn agent_for(url: &str) -> ureq::Agent {
    let mut b = ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(20))
        .timeout_read(Duration::from_secs(120))
        .timeout_write(Duration::from_secs(60))
        .redirects(10);
    // 统一以 proxy_info 为准：Windows 系统代理优先、其次环境变量；本地地址永远直连
    let info = proxy_info(url);
    match info.source {
        "env" => {
            // 交给 ureq 解析 HTTP(S)_PROXY / ALL_PROXY（含 NO_PROXY）
            b = b.try_proxy_from_env(true);
        }
        "windows-system" => {
            if let Some(server) = info.proxy.as_deref() {
                if let Ok(proxy) = ureq::Proxy::new(server) {
                    b = b.proxy(proxy);
                }
            }
        }
        _ => {}
    }
    b.build()
}

/// 请求 N 网 JSON：对瞬时 TLS / 连接 / 响应截断失败做有限重试。
///
/// CDN / 代理链路偶发 `tls connection init failed: unexpected end of file`
/// （TLS 握手阶段连接被对端提前关闭），旧实现一次失败就把错误直接抛给界面，
/// 用户连点几次也可能都撞上同一瞬时抖动。这里退避重试 3 次；
/// 401/403/429 等确定性错误不重试，保留原有明确提示。
pub(crate) fn get_json(api: &ureq::Agent, url: &str, api_key: &str) -> Result<serde_json::Value, KernelError> {
    const MAX_ATTEMPTS: usize = 3;
    let mut last_err = String::new();
    for attempt in 1..=MAX_ATTEMPTS {
        let resp = match api
            .get(url)
            .set("apikey", api_key)
            .set("User-Agent", &ua())
            .set("Accept", "application/json")
            .call()
        {
            Ok(r) => r,
            Err(ureq::Error::Status(401, _)) => {
                return Err(bad("N 网拒绝了请求（401）：API key 不正确或已失效，请在「设置 → N 网」重新填写"))
            }
            Err(ureq::Error::Status(403, _)) => {
                return Err(bad(
                    "N 网拒绝（403）：nxm 链接已过期、API key 与网页登录的账号不是同一个，或该文件需要 Premium；请回网页重新点「Mod Manager Download」并核对 API key",
                ))
            }
            Err(ureq::Error::Status(429, _)) => return Err(bad("请求太频繁被限速（429），过几分钟再试")),
            Err(other) => {
                last_err = format!("请求 N 网失败：{other}");
                if attempt < MAX_ATTEMPTS {
                    retry_pause(attempt);
                }
                continue;
            }
        };
        match resp.into_json::<serde_json::Value>() {
            Ok(v) => return Ok(v),
            Err(e) => {
                last_err = format!("N 网返回的不是 JSON：{e}");
                let eof = e.kind() == std::io::ErrorKind::UnexpectedEof
                    || e.to_string().contains("unexpected end of file");
                if attempt < MAX_ATTEMPTS && eof {
                    retry_pause(attempt);
                    continue;
                }
                return Err(bad(last_err));
            }
        }
    }
    Err(bad(last_err))
}

/// 按文件头判断压缩包扩展名（与 `engine::detect_kind` 用同一组魔数）
fn archive_ext_from_magic(head: &[u8]) -> Option<&'static str> {
    if head.starts_with(b"PK\x03\x04") || head.starts_with(b"PK\x05\x06") {
        Some("zip")
    } else if head.starts_with(b"7z\xBC\xAF\x27\x1C") {
        Some("7z")
    } else if head.starts_with(b"Rar!\x1A\x07") {
        Some("rar")
    } else {
        None
    }
}

/// 解析 `Content-Range: bytes 100-199/200`（total 为 `*` 时返回 None）。
fn parse_content_range(h: &str) -> Option<(u64, Option<u64>)> {
    let rest = h.trim().strip_prefix("bytes ")?;
    let (range, total) = rest.split_once('/')?;
    let (start, _end) = range.split_once('-')?;
    let start = start.trim().parse::<u64>().ok()?;
    let total = match total.trim() {
        "*" => None,
        t => Some(t.parse::<u64>().ok()?),
    };
    Some((start, total))
}

fn retry_pause(attempt: usize) {
    // 第 1 次失败等 300ms、第 2 次 600ms……避免 CDN 抖动时立刻重撞
    std::thread::sleep(Duration::from_millis(300 * attempt as u64));
}

/// N 网 download_link 偶尔会把 CDN 提供方标题当成 name 返回（不是文件名）
fn is_cdn_label(name: &str) -> bool {
    let low = name.trim().to_lowercase();
    low == "nexus global"
        || low.contains("content delivery network")
        || low.contains("nexus global content")
}

/// 候选字符串是否像一个真正的文件名：
/// `require_ext` 为 true 时必须有扩展名（2~5 位字母数字）；两种情况都排除 CDN 标题。
fn usable_download_name(name: &str, require_ext: bool) -> bool {
    let t = name.trim();
    if t.is_empty() || t.len() > 200 || is_cdn_label(t) {
        return false;
    }
    if !require_ext {
        return true;
    }
    let last = t.rsplit(['/', '\\']).next().unwrap_or(t);
    match last.rsplit_once('.') {
        Some((stem, ext)) => {
            !stem.trim().is_empty()
                && (2..=5).contains(&ext.len())
                && ext.chars().all(|c| c.is_ascii_alphanumeric())
        }
        None => false,
    }
}

/// 从下载直链 URI 的最后一段猜文件名（已带扩展名才采用）
fn file_name_from_uri(uri: &str) -> Option<String> {
    let no_tail = uri.split(['?', '#']).next().unwrap_or(uri);
    let last = no_tail.rsplit('/').next().unwrap_or("");
    let decoded = last.replace("%20", " ").replace("%2B", "+");
    if usable_download_name(&decoded, true) {
        Some(decoded)
    } else {
        None
    }
}

/// 按可信度挑下载文件名：
/// 元数据 file_name（必须带扩展名）> 直链响应 name（允许无扩展名，后面会按魔数补）>
/// URI 末段 > 兜底名。任何情况下都不会把 CDN 标题当作文件名。
fn pick_download_name(
    meta_name: Option<String>,
    link_name: Option<String>,
    uri_name: Option<String>,
    mod_id: i64,
    file_id: i64,
) -> String {
    if let Some(m) = meta_name {
        if usable_download_name(&m, true) {
            return m.trim().to_string();
        }
    }
    if let Some(l) = link_name {
        if usable_download_name(&l, false) {
            return l.trim().to_string();
        }
    }
    if let Some(u) = uri_name {
        if usable_download_name(&u, true) {
            return u.trim().to_string();
        }
    }
    format!("nexus-{mod_id}-{file_id}.zip")
}

fn read_error_text(e: &std::io::Error) -> String {
    if e.kind() == std::io::ErrorKind::UnexpectedEof {
        "连接提前断开（unexpected end of file）".to_string()
    } else {
        format!("下载中断：{e}")
    }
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
    download_with_progress(link, api_key, api_base, dest_dir, &mut |_, _| {})
}

/// 与 `download` 相同，但下载过程中持续回报 `(已下载字节, 总字节)`。
/// 总字节来自 Content-Length / Content-Range，服务器不给时为 None。
/// 进度回调会节流（约 100ms 一次 + 首尾必报），避免大文件把事件队列刷爆。
pub fn download_with_progress(
    link: &NxmLink,
    api_key: &str,
    api_base: &str,
    dest_dir: &Path,
    on_progress: &mut dyn FnMut(u64, Option<u64>),
) -> Result<Downloaded, KernelError> {
    if api_key.trim().is_empty() {
        return Err(bad("还没填 N 网 API key（设置 → N 网）"));
    }
    // ① 用 nxm 自带的 key/expires 换下载直链；没有 key/expires 时走应用内直接下载
    //    （只带 apikey 头，需要 Premium 账号；免费账号走上面的 nxm 链接）
    let base_url = format!(
        "{api_base}/v1/games/{game}/mods/{mod_id}/files/{file_id}/download_link.json",
        game = query_escape(&link.game),
        mod_id = link.mod_id,
        file_id = link.file_id,
    );
    let link_url = if link.key.trim().is_empty() || link.expires.trim().is_empty() {
        base_url
    } else {
        format!(
            "{base_url}?key={key}&expires={expires}",
            key = query_escape(&link.key),
            expires = query_escape(&link.expires)
        )
    };
    let api = agent_for(&link_url);
    let arr = match get_json(&api, &link_url, api_key) {
        Ok(v) => v,
        Err(e) if link.key.trim().is_empty() && e.to_string().contains("403") => {
            return Err(bad(
                "N 网拒绝（403）：应用内直接下载需要 N 网 Premium 账号的 API key；免费账号请到 N 网页面点「Mod Manager Download」加入下载列表",
            ))
        }
        Err(e) => return Err(e),
    };
    let first = arr
        .as_array()
        .and_then(|a| a.first())
        .ok_or_else(|| bad("N 网没返回下载地址（链接可能已过期，重新点一次下载按钮）"))?;
    let uri = first
        .get("URI")
        .and_then(|v| v.as_str())
        .ok_or_else(|| bad("下载地址字段缺 URI"))?;
    let link_name = first
        .get("name")
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());

    // ② 文件元数据：MD5（拿不到就不校验）+ 真实文件名
    //    注意：download_link 响应里的 name 并不总是文件名——部分文件/账号下
    //    N 网会返回 CDN 提供方标题「Nexus Global Content Delivery Network」，
    //    直接拿来命名会把 MOD 名写成这个；files/{id}.json 的 file_name 才是真文件名。
    let meta_url = format!(
        "{api_base}/v1/games/{game}/mods/{mod_id}/files/{file_id}.json",
        game = link.game,
        mod_id = link.mod_id,
        file_id = link.file_id
    );
    let meta = get_json(&api, &meta_url, api_key).ok();
    let md5_expected = meta
        .as_ref()
        .and_then(|v| v.get("md5").and_then(|m| m.as_str()).map(|s| s.to_lowercase()));
    let meta_version = meta
        .as_ref()
        .and_then(|v| {
            v.get("mod_version")
                .and_then(|x| x.as_str())
                .filter(|s| !s.trim().is_empty())
                .or_else(|| v.get("version").and_then(|x| x.as_str()))
        })
        .map(|s| s.trim().to_string())
        .unwrap_or_default();
    let meta_name = meta.as_ref().and_then(|v| {
        v.get("file_name")
            .and_then(|x| x.as_str())
            .or_else(|| v.get("name").and_then(|x| x.as_str()))
            .map(|s| s.to_string())
    });
    let uri_name = file_name_from_uri(uri);
    let file_name = pick_download_name(
        meta_name,
        link_name,
        uri_name,
        link.mod_id,
        link.file_id,
    );

    // ③ 下载到 .part 临时文件：断点续传 + 长度校验 + 重试
    //
    // Nexus CDN / 代理链路偶尔会在中途关闭连接：ureq 2 的 LimitedRead 会直接抛出
    // `unexpected end of file`。不能把它当致命错误——保留已写入的 .part，下一轮带
    // `Range: bytes=<已下载>-` 接着下；服务器不支持续传（回 200）就清空重来。
    std::fs::create_dir_all(dest_dir).map_err(|e| bad(format!("建下载目录失败：{e}")))?;
    let mut safe_name = file_name
        .replace(['/', '\\', ':', '*', '?', '"', '<', '>', '|'], "_");
    let mut path = dest_dir.join(&safe_name);
    let part_path = dest_dir.join(format!("{safe_name}.part"));
    const MAX_ATTEMPTS: usize = 5;
    let mut last_err = String::new();
    let mut finished = false;
    let mut last_emit = std::time::Instant::now()
        .checked_sub(Duration::from_secs(1))
        .unwrap_or_else(std::time::Instant::now);
    for attempt in 1..=MAX_ATTEMPTS {
        let existing = std::fs::metadata(&part_path).map(|m| m.len()).unwrap_or(0);
        let mut req = api
            .get(uri)
            .set("User-Agent", &ua())
            .set("Accept", "*/*")
            // 二进制包不要被中间层压缩/改写，避免 Content-Length 与解压后的长度对不上
            .set("Accept-Encoding", "identity");
        if existing > 0 {
            req = req.set("Range", &format!("bytes={existing}-"));
        }
        let resp = match req.call() {
            Ok(r) => r,
            Err(ureq::Error::Status(403, _)) => {
                return Err(bad(
                    "下载 CDN 拒绝（403）：链接可能已过期，回网页重新点一次「Mod Manager Download」",
                ))
            }
            Err(ureq::Error::Status(code, _)) if code == 416 && existing > 0 => {
                // 服务器认为续传范围无效：删掉残留分片，下一轮从头下
                let _ = std::fs::remove_file(&part_path);
                last_err = "服务器拒绝续传范围".to_string();
                if attempt < MAX_ATTEMPTS {
                    retry_pause(attempt);
                }
                continue;
            }
            Err(ureq::Error::Status(code, _)) if code == 429 || code >= 500 => {
                last_err = format!("服务器暂时不可用（HTTP {code}）");
                if attempt < MAX_ATTEMPTS {
                    retry_pause(attempt);
                }
                continue;
            }
            Err(e) => {
                last_err = format!("连接失败：{e}");
                if attempt < MAX_ATTEMPTS {
                    retry_pause(attempt);
                }
                continue;
            }
        };

        let status = resp.status();
        let content_len = resp
            .header("Content-Length")
            .and_then(|s| s.trim().parse::<u64>().ok());
        let range_info = resp.header("Content-Range").and_then(parse_content_range);
        let (append, total_expected) = if status == 206 {
            match range_info {
                Some((start, total)) if start == existing => (
                    existing > 0,
                    total.or_else(|| content_len.map(|l| l + existing)),
                ),
                _ => {
                    // 206 但起始位置不对（代理缓存/服务器实现异常）：清空重来
                    let _ = std::fs::remove_file(&part_path);
                    last_err = "续传范围与本地文件对不上".to_string();
                    if attempt < MAX_ATTEMPTS {
                        retry_pause(attempt);
                    }
                    continue;
                }
            }
        } else {
            // 200：要么首次下载，要么服务器忽略了 Range（必须从 0 覆盖重写）
            (
                false,
                content_len.or_else(|| range_info.and_then(|(_, t)| t)),
            )
        };

        let mut file = match if append {
            std::fs::OpenOptions::new().append(true).open(&part_path)
        } else {
            std::fs::File::create(&part_path)
        } {
            Ok(f) => f,
            Err(e) => {
                return Err(bad(format!("写文件失败（{}）：{e}", part_path.display())));
            }
        };
        let mut reader = resp.into_reader();
        let mut buf = [0u8; 64 * 1024];
        let mut have = if append { existing } else { 0 };
        on_progress(have, total_expected);
        let mut read_err: Option<std::io::Error> = None;
        loop {
            match reader.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    if let Err(e) = file.write_all(&buf[..n]) {
                        return Err(bad(format!("写文件失败：{e}")));
                    }
                    have += n as u64;
                    if last_emit.elapsed() >= Duration::from_millis(100) {
                        on_progress(have, total_expected);
                        last_emit = std::time::Instant::now();
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(e) => {
                    read_err = Some(e);
                    break;
                }
            }
        }
        let _ = file.flush();
        drop(file);
        on_progress(have, total_expected);

        if let Some(e) = read_err {
            // 保留 .part，下一轮从 have 处续传
            last_err = format!("{}（已保存 {have} 字节）", read_error_text(&e));
            if attempt < MAX_ATTEMPTS {
                retry_pause(attempt);
            }
            continue;
        }
        if let Some(total) = total_expected {
            if have < total {
                last_err = format!("文件没下完：{have}/{total} 字节");
                if attempt < MAX_ATTEMPTS {
                    retry_pause(attempt);
                }
                continue;
            }
            if have > total {
                let _ = std::fs::remove_file(&part_path);
                last_err = format!("文件长度异常：收到 {have} 字节，应为 {total}");
                if attempt < MAX_ATTEMPTS {
                    retry_pause(attempt);
                }
                continue;
            }
        }
        if have == 0 {
            let _ = std::fs::remove_file(&part_path);
            last_err = "服务器返回了空文件".to_string();
            if attempt < MAX_ATTEMPTS {
                retry_pause(attempt);
            }
            continue;
        }
        if path.exists() {
            let _ = std::fs::remove_file(&path);
        }
        std::fs::rename(&part_path, &path).map_err(|e| bad(format!("落盘失败：{e}")))?;
        finished = true;
        last_err.clear();
        break;
    }
    if !finished {
        return Err(bad(format!(
            "下载失败（已重试 {MAX_ATTEMPTS} 次）：{last_err}。已下载的部分保留在 .part 文件里，稍后重试会从断点续传"
        )));
    }

    // ④ 从磁盘统一计算 MD5 并读取文件头（续传/重下都按最终落盘内容算）
    let mut file = std::fs::File::open(&path)
        .map_err(|e| bad(format!("读取下载文件失败（{}）：{e}", path.display())))?;
    let mut ctx = md5::Context::new();
    let mut head: Vec<u8> = Vec::with_capacity(8);
    let mut total: u64 = 0;
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = file
            .read(&mut buf)
            .map_err(|e| bad(format!("读取下载文件失败：{e}")))?;
        if n == 0 {
            break;
        }
        if head.len() < 8 {
            let take = n.min(8 - head.len());
            head.extend_from_slice(&buf[..take]);
        }
        ctx.consume(&buf[..n]);
        total += n as u64;
    }
    drop(file);

    // N 网 API 返回的 name 有时不带扩展名（或与真实内容不符）。
    // 安装流程按魔数识别格式，但文件名补上真实后缀后：前端预检、资源管理器、baseName 都才认。
    if let Some(ext) = archive_ext_from_magic(&head) {
        let lower = safe_name.to_lowercase();
        if !lower.ends_with(&format!(".{ext}")) {
            let base = if lower.ends_with(".rar") || lower.ends_with(".zip") {
                &safe_name[..safe_name.len() - 4]
            } else if lower.ends_with(".7z") {
                &safe_name[..safe_name.len() - 3]
            } else {
                safe_name.as_str()
            };
            let fixed = format!("{base}.{ext}");
            let fixed_path = dest_dir.join(&fixed);
            if std::fs::rename(&path, &fixed_path).is_ok() {
                path = fixed_path;
                safe_name = fixed;
            }
        }
    }

    let md5_actual = format!("{:x}", ctx.compute());
    Ok(Downloaded {
        path,
        file_name: safe_name,
        md5_expected,
        md5_actual,
        bytes: total,
        version: meta_version,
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
    let url = format!("{api_base}/v1/games/{game}/mods/{mod_id}/files.json");
    let api = agent_for(&url);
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

/// 指定文件的版本号：`/v1/games/<game>/mods/<mod_id>/files/<file_id>.json`
/// 返回 `mod_version` / `version`（都可能缺省，拿不到返回空串）。
pub fn file_version(
    api_base: &str,
    api_key: &str,
    game: &str,
    mod_id: i64,
    file_id: i64,
) -> Result<String, KernelError> {
    let url = format!(
        "{api_base}/v1/games/{game}/mods/{mod_id}/files/{file_id}.json"
    );
    let api = agent_for(&url);
    let v = get_json(&api, &url, api_key)?;
    Ok(v.get("mod_version")
        .and_then(|x| x.as_str())
        .filter(|s| !s.trim().is_empty())
        .or_else(|| v.get("version").and_then(|x| x.as_str()))
        .map(|s| s.trim().to_string())
        .unwrap_or_default())
}

/// MOD 元数据里的图片地址：优先 `thumbnail_url`，没有再用 `picture_url`。
///
/// 走官方 API（`/v1/games/<game>/mods/<mod_id>.json`），不拼站内图片地址、不爬网页。
pub fn mod_picture(
    api_base: &str,
    api_key: &str,
    game: &str,
    mod_id: i64,
) -> Result<String, KernelError> {
    if api_key.trim().is_empty() {
        return Err(bad("还没填 N 网 API key（设置 → N 网）"));
    }
    let url = format!(
        "{api_base}/v1/games/{}/mods/{mod_id}.json",
        query_escape(game)
    );
    let api = agent_for(&url);
    let v = get_json(&api, &url, api_key)?;
    let pick = |k: &str| {
        v.get(k)
            .and_then(|x| x.as_str())
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
    };
    pick("thumbnail_url")
        .or_else(|| pick("picture_url"))
        .ok_or_else(|| bad(format!("N 网上的 MOD {mod_id} 没有封面图")))
}

/// 按魔数识别图片格式（不信任响应头；也用于校验磁盘缓存）
pub(crate) fn sniff_image_mime(b: &[u8]) -> Option<&'static str> {
    if b.len() >= 8 && &b[..8] == b"\x89PNG\r\n\x1a\n" {
        Some("image/png")
    } else if b.len() >= 3 && b[..3] == [0xFF, 0xD8, 0xFF] {
        Some("image/jpeg")
    } else if b.len() >= 6 && (&b[..6] == b"GIF87a" || &b[..6] == b"GIF89a") {
        Some("image/gif")
    } else if b.len() >= 12 && &b[..4] == b"RIFF" && &b[8..12] == b"WEBP" {
        Some("image/webp")
    } else {
        None
    }
}

/// 下载封面图（上限 8 MB，按魔数识别格式）。返回 (bytes, mime)。
pub fn fetch_image(url: &str) -> Result<(Vec<u8>, &'static str), KernelError> {
    if !(url.starts_with("https://") || url.starts_with("http://")) {
        return Err(bad("封面地址不是 http(s) 链接"));
    }
    const MAX: u64 = 8 * 1024 * 1024;
    let api = agent_for(url);
    let resp = api
        .get(url)
        .set("User-Agent", &ua())
        .set("Accept", "image/*")
        .call()
        .map_err(|e| bad(format!("下载封面失败：{e}")))?;
    let mut buf = Vec::new();
    resp.into_reader()
        .take(MAX + 1)
        .read_to_end(&mut buf)
        .map_err(|e| bad(format!("读取封面失败：{e}")))?;
    if buf.len() as u64 > MAX {
        return Err(bad("封面图超过 8 MB，已放弃"));
    }
    let mime = sniff_image_mime(&buf).ok_or_else(|| bad("下载到的不是图片"))?;
    Ok((buf, mime))
}

/// N 网 Requirements 里的一个依赖条目（`kind`: `mod` 站内 MOD / `external` 站外链接 / `dlc` 资料片）
#[derive(Debug, Clone, PartialEq)]
pub struct Requirement {
    pub mod_id: Option<i64>,
    pub name: String,
    pub url: String,
    pub notes: String,
    pub kind: &'static str,
}

fn gql(api: &ureq::Agent, url: &str, api_key: &str, payload: &serde_json::Value) -> Result<serde_json::Value, KernelError> {
    let body = serde_json::to_string(payload).map_err(|e| bad(format!("拼 GraphQL 请求失败：{e}")))?;
    let mut req = api
        .post(url)
        .set("User-Agent", &ua())
        .set("Content-Type", "application/json")
        .set("Accept", "application/json");
    if !api_key.trim().is_empty() {
        req = req.set("apikey", api_key);
    }
    let resp = req.send_string(&body).map_err(|e| match e {
        ureq::Error::Status(401, _) => bad("N 网拒绝了请求（401）：检查 API key 是否有效"),
        ureq::Error::Status(403, _) => bad("N 网拒绝（403）：该 MOD 或依赖列表不可见"),
        ureq::Error::Status(429, _) => bad("请求太频繁被限速（429），过几分钟再试"),
        other => bad(format!("请求 N 网 GraphQL 失败：{other}")),
    })?;
    let v = resp
        .into_json::<serde_json::Value>()
        .map_err(|e| bad(format!("N 网返回的不是 JSON：{e}")))?;
    if let Some(errs) = v.get("errors").and_then(|e| e.as_array()) {
        if !errs.is_empty() {
            let msg = errs
                .iter()
                .filter_map(|e| e.get("message").and_then(|m| m.as_str()))
                .collect::<Vec<_>>()
                .join("; ");
            return Err(bad(format!("N 网 GraphQL 返回错误：{msg}")));
        }
    }
    Ok(v)
}

/// 读一个 MOD 的依赖/Requirements（Nexus 公开 GraphQL v2，无需 API key 也能查公开 MOD）
///
/// 返回 `(mod_name, items)`；站内依赖带 `modId` 与链接，站外依赖/资料片也一并列出。
pub fn requirements(
    api_base: &str,
    api_key: &str,
    game: &str,
    mod_id: i64,
) -> Result<(String, Vec<Requirement>), KernelError> {
    let gql_url = format!("{}/v2/graphql", api_base.trim_end_matches('/'));
    let api = agent_for(&gql_url);
    let game_q = serde_json::json!({
        "query": "query($domain: String!){ game(domainName:$domain){ id name } }",
        "variables": { "domain": game }
    });
    let gv = gql(&api, &gql_url, api_key, &game_q)?;
    let gid = gv
        .pointer("/data/game/id")
        .and_then(|v| {
            v.as_str()
                .map(|s| s.to_string())
                .or_else(|| v.as_i64().map(|n| n.to_string()))
        })
        .ok_or_else(|| bad(format!("N 网上找不到游戏「{game}」")))?;

    let req_q = serde_json::json!({
        "query": "query($modId: ID!, $gameId: ID!){ mod(modId:$modId, gameId:$gameId){ name modRequirements(skipDisabledRequirements:true){ nexusRequirements(count:50, offset:0){ totalCount nodes{ modId gameId modName url externalRequirement notes } } dlcRequirements{ gameExpansion{ name } notes } } } }",
        "variables": { "modId": mod_id.to_string(), "gameId": gid }
    });
    let rv = gql(&api, &gql_url, api_key, &req_q)?;
    let m = rv
        .pointer("/data/mod")
        .ok_or_else(|| bad("N 网没有返回这个 MOD（可能已隐藏或删除）"))?;
    let mod_name = m.get("name").and_then(|x| x.as_str()).unwrap_or("").to_string();
    let mut out = Vec::new();
    let nodes = m
        .pointer("/modRequirements/nexusRequirements/nodes")
        .and_then(|x| x.as_array())
        .cloned()
        .unwrap_or_default();
    for n in nodes {
        let mid = n.get("modId").and_then(|x| {
            x.as_str()
                .and_then(|s| s.parse::<i64>().ok())
                .or_else(|| x.as_i64())
        });
        let mut name = n
            .get("modName")
            .and_then(|x| x.as_str())
            .unwrap_or("")
            .trim()
            .to_string();
        let notes = n
            .get("notes")
            .and_then(|x| x.as_str())
            .unwrap_or("")
            .trim()
            .to_string();
        let external = n
            .get("externalRequirement")
            .and_then(|x| x.as_bool())
            .unwrap_or(false);
        let mut url = n
            .get("url")
            .and_then(|x| x.as_str())
            .unwrap_or("")
            .trim()
            .to_string();
        if url.is_empty() {
            if let Some(id) = mid {
                url = format!("https://www.nexusmods.com/{game}/mods/{id}");
            }
        }
        if name.is_empty() {
            name = notes.clone();
        }
        if name.is_empty() && url.is_empty() {
            continue;
        }
        out.push(Requirement {
            mod_id: if external { None } else { mid },
            name,
            url,
            notes,
            kind: if external { "external" } else { "mod" },
        });
    }
    let dlcs = m
        .pointer("/modRequirements/dlcRequirements")
        .and_then(|x| x.as_array())
        .cloned()
        .unwrap_or_default();
    for d in dlcs {
        let name = d
            .pointer("/gameExpansion/name")
            .and_then(|x| x.as_str())
            .unwrap_or("")
            .trim()
            .to_string();
        let notes = d
            .get("notes")
            .and_then(|x| x.as_str())
            .unwrap_or("")
            .trim()
            .to_string();
        if name.is_empty() {
            continue;
        }
        out.push(Requirement {
            mod_id: None,
            name,
            url: String::new(),
            notes,
            kind: "dlc",
        });
    }
    Ok((mod_name, out))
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

    /// 应用内直接下载（依赖列表一键下载）：没有 nxm key/expires 时不带 query 参数，只靠 apikey 头
    #[test]
    fn download_direct_without_nxm_key_omits_query_params() {
        use std::io::{BufRead, BufReader, Write as _};
        use std::net::TcpListener;

        let body: Vec<u8> = b"PK-dummy-zip-bytes".to_vec();
        let body_srv = body.clone();
        let md5_hex = format!("{:x}", md5::compute(&body));
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let base = format!("http://127.0.0.1:{port}");
        let base_json = base.clone();
        let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let seen_srv = seen.clone();

        let server = std::thread::spawn(move || {
            for _ in 0..3 {
                let (mut sock, _) = listener.accept().unwrap();
                let mut reader = BufReader::new(sock.try_clone().unwrap());
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                seen_srv.lock().unwrap().push(line.clone());
                loop {
                    let mut h = String::new();
                    if reader.read_line(&mut h).unwrap() == 0 || h == "\r\n" {
                        break;
                    }
                }
                let (ctype, payload): (&str, Vec<u8>) = if line.contains("download_link.json") {
                    (
                        "application/json",
                        format!(r#"[{{"name":"Dep-1.0.zip","URI":"{base_json}/file"}}]"#).into_bytes(),
                    )
                } else if line.contains("files/2.json") {
                    ("application/json", format!(r#"{{"md5":"{md5_hex}"}}"#).into_bytes())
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

        let dest = std::env::temp_dir().join(format!("ck-nxm-direct-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dest);
        let link = NxmLink {
            game: "cyberpunk2077".into(),
            mod_id: 107,
            file_id: 2,
            key: String::new(),
            expires: String::new(),
            user_id: None,
        };
        let got = download(&link, "premium-key", &base, &dest).unwrap();
        assert_eq!(got.bytes, body.len() as u64);
        assert_eq!(got.file_name, "Dep-1.0.zip");
        server.join().unwrap();
        let lines = seen.lock().unwrap().clone();
        let dl_line = lines.iter().find(|l| l.contains("download_link.json")).unwrap();
        assert!(dl_line.contains("/v1/games/cyberpunk2077/mods/107/files/2/download_link.json"), "{dl_line}");
        assert!(!dl_line.contains("key="), "直接下载不应带 key/expires 参数：{dl_line}");
        assert!(!dl_line.contains("expires="), "直接下载不应带 key/expires 参数：{dl_line}");
        let _ = std::fs::remove_dir_all(&dest);
    }

    /// N 网 download_link 的 name 返回 CDN 标题时，必须用 files/{id}.json 的 file_name 命名
    #[test]
    fn download_uses_metadata_name_when_link_name_is_cdn_title() {
        use std::io::{BufRead, BufReader, Write as _};
        use std::net::TcpListener;

        let body: Vec<u8> = vec![0x50, 0x4b, 3, 4, 1, 2, 3];
        let body_srv = body.clone();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let base = format!("http://127.0.0.1:{port}");
        let base_json = base.clone();
        let server = std::thread::spawn(move || {
            for _ in 0..3 {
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
                let (ctype, payload): (&str, Vec<u8>) = if line.contains("download_link.json") {
                    (
                        "application/json",
                        format!(
                            r#"[{{"name":"Nexus Global Content Delivery Network","URI":"{base_json}/file"}}]"#
                        )
                        .into_bytes(),
                    )
                } else if line.contains("files/2.json") {
                    (
                        "application/json",
                        r#"{"md5":"","file_name":"Real Mod-2.0.zip"}"#.as_bytes().to_vec(),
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

        let dest = std::env::temp_dir().join(format!("ck-nxm-cdn-title-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dest);
        let link = parse_nxm("nxm://cyberpunk2077/mods/107/files/2?key=k&expires=1700000000").unwrap();
        let got = download(&link, "dummy-key", &base, &dest).unwrap();
        assert_eq!(got.file_name, "Real Mod-2.0.zip", "不能用 CDN 标题当文件名");
        assert!(got.path.ends_with("Real Mod-2.0.zip"), "{:?}", got.path);
        server.join().unwrap();
        let _ = std::fs::remove_dir_all(&dest);
    }

    /// 候选名都不可信时的兜底：不把 CDN 标题写进文件名
    #[test]
    fn pick_download_name_rejects_cdn_title() {
        assert_eq!(
            pick_download_name(
                None,
                Some("Nexus Global Content Delivery Network".into()),
                None,
                107,
                2
            ),
            "nexus-107-2.zip"
        );
        assert_eq!(
            pick_download_name(
                Some("Cool Mod-1.0.zip".into()),
                Some("Nexus Global Content Delivery Network".into()),
                None,
                107,
                2
            ),
            "Cool Mod-1.0.zip"
        );
        assert_eq!(
            pick_download_name(
                None,
                Some("Nexus Global Content Delivery Network".into()),
                Some("https://cdn.example/files/Game%20Patch.7z?md5=x".into()),
                1,
                2
            ),
            "nexus-1-2.zip",
            "URI 没放在参数里时应兜底"
        );
        assert_eq!(
            file_name_from_uri("https://cdn.example/files/Game%20Patch.7z?md5=x").as_deref(),
            Some("Game Patch.7z")
        );
    }

    /// 没有 API key 就直说，不要发请求
    #[test]
    fn download_requires_api_key() {
        let link = parse_nxm("nxm://cyberpunk2077/mods/1/files/2?key=k&expires=1").unwrap();
        let e = download(&link, "  ", "http://127.0.0.1:9", std::env::temp_dir().as_path())
            .unwrap_err();
        assert!(e.to_string().contains("API key"), "{e}");
    }

    #[test]
    fn proxy_server_parsing() {
        assert_eq!(pick_win_proxy_server("127.0.0.1:7890"), Some("127.0.0.1:7890"));
        assert_eq!(pick_win_proxy_server("http=127.0.0.1:7890;https=127.0.0.1:7891"), Some("127.0.0.1:7891"));
        assert_eq!(pick_win_proxy_server("https=127.0.0.1:7891;http=127.0.0.1:7890"), Some("127.0.0.1:7891"));
        assert_eq!(pick_win_proxy_server("  "), None);
        assert_eq!(pick_win_proxy_server("http=;https="), None);
    }

    #[test]
    fn local_target_bypasses_proxy() {
        assert!(is_local_target("http://127.0.0.1:12345/v1/foo"));
        assert!(is_local_target("https://localhost/foo"));
        assert!(!is_local_target("https://api.nexusmods.com/v1/foo"));
        assert!(!is_local_target("https://127.0.0.1.evil.example/foo"));
    }

    #[test]
    fn query_escape_keeps_nxm_key_intact() {
        assert_eq!(query_escape("abc-123_XYZ.~"), "abc-123_XYZ.~");
        assert_eq!(query_escape("a+b/c=d"), "a%2Bb%2Fc%3Dd");
    }

    /// 401/403 给出可操作提示，不再笼统归咎于 Premium
    #[test]
    fn http_error_messages_are_actionable() {
        use std::io::{BufRead, BufReader, Write as _};
        use std::net::TcpListener;

        for (status, expect) in [(401, "API key"), (403, "链接已过期")] {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let base = format!("http://127.0.0.1:{}", listener.local_addr().unwrap().port());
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
                let body = "{\"code\":403,\"message\":\"nope\"}";
                let head = format!(
                    "HTTP/1.1 {status} Forbidden\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                sock.write_all(head.as_bytes()).unwrap();
                sock.write_all(body.as_bytes()).unwrap();
                sock.flush().unwrap();
            });
            let link = parse_nxm("nxm://cyberpunk2077/mods/1/files/2?key=k&expires=1").unwrap();
            let e = download(&link, "dummy", &base, std::env::temp_dir().as_path()).unwrap_err();
            assert!(e.to_string().contains(expect), "status {status}: {e}");
            srv.join().unwrap();
        }
    }

    #[test]
    fn sniff_image_mime_by_magic() {
        assert_eq!(sniff_image_mime(b"\x89PNG\r\n\x1a\nrest"), Some("image/png"));
        assert_eq!(sniff_image_mime(&[0xFF, 0xD8, 0xFF, 0]), Some("image/jpeg"));
        assert_eq!(sniff_image_mime(b"GIF89a...."), Some("image/gif"));
        assert_eq!(sniff_image_mime(b"RIFF\0\0\0\0WEBPxx"), Some("image/webp"));
        assert_eq!(sniff_image_mime(b"<html>not an image</html>"), None);
        assert_eq!(sniff_image_mime(b""), None);
    }

    /// mod_picture：优先 thumbnail_url，退回 picture_url；没有图就报错
    #[test]
    fn mod_picture_picks_thumbnail_then_picture() {
        use std::io::{BufRead, BufReader, Write as _};
        use std::net::TcpListener;

        let cases: [(&str, &str, Result<&str, &str>); 3] = [
            (
                r#"{"thumbnail_url":"https://img.example/t.jpg","picture_url":"https://img.example/p.jpg"}"#,
                "t.jpg",
                Ok("https://img.example/t.jpg"),
            ),
            (
                r#"{"thumbnail_url":"","picture_url":"https://img.example/p.jpg"}"#,
                "p.jpg",
                Ok("https://img.example/p.jpg"),
            ),
            (r#"{"thumbnail_url":"","picture_url":""}"#, "none", Err("没有封面图")),
        ];
        for (json, label, want) in cases {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let base = format!("http://127.0.0.1:{}", listener.local_addr().unwrap().port());
            let body = json.to_string();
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
                let head = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                sock.write_all(head.as_bytes()).unwrap();
                sock.write_all(body.as_bytes()).unwrap();
                sock.flush().unwrap();
            });
            let got = mod_picture(&base, "dummy-key", "cyberpunk2077", 123);
            match want {
                Ok(url) => assert_eq!(got.unwrap(), url, "{label}"),
                Err(needle) => assert!(got.unwrap_err().to_string().contains(needle), "{label}"),
            }
            srv.join().unwrap();
        }
    }

    #[test]
    fn fetch_image_reads_bytes_and_rejects_non_images() {
        use std::io::{BufRead, BufReader, Write as _};
        use std::net::TcpListener;

        let png = b"\x89PNG\r\n\x1a\nfake-png-body".to_vec();
        let bodies: [(&str, Vec<u8>, bool); 2] = [
            ("image/png", png.clone(), true),
            ("text/html", b"<html>nope</html>".to_vec(), false),
        ];
        for (ctype, body, ok) in bodies {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let url = format!("http://127.0.0.1:{}/img", listener.local_addr().unwrap().port());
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
                let head = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                sock.write_all(head.as_bytes()).unwrap();
                sock.write_all(&body).unwrap();
                sock.flush().unwrap();
            });
            let got = fetch_image(&url);
            if ok {
                let (bytes, mime) = got.unwrap();
                assert_eq!(bytes, png);
                assert_eq!(mime, "image/png");
            } else {
                assert!(got.unwrap_err().to_string().contains("不是图片"));
            }
            srv.join().unwrap();
        }
        assert!(fetch_image("file:///etc/passwd").unwrap_err().to_string().contains("http"));
    }

    /// N 网返回的 name 不带扩展名时，应按下载内容的魔数补成 .zip（前端/安装都按后缀认）
    #[test]
    fn download_adds_extension_from_magic() {
        use std::io::{BufRead, BufReader, Write as _};
        use std::net::TcpListener;

        let body: Vec<u8> = b"PK\x03\x04fake-zip-content".to_vec();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://127.0.0.1:{}", listener.local_addr().unwrap().port());
        let base_srv = base.clone();
        let body_srv = body.clone();
        let server = std::thread::spawn(move || {
            for _ in 0..3 {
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
                let (ctype, payload): (&str, Vec<u8>) = if line.contains("download_link.json") {
                    (
                        "application/json",
                        format!(r#"[{{"name":"Cool Mod-1.0","URI":"{base_srv}/file"}}]"#).into_bytes(),
                    )
                } else if line.contains("files/2.json") {
                    ("application/json", br#"{"md5":"x"}"#.to_vec())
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

        let dest = std::env::temp_dir().join(format!("ck-nxm-ext-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dest);
        let link = parse_nxm("nxm://cyberpunk2077/mods/1/files/2?key=k&expires=1").unwrap();
        let got = download(&link, "dummy", &base, &dest).unwrap();
        assert_eq!(got.file_name, "Cool Mod-1.0.zip");
        assert!(got.path.ends_with("Cool Mod-1.0.zip"), "{:?}", got.path);
        assert_eq!(std::fs::read(&got.path).unwrap(), body);
        server.join().unwrap();
        let _ = std::fs::remove_dir_all(&dest);
    }

    /// 下载中途被 CDN / 代理截断（unexpected end of file）时：保留 .part，带 Range 续传，
    /// 最终文件内容与 MD5 必须完整。
    #[test]
    fn download_resumes_after_unexpected_eof() {
        use std::io::{BufRead, BufReader, Write as _};
        use std::net::TcpListener;

        let body: Vec<u8> = {
            let mut v = b"PK\x03\x04".to_vec();
            v.extend((0..1996u32).map(|i| (i % 251) as u8));
            v
        };
        let full_len = body.len();
        let half = full_len / 2;
        let md5_hex = format!("{:x}", md5::compute(&body));
        let body_srv = body.clone();

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let base = format!("http://127.0.0.1:{port}");
        let base_json = base.clone();
        let md5_json = md5_hex.clone();
        let range_seen = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let range_flag = range_seen.clone();

        // 共 4 个连接：换直链、文件元数据、第一次下载（截断）、续传（206）
        let server = std::thread::spawn(move || {
            for n in 0..4 {
                let (mut sock, _) = listener.accept().unwrap();
                let mut reader = BufReader::new(sock.try_clone().unwrap());
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                let mut headers = String::new();
                loop {
                    let mut h = String::new();
                    if reader.read_line(&mut h).unwrap() == 0 || h == "\r\n" {
                        break;
                    }
                    headers.push_str(&h);
                }
                if line.contains("download_link.json") {
                    let payload = format!(
                        r#"[{{"name":"Truncated-1.0.zip","URI":"{base_json}/file"}}]"#
                    )
                    .into_bytes();
                    let head = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        payload.len()
                    );
                    sock.write_all(head.as_bytes()).unwrap();
                    sock.write_all(&payload).unwrap();
                } else if line.contains("files/2.json") {
                    let payload = format!(r#"{{"md5":"{md5_json}"}}"#).into_bytes();
                    let head = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        payload.len()
                    );
                    sock.write_all(head.as_bytes()).unwrap();
                    sock.write_all(&payload).unwrap();
                } else if n == 2 {
                    // 第一次下载：声明完整 Content-Length，但只发一半就断
                    let head = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/zip\r\nContent-Length: {full_len}\r\nConnection: close\r\n\r\n"
                    );
                    sock.write_all(head.as_bytes()).unwrap();
                    sock.write_all(&body_srv[..half]).unwrap();
                    let _ = sock.flush();
                    // drop socket -> 客户端读到 UnexpectedEof
                } else {
                    // 续传：必须带 Range: bytes=<half>-
                    if headers.to_lowercase().contains(&format!("range: bytes={half}-")) {
                        range_flag.store(true, std::sync::atomic::Ordering::SeqCst);
                    }
                    let rest = &body_srv[half..];
                    let head = format!(
                        "HTTP/1.1 206 Partial Content\r\nContent-Type: application/zip\r\nContent-Range: bytes {half}-{}/{}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        full_len - 1,
                        full_len,
                        rest.len()
                    );
                    sock.write_all(head.as_bytes()).unwrap();
                    sock.write_all(rest).unwrap();
                    let _ = sock.flush();
                }
            }
        });

        let dest = std::env::temp_dir().join(format!("ck-nxm-resume-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dest);
        let link = parse_nxm("nxm://cyberpunk2077/mods/1/files/2?key=k&expires=1").unwrap();
        let got = download(&link, "dummy", &base, &dest).unwrap();
        assert!(range_seen.load(std::sync::atomic::Ordering::SeqCst), "续传必须带 Range 头");
        assert_eq!(got.bytes, full_len as u64);
        assert_eq!(got.md5_ok(), Some(true));
        assert_eq!(std::fs::read(&got.path).unwrap(), body);
        assert!(!dest.join("Truncated-1.0.zip.part").exists(), ".part 成功后应被改名清理");
        server.join().unwrap();
        let _ = std::fs::remove_dir_all(&dest);
    }

    #[test]
    fn content_range_and_local_proxy_info() {
        assert_eq!(parse_content_range("bytes 100-199/200"), Some((100, Some(200))));
        assert_eq!(parse_content_range("bytes 0-0/*"), Some((0, None)));
        assert_eq!(parse_content_range("garbage"), None);
        assert_eq!(proxy_info("http://127.0.0.1:9/cdn").source, "local");
    }

    /// 首次请求在握手/读头阶段被对端提前关闭（unexpected end of file）时，
    /// 应自动退避重试而不是直接把瞬时网络抖动抛给界面
    #[test]
    fn get_json_retries_transient_eof() {
        use std::io::{BufRead, BufReader, Write as _};
        use std::net::TcpListener;
        use std::sync::atomic::{AtomicUsize, Ordering};

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let hits = std::sync::Arc::new(AtomicUsize::new(0));
        let hits_srv = hits.clone();
        let server = std::thread::spawn(move || {
            for _ in 0..2 {
                let (mut sock, _) = listener.accept().unwrap();
                let mut reader = BufReader::new(sock.try_clone().unwrap());
                let mut line = String::new();
                let _ = reader.read_line(&mut line);
                loop {
                    let mut h = String::new();
                    if reader.read_line(&mut h).unwrap_or(0) == 0 || h == "\r\n" {
                        break;
                    }
                }
                if hits_srv.fetch_add(1, Ordering::SeqCst) == 0 {
                    // 模拟 CDN/代理在 TLS 握手阶段直接断开
                    drop(sock);
                } else {
                    let payload = br#"{"ok":true,"name":"Real Mod"}"#;
                    let head = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        payload.len()
                    );
                    sock.write_all(head.as_bytes()).unwrap();
                    sock.write_all(payload).unwrap();
                    let _ = sock.flush();
                }
            }
        });

        let url = format!("http://127.0.0.1:{port}/download_link.json");
        let agent = agent_for(&url);
        let v = get_json(&agent, &url, "dummy").unwrap();
        assert_eq!(v["name"], "Real Mod");
        assert_eq!(hits.load(Ordering::SeqCst), 2);
        server.join().unwrap();
    }

}
