//! 游戏描述（game profile）。
//!
//! 引擎（安装 / 部署 / 冲突 / 卸载 / 漂移）必须与具体游戏无关；一款游戏的特殊性全部写在这里：
//! 目标目录长什么样、加载顺序怎么干预、有哪些前置框架、怎么识别安装目录。
//!
//! 加一款新游戏 = 在这里加一条，**不动引擎**。这是本模块能撑住第二款游戏的前提。

/// 加载顺序的干预方式
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoadOrder {
    /// 往 `<archiveDir>/modlist.txt` 写文件名，靠前的先加载（赛博朋克 2077）
    ModlistTxt,
    /// 游戏没有可干预的加载顺序（纯文件覆盖型）
    None,
}

#[derive(Debug, Clone, Copy)]
pub struct Framework {
    pub name: &'static str,
    /// 标志路径（相对游戏根）
    pub path: &'static str,
    /// 其它可接受的存在标志（同一框架不同版本/新旧布局）
    pub alts: &'static [&'static str],
    /// 缺失时是否算硬错误（UI 会标红）
    pub required: bool,
    /// 依赖链说明：缺失时谁会跟着失效
    pub feeds: &'static [&'static str],
    /// 官方 GitHub 仓库（owner/repo）：仅用于把依赖里的 GitHub 外链识别为对应前置框架；
    /// 渠道已改走 N 网，不再从这里下载。
    pub repo: Option<&'static str>,
    /// N 网 MOD id：部署中心「从 N 网下载缺失前置」与依赖页「下载前置」取该 MOD 的 MAIN 文件；
    /// None 表示随游戏附带或 N 网上没有对应条目（如 REDmod）。
    pub nexus_mod: Option<i64>,
}

pub struct GameProfile {
    pub id: &'static str,
    pub name: &'static str,
    /// 判断「这个目录是这款游戏的根」：任一标志存在即认
    pub detect: &'static [&'static str],
    /// 压缩包里出现这些顶层目录时，直接映射到游戏根
    pub roots: &'static [&'static str],
    /// archive 所在目录（相对游戏根），加载顺序用
    pub archive_dir: Option<&'static str>,
    pub load_order: LoadOrder,
    /// 前置框架体检
    pub frameworks: &'static [Framework],
    /// 给用户看的备注（哪些 MOD 类型需要额外前置等）
    pub notes: &'static str,
}

const CP2077_FRAMEWORKS: &[Framework] = &[
    Framework {
        name: "RED4ext",
        path: "red4ext/RED4ext.dll",
        alts: &[],
        required: true,
        feeds: &["ArchiveXL", "TweakXL", "Codeware"],
        repo: Some("WopsS/RED4ext"),
        nexus_mod: Some(2380),
    },
    Framework {
        name: "redscript",
        path: "engine/tools/scc.exe",
        alts: &[],
        required: true,
        feeds: &[],
        repo: Some("jac3km4/redscript"),
        nexus_mod: Some(1511),
    },
    Framework {
        name: "ArchiveXL",
        path: "red4ext/plugins/ArchiveXL/ArchiveXL.dll",
        alts: &[],
        required: false,
        feeds: &[],
        repo: Some("psiberx/cp2077-archive-xl"),
        nexus_mod: Some(4198),
    },
    Framework {
        name: "TweakXL",
        path: "red4ext/plugins/TweakXL/TweakXL.dll",
        alts: &[],
        required: false,
        feeds: &[],
        repo: Some("psiberx/cp2077-tweak-xl"),
        nexus_mod: Some(4197),
    },
    Framework {
        name: "Codeware",
        path: "red4ext/plugins/Codeware/Codeware.dll",
        alts: &[],
        required: false,
        feeds: &[],
        repo: Some("psiberx/cp2077-codeware"),
        nexus_mod: Some(7780),
    },
    Framework {
        name: "CET",
        path: "bin/x64/plugins/cyber_engine_tweaks.asi",
        alts: &[],
        required: false,
        feeds: &[],
        repo: Some("maximegmd/CyberEngineTweaks"),
        nexus_mod: Some(107),
    },
    Framework {
        name: "Input Loader",
        path: "red4ext/plugins/input_loader/input_loader.dll",
        alts: &["r6/input", "r6/cache/inputContexts.xml"],
        required: false,
        feeds: &[],
        repo: Some("jackhumbert/cyberpunk2077-input-loader"),
        nexus_mod: Some(4575),
    },
    Framework {
        name: "REDmod",
        path: "tools/redmod/bin/redMod.exe",
        alts: &[],
        required: false,
        feeds: &[],
        repo: None,
        nexus_mod: None,
    },
];

static PROFILES: &[GameProfile] = &[
    GameProfile {
        id: "cyberpunk2077",
        name: "赛博朋克 2077",
        detect: &["bin/x64/Cyberpunk2077.exe", "archive/pc/content", "r6"],
        roots: &[
            "archive", "r6", "bin", "red4ext", "mods", "engine", "tools", "user",
        ],
        archive_dir: Some("archive/pc/mod"),
        load_order: LoadOrder::ModlistTxt,
        frameworks: CP2077_FRAMEWORKS,
        notes: "archive 先加载者胜；REDmod（mods/）排在所有 archive 之后且只能靠文件夹名排序",
    },
    GameProfile {
        id: "generic",
        name: "通用（其他游戏 / 纯文件覆盖）",
        // 没有可靠标志：允许用户自己指定任意目录
        detect: &[],
        roots: &[
            "data", "mods", "bin", "engine", "content", "assets", "plugins", "user",
        ],
        archive_dir: None,
        load_order: LoadOrder::None,
        frameworks: &[],
        notes: "只做「解压 → 部署 → 干净卸载」，不干预加载顺序、不做 archive 解析",
    },
];

pub fn all() -> &'static [GameProfile] {
    PROFILES
}

pub fn get(id: &str) -> Option<&'static GameProfile> {
    PROFILES.iter().find(|p| p.id == id)
}

pub fn default_id() -> &'static str {
    "cyberpunk2077"
}

/// 目录看起来像这款游戏吗（任一标志命中即算）
pub fn detects(profile: &GameProfile, dir: &std::path::Path) -> bool {
    if !dir.exists() {
        return false;
    }
    if profile.detect.is_empty() {
        // 通用档不猜，交给用户
        return true;
    }
    profile.detect.iter().any(|rel| dir.join(rel).exists())
}

/// 认得的顶层目录（安装时判断「落点是否合理」）
pub fn known_roots(profile: &GameProfile) -> &'static [&'static str] {
    profile.roots
}
