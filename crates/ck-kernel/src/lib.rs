//! ConsoleKit 内核（方案 §4.1）
//!
//! 模块契约的唯一定义点。模块 crate 只准依赖本 crate（R1）；
//! 跨域通信只走 [`events::EventBus`]（R7）。

pub mod config;
pub mod db;
pub mod error;
pub mod events;
pub mod remote;
pub mod task;

pub use task::TaskCenter;

use std::sync::Arc;

pub use config::ConfigStore;
pub use db::KernelDb;
pub use error::KernelError;
pub use events::EventBus;
pub use remote::{RemoteEntry, RemoteRepo};

/// 统一域标识（brief §2：app | skill | command | bookmark）
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DomainId {
    App,
    Skill,
    Command,
    Bookmark,
    Clippings,
    Mods,
    Screenshot,
    Notes,
}

impl DomainId {
    pub const ALL: &'static [DomainId] = &[
        DomainId::App,
        DomainId::Skill,
        DomainId::Command,
        DomainId::Bookmark,
        DomainId::Clippings,
        DomainId::Mods,
        DomainId::Screenshot,
        DomainId::Notes,
    ];

    pub fn as_str(&self) -> &'static str {
        match self {
            DomainId::App => "app",
            DomainId::Skill => "skill",
            DomainId::Command => "command",
            DomainId::Bookmark => "bookmark",
            DomainId::Clippings => "clippings",
            DomainId::Mods => "mods",
            DomainId::Screenshot => "screenshot",
            DomainId::Notes => "notes",
        }
    }
}

/// 首页入口卡数据源（W-01：体量 + 状态点）
#[derive(Debug, Clone, serde::Serialize)]
pub struct DomainStats {
    pub count: u64,
    pub status: String,
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct PaletteItem {
    pub id: String,
    pub kind: String,
    pub title: String,
    pub subtitle: Option<String>,
}

/// 命令处理器：模块声明裸名，Registry 挂载时加 `domain__` 前缀（R4）
pub type CommandHandler =
    Arc<dyn Fn(serde_json::Value) -> Result<serde_json::Value, KernelError> + Send + Sync>;

pub struct CommandEntry {
    pub name: String,
    pub handler: CommandHandler,
}

/// 模块契约（方案 §3.2）。kernel 不提供任何跨模块 API（R7 的 Rust 侧保证）。
pub trait DomainModule: Send + Sync {
    fn id(&self) -> DomainId;

    /// 模块自己的迁移命名空间（R5：只准建自己前缀的表）
    fn migrate(&self, db: &KernelDb) -> Result<(), KernelError>;

    /// 模块声明裸命令名，如 "list" → 暴露为 "app__list"
    fn commands(&self) -> Vec<CommandEntry> {
        Vec::new()
    }

    /// 命令面板数据源（W-02），模块内做自己的模糊匹配
    fn palette(&self, _query: &str) -> Vec<PaletteItem> {
        Vec::new()
    }

    /// 首页统计
    fn stats(&self, db: &KernelDb) -> Result<DomainStats, KernelError> {
        let _ = db;
        Ok(DomainStats {
            count: 0,
            status: "idle".into(),
        })
    }

    /// 设置分节（G-01）
    fn settings(&self) -> Vec<serde_json::Value> {
        Vec::new()
    }

    /// 订阅内核事件；模块间不直接互发
    fn subscribe(&self, _bus: &EventBus) {}
}

/// 模块注册表：壳（组合根）是唯一调用方
#[derive(Default)]
pub struct ModuleRegistry {
    modules: Vec<Arc<dyn DomainModule>>,
}

impl ModuleRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn register(&mut self, module: Arc<dyn DomainModule>) {
        self.modules.push(module);
    }

    /// 某个域注册了哪些命令（诊断面板与测试用；`stats` 由 call 特判，不在此列）
    pub fn commands_of(&self, domain: DomainId) -> Vec<CommandEntry> {
        self.modules
            .iter()
            .find(|m| m.id() == domain)
            .map(|m| m.commands())
            .unwrap_or_default()
    }

    pub fn ids(&self) -> Vec<DomainId> {
        self.modules.iter().map(|m| m.id()).collect()
    }

    /// 全量迁移：按注册顺序逐模块跑，任一失败即整体失败（启动期 fail-fast）
    pub fn migrate_all(&self, db: &KernelDb) -> Result<(), KernelError> {
        for m in &self.modules {
            m.migrate(db)?;
        }
        Ok(())
    }

    pub fn stats_all(&self, db: &KernelDb) -> Vec<(DomainId, DomainStats)> {
        self.modules
            .iter()
            .filter_map(|m| m.stats(db).ok().map(|s| (m.id(), s)))
            .collect()
    }

    pub fn palette_all(&self, query: &str) -> Vec<(DomainId, Vec<PaletteItem>)> {
        self.modules
            .iter()
            .map(|m| (m.id(), m.palette(query)))
            .collect()
    }

    /// IPC 命名空间（R4）：模块写不出裸命令名
    pub fn command_name(id: DomainId, cmd: &str) -> String {
        format!("{}__{}", id.as_str(), cmd)
    }

    /// 统一调度（壳的 domain_call 落点）：
    /// 按 domain 定位模块、按裸名定位命令——模块的命令不可能被别的命名空间触达（R4）。
    /// "stats" 走契约方法，其余走模块自声明的 CommandEntry。
    pub fn call(
        &self,
        db: &KernelDb,
        domain: DomainId,
        cmd: &str,
        args: serde_json::Value,
    ) -> Result<serde_json::Value, KernelError> {
        let module = self
            .modules
            .iter()
            .find(|m| m.id() == domain)
            .ok_or_else(|| KernelError::UnknownModule(domain.as_str().into()))?;
        if cmd == "stats" {
            let stats = module.stats(db)?;
            return serde_json::to_value(stats)
                .map_err(|e| KernelError::Module(format!("serialize stats: {e}")));
        }
        for entry in module.commands() {
            if entry.name == cmd {
                return (entry.handler)(args);
            }
        }
        // 报错带上可用命令：命令名是字符串，拼错时这条提示能省掉一轮猜
        let available: Vec<String> = module.commands().iter().map(|c| c.name.clone()).collect();
        Err(KernelError::Module(format!(
            "unknown command \"{cmd}\" for domain \"{}\"（可用命令：{}）",
            domain.as_str(),
            available.join(", ")
        )))
    }
}
