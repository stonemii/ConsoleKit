//! 云端仓库（Contents API）：书签备份与剪藏镜像共用的那一套。
//!
//! 为什么放在内核：书签域和剪藏域都要「把一份 JSON 存到 Gitee/GitHub，或从那里读回来」，
//! 两侧各写一遍的话，Gitee 的 `access_token` 走 query、GitHub 走 Bearer、更新要带 sha
//! 这些差异会各错一次。配置也只有一份（`config.json` 的 `shell.remote`），
//! 由设置页统一维护，模块只读。
//!
//! 只读配置：模块**没有**写权限（R6）——`from_shared` 只读，写由壳的设置页负责。

use serde_json::Value;

use crate::config::ConfigStore;
use crate::error::KernelError;

/// 一个远端仓库 + 某模块要读写的文件路径
#[derive(Debug, Clone)]
pub struct RemoteRepo {
    /// gitee | github
    pub platform: String,
    pub owner: String,
    pub repo: String,
    pub branch: String,
    /// 文件在仓库里的相对路径
    pub path: String,
    pub token: String,
    /// 自建实例的 API 根（留空 = 官方）；Gitee 企业版 / GitHub Enterprise 用
    pub api_base: String,
}

/// 设置页里 `shell.remote` 的默认值（公开信息，不含 token）
pub const DEFAULT_PLATFORM: &str = "gitee";
pub const DEFAULT_BRANCH: &str = "master";

impl RemoteRepo {
    /// 从壳的共享配置里取某个模块的仓库设置。
    ///
    /// `path_key` 是配置里该模块的文件路径字段（如 `bookmarksPath`），
    /// `default_path` 是没配时的兜底。owner/repo 任一为空即视为「未配置」。
    pub fn from_shared(config: &ConfigStore, path_key: &str, default_path: &str) -> Option<Self> {
        let raw = config.get_shell("remote")?;
        Self::from_value(&raw, path_key, default_path)
    }

    pub fn from_value(raw: &Value, path_key: &str, default_path: &str) -> Option<Self> {
        let s = |k: &str| {
            raw.get(k)
                .and_then(|v| v.as_str())
                .map(|v| v.trim().to_string())
                .filter(|v| !v.is_empty())
        };
        let owner = s("owner")?;
        let repo = s("repo")?;
        Some(Self {
            platform: s("platform").unwrap_or_else(|| DEFAULT_PLATFORM.to_string()),
            owner,
            repo,
            branch: s("branch").unwrap_or_else(|| DEFAULT_BRANCH.to_string()),
            path: s(path_key).unwrap_or_else(|| default_path.to_string()),
            token: s("token").unwrap_or_default(),
            api_base: s("apiBase").unwrap_or_default(),
        })
    }

    pub fn is_github(&self) -> bool {
        self.platform.eq_ignore_ascii_case("github")
    }

    /// 界面上展示用：`Gitee · owner/repo@branch`
    pub fn label(&self) -> String {
        format!(
            "{} · {}/{}@{}",
            if self.is_github() { "GitHub" } else { "Gitee" },
            self.owner,
            self.repo,
            self.branch
        )
    }

    fn root(&self) -> String {
        let custom = self.api_base.trim().trim_end_matches('/');
        if !custom.is_empty() {
            return custom.to_string();
        }
        if self.is_github() {
            "https://api.github.com".to_string()
        } else {
            "https://gitee.com/api/v5".to_string()
        }
    }

    fn encoded_path_of(path: &str) -> String {
        path.split('/')
            .filter(|s| !s.is_empty())
            .map(urlencode)
            .collect::<Vec<_>>()
            .join("/")
    }

    /// 任意相对路径的 Contents API 地址（Gitee 的 token 走 query，GitHub 走请求头）
    fn content_url_for(&self, path: &str, with_token: bool) -> String {
        let base = format!(
            "{}/repos/{}/{}/contents/{}",
            self.root(),
            self.owner,
            self.repo,
            Self::encoded_path_of(path)
        );
        let branch = urlencode(&self.branch);
        if self.is_github() {
            format!("{base}?ref={branch}")
        } else if with_token && !self.token.is_empty() {
            format!("{base}?access_token={}&ref={branch}", urlencode(&self.token))
        } else {
            format!("{base}?ref={branch}")
        }
    }

    /// Contents API 的地址（Gitee 的 token 走 query，GitHub 走请求头）
    pub fn content_url(&self, with_token: bool) -> String {
        self.content_url_for(&self.path, with_token)
    }

    /// 两个平台的鉴权头不同：GitHub 走 Bearer，Gitee 走 query/body 里的 access_token
    fn headers(&self) -> Vec<(String, String)> {
        let mut out = vec![("User-Agent".to_string(), "ConsoleKit".to_string())];
        if self.is_github() {
            out.push(("Accept".to_string(), "application/vnd.github+json".to_string()));
            if !self.token.is_empty() {
                out.push(("Authorization".to_string(), format!("Bearer {}", self.token)));
            }
        } else {
            out.push(("Accept".to_string(), "application/json".to_string()));
        }
        out
    }

    fn describe_http(&self, code: u16) -> String {
        match code {
            401 => "Token 无效或已过期".into(),
            403 => "Token 没有权限（私有库要确认令牌对它可见）".into(),
            404 => format!("仓库 / 分支 / 文件不存在：{}", self.label()),
            _ => format!("HTTP {code}"),
        }
    }

    /// 读取文件。`Ok(None)` 表示文件还不存在（首次备份的正常情况）。
    pub fn fetch(&self) -> Result<Option<(String, Option<String>)>, KernelError> {
        self.fetch_path(&self.path)
    }

    /// 读取任意相对路径（剪藏按日期拆成多个文件后要按路径取）
    pub fn fetch_path(
        &self,
        path: &str,
    ) -> Result<Option<(String, Option<String>)>, KernelError> {
        let url = self.content_url_for(path, true);
        let mut req = ureq::get(&url);
        for (k, v) in self.headers() {
            req = req.header(&k, &v);
        }
        match req.call() {
            Ok(mut r) => {
                let v: Value = r
                    .body_mut()
                    .read_json()
                    .map_err(|e| KernelError::Module(format!("返回不是 JSON：{e}")))?;
                // ⚠ Gitee 对不存在的路径返回 200 + `[]`，不是 404
                let Some(raw) = v.get("content").and_then(|c| c.as_str()) else {
                    return Ok(None);
                };
                let bytes = base64::Engine::decode(
                    &base64::engine::general_purpose::STANDARD,
                    raw.split_whitespace().collect::<String>(),
                )
                .map_err(|e| KernelError::Module(format!("base64 解码失败：{e}")))?;
                let sha = v.get("sha").and_then(|s| s.as_str()).map(|s| s.to_string());
                Ok(Some((String::from_utf8_lossy(&bytes).to_string(), sha)))
            }
            Err(ureq::Error::StatusCode(code)) => {
                if code == 404 {
                    Ok(None)
                } else {
                    Err(KernelError::Module(self.describe_http(code)))
                }
            }
            Err(e) => Err(KernelError::Module(format!("连不上仓库：{e}"))),
        }
    }

    /// 列目录（Contents API 的数组响应）。
    ///
    /// 目录不存在 / 为空都返回空 vec：Gitee 给 `[]` + 200，GitHub 给 404，这里统一掉。
    pub fn list_dir(&self, dir: &str) -> Result<Vec<RemoteEntry>, KernelError> {
        if self.token.trim().is_empty() {
            return Err(KernelError::Module(
                "还没填访问令牌（设置 → 云端仓库）".into(),
            ));
        }
        let url = self.content_url_for(dir, true);
        let mut req = ureq::get(&url);
        for (k, v) in self.headers() {
            req = req.header(&k, &v);
        }
        match req.call() {
            Ok(mut r) => {
                let v: Value = r
                    .body_mut()
                    .read_json()
                    .map_err(|e| KernelError::Module(format!("目录返回不是 JSON：{e}")))?;
                if v.is_null() {
                    return Ok(Vec::new());
                }
                let Some(arr) = v.as_array() else {
                    // 单文件响应（Map）说明这个路径是个文件不是目录
                    return Err(KernelError::Module(format!(
                        "远端路径不是目录：{dir}（请检查「剪藏存放目录」设置）"
                    )));
                };
                Ok(arr
                    .iter()
                    .filter_map(|it| {
                        let name = it.get("name").and_then(|x| x.as_str())?.to_string();
                        let typ = it.get("type").and_then(|x| x.as_str()).unwrap_or("file");
                        Some(RemoteEntry {
                            path: it
                                .get("path")
                                .and_then(|x| x.as_str())
                                .unwrap_or(&name)
                                .to_string(),
                            sha: it
                                .get("sha")
                                .and_then(|x| x.as_str())
                                .unwrap_or("")
                                .to_string(),
                            is_dir: typ == "dir",
                            name,
                        })
                    })
                    .collect())
            }
            Err(ureq::Error::StatusCode(404)) => Ok(Vec::new()),
            Err(ureq::Error::StatusCode(code)) => Err(KernelError::Module(self.describe_http(code))),
            Err(e) => Err(KernelError::Module(format!("连不上仓库：{e}"))),
        }
    }

    /// 写请求的规划结果（纯数据）。
    ///
    /// 抽出来是为了能确定性地测「两个平台的差异」：Gitee 用 POST + token 在 body，
    /// GitHub 用 PUT + Authorization 头。真实发送只是把这份规划丢给 ureq。
    pub fn upload_plan(&self, content: &str, sha: Option<&str>, message: &str) -> UploadPlan {
        self.upload_plan_at(&self.path, content, sha, message)
    }

    /// 任意相对路径的写请求规划
    fn upload_plan_at(
        &self,
        path: &str,
        content: &str,
        sha: Option<&str>,
        message: &str,
    ) -> UploadPlan {
        let b64 = base64::Engine::encode(
            &base64::engine::general_purpose::STANDARD,
            content.as_bytes(),
        );
        if self.is_github() {
            let mut body = serde_json::json!({
                "message": message,
                "content": b64,
                "branch": self.branch,
            });
            if let Some(sha) = sha {
                body["sha"] = Value::String(sha.to_string());
            }
            let mut headers = vec![
                ("Accept".to_string(), "application/vnd.github+json".to_string()),
                ("User-Agent".to_string(), "ConsoleKit".to_string()),
            ];
            if !self.token.is_empty() {
                headers.push(("Authorization".to_string(), format!("Bearer {}", self.token)));
            }
            UploadPlan {
                method: "PUT",
                url: self.content_url_for(path, false),
                body,
                headers,
            }
        } else {
            let mut body = serde_json::json!({
                "access_token": self.token,
                "content": b64,
                "message": message,
                "branch": self.branch,
            });
            if let Some(sha) = sha {
                body["sha"] = Value::String(sha.to_string());
            }
            // Gitee 的规则：新建用 POST，更新已有文件必须 PUT + sha；
            // 之前这里写死 POST，更新会被 400 拒掉（回写云端"没效果"的根因）
            UploadPlan {
                method: if sha.is_some() { "PUT" } else { "POST" },
                url: self.content_url_for(path, false),
                body,
                headers: vec![
                    ("Accept".to_string(), "application/json".to_string()),
                    ("User-Agent".to_string(), "ConsoleKit".to_string()),
                ],
            }
        }
    }

    /// 写入文件（覆盖）。更新已有文件时自动带上 sha——Contents API 的乐观锁。
    pub fn upload(&self, content: &str, message: &str) -> Result<Value, KernelError> {
        self.upload_at(&self.path, content, message)
    }

    /// 写入任意相对路径（剪藏按日期拆分后逐文件写）
    pub fn upload_at(&self, path: &str, content: &str, message: &str) -> Result<Value, KernelError> {
        if self.token.trim().is_empty() {
            return Err(KernelError::Module(
                "还没填访问令牌（设置 → 云端仓库）".into(),
            ));
        }
        let existing = self.fetch_path(path)?.and_then(|(_, sha)| sha);
        let plan = self.upload_plan_at(path, content, existing.as_deref(), message);

        let mut req = if plan.method == "PUT" {
            ureq::put(&plan.url)
        } else {
            ureq::post(&plan.url)
        };
        for (k, v) in &plan.headers {
            req = req.header(k, v);
        }
        let mut resp = req.send_json(&plan.body).map_err(|e| match e {
            ureq::Error::StatusCode(c) => KernelError::Module(self.describe_http(c)),
            other => KernelError::Module(format!("上传失败：{other}")),
        })?;
        let _: Value = resp.body_mut().read_json().unwrap_or(Value::Null);
        Ok(serde_json::json!({
            "repo": self.label(),
            "path": path,
            "branch": self.branch,
            "sha": existing,
            "method": plan.method,
        }))
    }
}

/// 远端目录里的一项
#[derive(Debug, Clone)]
pub struct RemoteEntry {
    pub name: String,
    /// 仓库内相对路径
    pub path: String,
    pub sha: String,
    pub is_dir: bool,
}

/// 一次写请求的完整描述（方法 / 地址 / body / 头）
pub struct UploadPlan {
    pub method: &'static str,
    pub url: String,
    pub body: Value,
    pub headers: Vec<(String, String)>,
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

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn repo(platform: &str) -> RemoteRepo {
        RemoteRepo::from_value(
            &json!({
                "platform": platform, "owner": "milay", "repo": "clippings-storage",
                "branch": "master", "token": "tk", "bookmarksPath": "consolekit/bookmarks.json"
            }),
            "bookmarksPath",
            "fallback.json",
        )
        .unwrap()
    }

    #[test]
    fn url_shapes_differ_per_platform() {
        let g = repo("gitee");
        let gurl = g.content_url(true);
        assert!(gurl.starts_with("https://gitee.com/api/v5/repos/milay/clippings-storage/contents/consolekit/bookmarks.json"));
        assert!(gurl.contains("access_token=tk"), "Gitee 令牌走 query：{gurl}");
        assert!(!gurl.contains("access_token") || !g.is_github());

        let h = repo("github");
        let hurl = h.content_url(true);
        assert!(hurl.starts_with("https://api.github.com/repos/milay/clippings-storage/contents/"));
        assert!(!hurl.contains("access_token"), "GitHub 令牌不能进 URL：{hurl}");
        assert!(hurl.contains("ref=master"));
    }

    #[test]
    fn path_and_branch_are_encoded() {
        let r = RemoteRepo::from_value(
            &json!({ "owner": "a", "repo": "b", "branch": "feat/x", "clippingsPath": "clippings/备份.json" }),
            "clippingsPath",
            "x.json",
        )
        .unwrap();
        assert_eq!(r.path, "clippings/备份.json", "配置里的路径要保留原文");
        let url = r.content_url(false);
        assert!(url.contains("clippings/%E5%A4%87%E4%BB%BD.json"), "{url}");
        assert!(url.contains("ref=feat%2Fx"), "分支要编码：{url}");
    }

    #[test]
    fn missing_owner_or_repo_means_unconfigured() {
        assert!(RemoteRepo::from_value(&json!({ "repo": "b" }), "p", "d").is_none());
        assert!(RemoteRepo::from_value(&json!({ "owner": "a" }), "p", "d").is_none());
        assert!(RemoteRepo::from_value(&json!({}), "p", "d").is_none());
    }

    #[test]
    fn falls_back_to_default_path_and_branch() {
        let r = RemoteRepo::from_value(&json!({ "owner": "a", "repo": "b" }), "missing", "d.json").unwrap();
        assert_eq!(r.path, "d.json");
        assert_eq!(r.branch, DEFAULT_BRANCH);
        assert_eq!(r.platform, DEFAULT_PLATFORM);
    }

    /// 上传：Gitee 把令牌放 body、GitHub 放 Authorization 头 —— 两个平台唯一的硬差异。
    /// 断言的是「给 ureq 的请求长什么样」，不依赖网络（套接字版在 Windows 上会偶发 RST）。
    #[test]
    fn upload_plan_differs_per_platform() {
        let gitee = RemoteRepo::from_value(
            &json!({ "platform": "gitee", "owner": "a", "repo": "b", "branch": "main",
                     "token": "tk-gitee", "bookmarksPath": "x.json" }),
            "bookmarksPath",
            "d",
        )
        .unwrap();
        let g = gitee.upload_plan("{\"a\":1}", None, "msg");
        assert_eq!(g.method, "POST", "Gitee 用 POST");
        assert_eq!(g.body["access_token"], "tk-gitee", "令牌在 body");
        assert_eq!(g.body["branch"], "main");
        assert!(!g.url.contains("access_token"), "写请求的令牌不进 URL：{}", g.url);
        assert!(
            !g.headers.iter().any(|(k, _)| k.eq_ignore_ascii_case("authorization")),
            "Gitee 不该带 Authorization"
        );
        // content 是 base64，解回来应是原文
        use base64::Engine as _;
        let decoded = base64::engine::general_purpose::STANDARD
            .decode(g.body["content"].as_str().unwrap())
            .unwrap();
        assert_eq!(String::from_utf8(decoded).unwrap(), "{\"a\":1}");
        assert!(g.body.get("sha").is_none(), "首次写入不带 sha");

        // 更新已有文件：Gitee 必须 PUT + sha（写死 POST 会被 400 拒）
        let g_up = gitee.upload_plan("{\"a\":2}", Some("sha-old"), "msg");
        assert_eq!(g_up.method, "PUT", "Gitee 更新已有文件要用 PUT");
        assert_eq!(g_up.body["sha"], "sha-old");
        assert_eq!(g_up.body["access_token"], "tk-gitee");

        let github = RemoteRepo::from_value(
            &json!({ "platform": "github", "owner": "a", "repo": "b", "token": "tk-gh",
                     "bookmarksPath": "x.json" }),
            "bookmarksPath",
            "d",
        )
        .unwrap();
        let h = github.upload_plan("{}", Some("sha123"), "msg");
        assert_eq!(h.method, "PUT", "GitHub 用 PUT");
        assert!(h.body.get("access_token").is_none(), "GitHub 令牌不进 body");
        assert!(
            h.headers
                .iter()
                .any(|(k, v)| k.eq_ignore_ascii_case("authorization") && v == "Bearer tk-gh"),
            "GitHub 令牌在 Authorization 头"
        );
        assert_eq!(h.body["sha"], "sha123", "覆盖已有文件要带 sha");
        assert!(h.url.starts_with("https://api.github.com/repos/a/b/contents/x.json"));
    }

    #[test]
    fn api_base_override_wins() {
        let r = RemoteRepo::from_value(
            &json!({ "owner": "a", "repo": "b", "apiBase": "http://127.0.0.1:8899/" }),
            "p",
            "d",
        )
        .unwrap();
        assert!(r.content_url(false).starts_with("http://127.0.0.1:8899/repos/a/b/contents/"));
    }
}
