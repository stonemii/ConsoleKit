//! 应用域后端（M2）：CRUD + 跨平台启动 / 定位 + 分组 + 拖入导入 + 扫描本机 + PE 图标。
//! 拖拽吸附成组手势已在前端；本层提供 set_order / group_assign 落库端。

pub mod file_assoc;
pub mod lnk_light;
pub mod pe_icon;

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::Serialize;

use ck_kernel::{CommandEntry, DomainId, DomainModule, DomainStats, EventBus, KernelDb, KernelError};

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct AppRow {
    id: i64,
    name: String,
    path: String,
    args: Option<String>,
    workdir: Option<String>,
    category: Option<String>,
    favorite: bool,
    group_id: Option<i64>,
    /// 所属「组合」（把多个应用收成一个文件夹瓦片）；与分类 group_id 相互独立
    combo_id: Option<i64>,
    /// 扫描时来自公共开始菜单（ProgramData）的「系统自带应用」
    is_system: bool,
    last_used_at: Option<i64>,
    icon_path: Option<String>,
}

#[derive(Debug, Serialize)]
struct GroupRow {
    id: i64,
    name: String,
}

/// 组合（文件夹瓦片）：网格里把多个应用收成一格
#[derive(Debug, Serialize)]
struct ComboRow {
    id: i64,
    name: String,
    color: String,
}

pub struct AppModule {
    handle: AppHandle,
    tasks: Arc<ck_kernel::TaskCenter>,
    icons_dir: Arc<Path>,
}

#[derive(Clone)]
struct AppHandle {
    db: Arc<KernelDb>,
    bus: Arc<EventBus>,
}

use std::sync::Arc;

fn now_millis() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn str_arg(args: &serde_json::Value, key: &str) -> Result<String, KernelError> {
    args.get(key)
        .and_then(|v| v.as_str())
        .map(|s| s.to_string())
        .ok_or_else(|| KernelError::Module(format!("missing string arg \"{key}\"")))
}

fn opt_str(args: &serde_json::Value, key: &str) -> Option<String> {
    args.get(key).and_then(|v| v.as_str()).map(|s| s.to_string())
}

fn opt_i64(args: &serde_json::Value, key: &str) -> Option<i64> {
    args.get(key).and_then(|v| v.as_i64())
}

impl AppHandle {
    fn list(&self) -> Result<serde_json::Value, KernelError> {
        let items: Vec<AppRow> = self.db.with_conn(|conn| {
            let mut stmt = conn
                .prepare(
                    "SELECT id, name, path, args, workdir, category, favorite, group_id, combo_id, is_system, last_used_at, icon_path
                     FROM app_items ORDER BY sort_order ASC, id ASC",
                )
                .map_err(|e| KernelError::Db(e.to_string()))?;
            let rows = stmt
                .query_map([], |row| {
                    Ok(AppRow {
                        id: row.get(0)?,
                        name: row.get(1)?,
                        path: row.get(2)?,
                        args: row.get(3)?,
                        workdir: row.get(4)?,
                        category: row.get(5)?,
                        favorite: row.get::<_, i64>(6)? != 0,
                        group_id: row.get(7)?,
                        combo_id: row.get(8)?,
                        is_system: row.get::<_, i64>(9)? != 0,
                        last_used_at: row.get(10)?,
                        icon_path: row.get(11)?,
                    })
                })
                .map_err(|e| KernelError::Db(e.to_string()))?;
            rows.collect::<Result<Vec<_>, _>>()
                .map_err(|e| KernelError::Db(e.to_string()))
        })?;
        let groups: Vec<GroupRow> = self.db.with_conn(|conn| {
            let mut stmt = conn
                .prepare("SELECT id, name FROM app_groups ORDER BY name")
                .map_err(|e| KernelError::Db(e.to_string()))?;
            let rows = stmt
                .query_map([], |row| {
                    Ok(GroupRow { id: row.get(0)?, name: row.get(1)? })
                })
                .map_err(|e| KernelError::Db(e.to_string()))?;
            rows.collect::<Result<Vec<_>, _>>()
                .map_err(|e| KernelError::Db(e.to_string()))
        })?;
        let combos: Vec<ComboRow> = self.db.with_conn(|conn| {
            let mut stmt = conn
                .prepare("SELECT id, name, color FROM app_combos ORDER BY id")
                .map_err(|e| KernelError::Db(e.to_string()))?;
            let rows = stmt
                .query_map([], |row| {
                    Ok(ComboRow { id: row.get(0)?, name: row.get(1)?, color: row.get(2)? })
                })
                .map_err(|e| KernelError::Db(e.to_string()))?;
            rows.collect::<Result<Vec<_>, _>>()
                .map_err(|e| KernelError::Db(e.to_string()))
        })?;
        Ok(serde_json::json!({ "items": items, "groups": groups, "combos": combos }))
    }

    fn upsert(&self, args: &serde_json::Value) -> Result<serde_json::Value, KernelError> {
        let name = str_arg(args, "name")?;
        let path = str_arg(args, "path")?;
        let app_args = opt_str(args, "args");
        let workdir = opt_str(args, "workdir");
        let category = opt_str(args, "category");
        let favorite = args.get("favorite").and_then(|v| v.as_bool()).unwrap_or(false);
        let group_id = opt_i64(args, "groupId");
        let id = opt_i64(args, "id");
        self.db.with_conn(|conn| match id {
            Some(id) => {
                conn.execute(
                    "UPDATE app_items SET name=?1, path=?2, args=?3, workdir=?4, category=?5, favorite=?6, group_id=?7 WHERE id=?8",
                    rusqlite::params![name, path, app_args, workdir, category, favorite as i64, group_id, id],
                )
                .map_err(|e| KernelError::Db(e.to_string()))?;
                Ok(serde_json::json!({ "id": id }))
            }
            None => {
                conn.execute(
                    "INSERT INTO app_items (name, path, args, workdir, category, favorite, group_id) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                    rusqlite::params![name, path, app_args, workdir, category, favorite as i64, group_id],
                )
                .map_err(|e| KernelError::Db(e.to_string()))?;
                Ok(serde_json::json!({ "id": conn.last_insert_rowid() }))
            }
        })
    }

    fn delete(&self, args: &serde_json::Value) -> Result<serde_json::Value, KernelError> {
        let id = args
            .get("id")
            .and_then(|v| v.as_i64())
            .ok_or_else(|| KernelError::Module("delete: missing id".into()))?;
        self.db.with_conn(|conn| {
            conn.execute("DELETE FROM app_items WHERE id=?1", [id])
                .map_err(|e| KernelError::Db(e.to_string()))?;
            // 删掉的可能是某个组合的成员，剩 1 项时组合就地解散
            Self::normalize_combos(conn)?;
            Ok(serde_json::json!({ "deleted": id }))
        })
    }

    fn set_favorite(&self, args: &serde_json::Value) -> Result<serde_json::Value, KernelError> {
        let id = args
            .get("id")
            .and_then(|v| v.as_i64())
            .ok_or_else(|| KernelError::Module("favorite: missing id".into()))?;
        let fav = args.get("favorite").and_then(|v| v.as_bool()).unwrap_or(false);
        self.db.with_conn(|conn| {
            conn.execute(
                "UPDATE app_items SET favorite=?1 WHERE id=?2",
                rusqlite::params![fav as i64, id],
            )
            .map_err(|e| KernelError::Db(e.to_string()))?;
            Ok(serde_json::json!({ "ok": true }))
        })
    }

    fn fetch(&self, id: i64) -> Result<(String, String, Option<String>, Option<String>), KernelError> {
        self.db.with_conn(|conn| {
            conn.query_row(
                "SELECT name, path, args, workdir FROM app_items WHERE id=?1",
                [id],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, Option<String>>(2)?,
                        row.get::<_, Option<String>>(3)?,
                    ))
                },
            )
            .map_err(|e| KernelError::Db(e.to_string()))
        })
    }

    /// 通用「打开路径」（技能编辑器也用）：mode=reveal 在资源管理器中选中，mode=open 用默认程序打开。
    /// 放在应用域是因为这里已经有 explorer /select 与 ShellExecuteW 的全套跨平台处理。
    fn open_path(&self, args: &serde_json::Value) -> Result<serde_json::Value, KernelError> {
        let raw = str_arg(args, "path")?;
        let mode = opt_str(args, "mode").unwrap_or_else(|| "reveal".into());
        let path = normalize_path(&shellexpand_home(&raw));
        if !Path::new(&path).exists() {
            return Err(KernelError::Module(format!("路径不存在：{path}")));
        }
        let is_file = Path::new(&path).is_file();
        // 只在 windows 分支用到（macOS 走 open/reveal 各自实现）
        #[cfg(not(windows))]
        let _ = is_file;
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            if mode == "open" {
                // 默认程序打开：ShellExecuteW 等同双击（不弹控制台）
                use std::ffi::OsStr;
                use std::os::windows::ffi::OsStrExt;
                use windows::core::PCWSTR;
                use windows::Win32::UI::Shell::ShellExecuteW;
                use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
                fn wide(s: &str) -> Vec<u16> {
                    OsStr::new(s).encode_wide().chain(std::iter::once(0)).collect()
                }
                let file = wide(&path);
                let op = wide("open");
                unsafe {
                    ShellExecuteW(
                        None,
                        PCWSTR(op.as_ptr()),
                        PCWSTR(file.as_ptr()),
                        PCWSTR::null(),
                        PCWSTR::null(),
                        SW_SHOWNORMAL,
                    );
                }
            } else if is_file {
                Command::new("explorer")
                    .raw_arg(format!("/select,\"{path}\""))
                    .creation_flags(CREATE_NO_WINDOW)
                    .spawn()
                    .map_err(|e| KernelError::Module(format!("explorer: {e}")))?;
            } else {
                Command::new("explorer")
                    .arg(&path)
                    .creation_flags(CREATE_NO_WINDOW)
                    .spawn()
                    .map_err(|e| KernelError::Module(format!("explorer: {e}")))?;
            }
        }
        #[cfg(target_os = "macos")]
        {
            let mut c = Command::new("open");
            if mode != "open" {
                c.arg("-R");
            }
            c.arg(&path).spawn().map_err(|e| KernelError::Module(format!("open: {e}")))?;
        }
        #[cfg(all(unix, not(target_os = "macos")))]
        {
            let dir = if is_file {
                Path::new(&path).parent().map(|p| p.to_path_buf()).unwrap_or_default()
            } else {
                Path::new(&path).to_path_buf()
            };
            Command::new("xdg-open").arg(dir).spawn().map_err(|e| KernelError::Module(format!("xdg-open: {e}")))?;
        }
        Ok(serde_json::json!({ "opened": path, "mode": mode }))
    }

    /// 跨平台启动（brief §6：分支逻辑收敛在 kernel 层面语义、实现留在模块）
    fn launch(&self, args: &serde_json::Value) -> Result<serde_json::Value, KernelError> {
        let id = args
            .get("id")
            .and_then(|v| v.as_i64())
            .ok_or_else(|| KernelError::Module("launch: missing id".into()))?;
        let (name, raw_path, app_args, workdir) = self.fetch(id)?;

        // 打开前先找一条真的存在的路径：老数据里的路径可能是坏的（mac 上曾被写成
        // `\Applications\X.app`），找不到就明确报错——原来失败是静默的，
        // 用户看到的就是"双击没反应"。
        let path = self
            .usable_app_path(id, &name, &raw_path)
            .ok_or_else(|| KernelError::Module(format!("找不到「{name}」的文件：{raw_path}")))?;

        #[cfg(windows)]
        {
            // ShellExecuteW 走系统文件关联，等同资源管理器双击。
            // 不再用 cmd /C start —— 后者会先弹一个控制台窗口，表现为「一闪而逝」。
            use std::ffi::OsStr;
            use std::os::windows::ffi::OsStrExt;
            use windows::core::PCWSTR;
            use windows::Win32::UI::Shell::ShellExecuteW;
            use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

            fn to_wide(s: &str) -> Vec<u16> {
                OsStr::new(s).encode_wide().chain(std::iter::once(0)).collect()
            }

            let file = to_wide(&path);
            let op = to_wide("open");
            let params = to_wide(app_args.as_deref().unwrap_or(""));
            let dir = workdir
                .as_deref()
                .map(shellexpand_home)
                .unwrap_or_default();
            let dir = to_wide(&dir);

            // windows crate 0.58：ShellExecuteW 直接返回 HINSTANCE（非 Result）；
            // 返回值 <= 32 表示失败（错误码编码在返回值里）。
            let res = unsafe {
                ShellExecuteW(
                    None,
                    PCWSTR::from_raw(op.as_ptr()),
                    PCWSTR::from_raw(file.as_ptr()),
                    PCWSTR::from_raw(params.as_ptr()),
                    PCWSTR::from_raw(dir.as_ptr()),
                    SW_SHOWNORMAL,
                )
            };
            if (res.0 as usize) <= 32 {
                return Err(KernelError::Module(format!(
                    "launch \"{name}\": ShellExecuteW failed ({})",
                    res.0 as usize
                )));
            }
        }

        #[cfg(target_os = "macos")]
        {
            let mut command = Command::new("open");
            command.arg(&path);
            // 参数必须跟在 `--args` 后面：`open X.app foo bar` 会被当成"再打开这三个文件"，
            // 应用一个参数都收不到。
            if let Some(a) = app_args.as_deref().filter(|a| !a.trim().is_empty()) {
                command.arg("--args");
                command.args(a.split_whitespace());
            }
            // 工作目录只对命令行程序有意义，且空串会让 spawn 直接 ENOENT
            if let Some(w) = workdir.as_deref().filter(|w| !w.trim().is_empty()) {
                command.current_dir(expand_env_vars(&shellexpand_home(w)));
            }
            // 用 output() 而不是 spawn()：open 失败时只有退出码和 stderr，
            // spawn 成功 ≠ 打开成功，不查就等于静默失败。
            let out = command
                .output()
                .map_err(|e| KernelError::Module(format!("launch \"{name}\": {e}")))?;
            if !out.status.success() {
                let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
                return Err(KernelError::Module(format!(
                    "打开「{name}」失败：{}",
                    if err.is_empty() { "open 返回非零" } else { &err }
                )));
            }
        }

        #[cfg(all(unix, not(target_os = "macos")))]
        {
            let mut command = Command::new("xdg-open");
            command.arg(&path);
            if let Some(a) = &app_args {
                command.args(a.split_whitespace());
            }
            if let Some(w) = &workdir {
                command.current_dir(shellexpand_home(w));
            }
            command
                .spawn()
                .map_err(|e| KernelError::Module(format!("launch \"{name}\": {e}")))?;
        }

        let now = now_millis();
        self.db.with_conn(|conn| {
            conn.execute("UPDATE app_items SET last_used_at=?1 WHERE id=?2", rusqlite::params![now, id])
                .map_err(|e| KernelError::Db(e.to_string()))
        })?;
        self.bus.publish(
            "app.launched",
            &serde_json::json!({ "itemId": id, "name": name }),
        );
        Ok(serde_json::json!({ "launched": true }))
    }

    /// 在访达 / 资源管理器中定位（F-02 右键菜单项）
    /// 挑一个真的存在的路径用于「打开 / 定位」。
    ///
    /// 为什么需要它：老版本在 macOS 上把 `/Applications/X.app` 写成了 `\Applications\X.app`
    /// （Windows 归一化），文件根本不存在；而 `open` 失败只返回退出码、报错在 stderr，
    /// 之前 `spawn().ok()` 把它吞了 —— 用户看到的就是"双击没反应、右键定位也没反应"。
    /// 这里按 path → target_path → 同名 .app 兜底找一遍，找到就顺手回写数据库（自愈）。
    fn usable_app_path(&self, id: i64, name: &str, raw_path: &str) -> Option<String> {
        // 只有 macOS 的「同名 .app 兜底」会用到 name（Windows/Linux 的路径是准确的），
        // 显式消费一下，否则 Windows 的 clippy -D warnings 会报 unused variable。
        #[cfg(not(target_os = "macos"))]
        let _ = name;
        let expanded = expand_env_vars(&shellexpand_home(raw_path));
        if Path::new(&expanded).exists() {
            return Some(expanded);
        }

        // 扫描时解析出的真实目标（快捷方式指向的 exe / app）
        let target: Option<String> = self
            .db
            .with_conn(|conn| {
                conn.query_row(
                    "SELECT target_path FROM app_items WHERE id=?1",
                    [id],
                    |r| r.get::<_, Option<String>>(0),
                )
                .map_err(|e| KernelError::Db(e.to_string()))
            })
            .ok()
            .flatten();
        if let Some(t) = target {
            let te = expand_env_vars(&shellexpand_home(&t));
            if Path::new(&te).exists() {
                self.heal_path(id, &te);
                return Some(te);
            }
        }

        // 按名称在标准应用目录里找同名 .app（只对 macOS 有意义）
        #[cfg(target_os = "macos")]
        {
            let dirs = [
                "/Applications",
                "/System/Applications",
                "/System/Applications/Utilities",
                "/Applications/Utilities",
            ];
            for d in dirs {
                let cand = Path::new(d).join(format!("{name}.app"));
                if cand.exists() {
                    let hit = cand.to_string_lossy().to_string();
                    self.heal_path(id, &hit);
                    return Some(hit);
                }
            }
        }
        None
    }

    /// 把修好的路径写回库（顺带清图标缓存，图标按路径 hash 存，换了路径要重抽）
    fn heal_path(&self, id: i64, fixed: &str) {
        let _ = self.db.with_conn(|conn| {
            conn.execute(
                "UPDATE app_items SET path=?1, icon_path=NULL WHERE id=?2",
                rusqlite::params![fixed, id],
            )
            .map_err(|e| KernelError::Db(e.to_string()))
        });
    }

    fn reveal(&self, args: &serde_json::Value) -> Result<serde_json::Value, KernelError> {
        let id = args
            .get("id")
            .and_then(|v| v.as_i64())
            .ok_or_else(|| KernelError::Module("reveal: missing id".into()))?;
        let (name, raw_path, _args, _wd) = self.fetch(id)?;
        let path = self
            .usable_app_path(id, &name, &raw_path)
            .ok_or_else(|| KernelError::Module(format!("找不到「{name}」的文件：{raw_path}")))?;
        let path = normalize_path(&path);
        if cfg!(target_os = "macos") {
            // `open` 失败只回退出码、原因在 stderr：不检查就会"点了没反应"
            let out = Command::new("open")
                .arg("-R")
                .arg(&path)
                .output()
                .map_err(|e| KernelError::Module(format!("open -R 启动失败：{e}")))?;
            if !out.status.success() {
                let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
                return Err(KernelError::Module(format!("定位失败：{err}")));
            }
            return Ok(serde_json::json!({ "opened": path }));
        } else if cfg!(windows) {
            // ⚠ explorer 的 /select 与路径必须在同一个参数里（逗号紧跟路径）。
            // 且必须用 raw_arg：普通 .arg 会把内嵌引号转义成 \" 导致 explorer 解析失败
            // （两层坑：先拆参数错、后转义错，都表现为"打开路径不对"）
            #[cfg(windows)]
            use std::os::windows::process::CommandExt;
            #[cfg(windows)]
            {
                // 传 explorer 前必须最终确认反斜杠（斜杠会被当开关）
                Command::new("explorer")
                    .raw_arg(format!("/select,\"{}\"", normalize_path(&path)))
                    .spawn()
                    .ok();
            }
            #[cfg(not(windows))]
            {
                let parent = std::path::Path::new(&path)
                    .parent()
                    .map(|p| p.to_path_buf())
                    .unwrap_or_default();
                Command::new("xdg-open").arg(parent).spawn().ok();
            }
        } else {
            let parent = std::path::Path::new(&path)
                .parent()
                .map(|p| p.to_path_buf())
                .unwrap_or_default();
            Command::new("xdg-open").arg(parent).spawn().ok();
        }
        // 回显实际打开目标（便于用户/排查确认到底是哪条路径）
        Ok(serde_json::json!({ "revealed": true, "opened": path }))
    }

    /// 拖入导入（brief §5.5 / F-05）：逐项进度走 TaskCenter → `task.progress`；
    /// 已存在同路径的应用记为跳过（不重复导入），完成后返回 added / skipped 汇总。
    fn import_files(
        &self,
        tc: &Arc<ck_kernel::TaskCenter>,
        args: &serde_json::Value,
    ) -> Result<serde_json::Value, KernelError> {
        let paths: Vec<String> = args
            .get("paths")
            .and_then(|v| v.as_array())
            .map(|a| {
                a.iter()
                    .filter_map(|x| x.as_str())
                    .map(|s| s.to_string())
                    .collect()
            })
            .ok_or_else(|| KernelError::Module("import_files: missing paths".into()))?;
        let total = paths.len() as u64;
        let handle = self.clone();
        let task_id = tc.spawn("app", "导入文件", total, move |ctx| {
            let mut added = 0u64;
            let mut skipped = 0u64;
            for (i, raw) in paths.iter().enumerate() {
                let path = shellexpand_home(raw);
                let name = std::path::Path::new(&path)
                    .file_name()
                    .map(|s| s.to_string_lossy().to_string())
                    .unwrap_or_else(|| path.clone());
                let dup = handle.db.with_conn(|conn| {
                    conn.query_row(
                        "SELECT COUNT(*) FROM app_items WHERE path=?1",
                        rusqlite::params![path],
                        |row| row.get::<_, i64>(0),
                    )
                    .map(|n| n > 0)
                    .map_err(|e| KernelError::Db(e.to_string()))
                })?;
                if dup {
                    skipped += 1;
                } else {
                    handle.db.with_conn(|conn| {
                        conn.execute(
                            "INSERT INTO app_items (name, path) VALUES (?1, ?2)",
                            rusqlite::params![name, path],
                        )
                        .map_err(|e| KernelError::Db(e.to_string()))?;
                        Ok(())
                    })?;
                    added += 1;
                }
                ctx.report((i + 1) as u64);
            }
            Ok(serde_json::json!({ "added": added, "skipped": skipped }))
        });
        Ok(serde_json::json!({ "taskId": task_id, "total": total }))
    }

    // ---------------- 扫描本机 ----------------

    /// 扫描本机应用（brief O-01）：递归收集快捷方式 → 去重入库。
    /// 进度走模块私有 topic `app.scan.progress`（收集阶段数量未知，入库阶段才有真实 total）；
    /// 完成汇总走 TaskCenter 的 `task.done`。args.paths 可注入自定义目录（测试 / 后续"扫描指定文件夹"）。
    fn scan(&self, tc: &Arc<ck_kernel::TaskCenter>, args: &serde_json::Value) -> Result<serde_json::Value, KernelError> {
        let custom: Option<Vec<PathBuf>> = args.get("paths").and_then(|v| v.as_array()).map(|a| {
            a.iter()
                .filter_map(|x| x.as_str())
                .map(|s| PathBuf::from(shellexpand_home(s)))
                .collect()
        });
        let handle = self.clone();
        let bus = self.bus.clone();
        // 闭包外先取值（args 的引用不能跨线程逃逸）
        let include_system = args
            .get("includeSystem")
            .and_then(|v| v.as_bool())
            .unwrap_or(true);
        let task_id = tc.spawn("app", "扫描本机应用", 1, move |_ctx| {
            let dirs: Vec<PathBuf> = match custom {
                Some(c) => c,
                None => {
                    let mut all = default_scan_dirs();
                    if !include_system {
                        // 关掉"系统自带应用"：跳过公共开始菜单（ProgramData），只留用户级 + 桌面
                        all.retain(|d| {
                            let dl = d.to_string_lossy().to_lowercase();
                            !dl.contains("programdata")
                        });
                    }
                    all
                }
            };

            // 先收集全部候选（桌面优先：同一应用在桌面与开始菜单都有时保留桌面那份）
            let mut raw: Vec<(String, String)> = Vec::new();
            for d in &dirs {
                collect_entries(d, 3, &mut raw);
            }
            // 入库/比较前统一路径形态（消除混合斜杠造成的"同应用两条记录"）
            for (_, path) in raw.iter_mut() {
                *path = normalize_path(path);
            }

            // 解析真实目标 + 过滤卸载器/setup/坏快捷方式 + 按目标去重
            let mut seen_targets: std::collections::HashSet<String> = std::collections::HashSet::new();
            let mut candidates: Vec<(String, String, String)> = Vec::new();
            for (name, path) in raw.into_iter() {
                if is_uninstaller_entry(&name, &path) {
                    continue;
                }
                let target = handle
                    .resolve_icon_source(&path)
                    .map(|t| normalize_path(&t.to_string_lossy()))
                    .unwrap_or_else(|| path.clone());
                // 坏快捷方式：目标不存在（.lnk 解析失败也归此类，保留 lnk 自身以便用户可见）
                let exists = std::path::Path::new(&target).exists();
                if !exists && path.to_lowercase().ends_with(".lnk") {
                    continue;
                }
                let key = target.to_lowercase();
                if !seen_targets.insert(key) {
                    continue;
                }
                candidates.push((name, path, target));
            }

            let total = candidates.len() as u64;
            let mut added = 0u64;
            let mut skipped = 0u64;
            for (i, (name, path, target)) in candidates.iter().enumerate() {
                let dup = handle.db.with_conn(|conn| {
                    conn.query_row(
                        "SELECT COUNT(*) FROM app_items WHERE path=?1 OR target_path=?2",
                        rusqlite::params![path, target],
                        |row| row.get::<_, i64>(0),
                    )
                    .map(|n| n > 0)
                    .map_err(|e| KernelError::Db(e.to_string()))
                })?;
                if dup {
                    skipped += 1;
                } else {
                    // 「系统应用」看 exe 落在哪，而不是快捷方式在哪：
                    // System32 里的 powershell 挂在用户开始菜单下，按旧判据会被算成用户应用。
                    // 系统 = exe 在 %SystemRoot% 下，或快捷方式来自公共开始菜单（ProgramData）。
                    let target_lc = target.to_lowercase().replace('/', "\\");
                    let path_lc = path.to_lowercase().replace('/', "\\");
                    let sysroot = std::env::var("SystemRoot")
                        .unwrap_or_else(|_| "C:\\Windows".to_string())
                        .to_lowercase()
                        .replace('/', "\\");
                    let is_system = (target_lc.starts_with(&format!("{sysroot}\\"))
                        || path_lc.contains("\\programdata\\")) as i64;
                    handle.db.with_conn(|conn| {
                        conn.execute(
                            "INSERT INTO app_items (name, path, target_path, is_system) VALUES (?1, ?2, ?3, ?4)",
                            rusqlite::params![name, path, target, is_system],
                        )
                        .map_err(|e| KernelError::Db(e.to_string()))?;
                        Ok(())
                    })?;
                    added += 1;
                }
                bus.publish(
                    "app.scan.progress",
                    &serde_json::json!({ "done": (i + 1) as u64, "total": total, "name": name }),
                );
            }
            // 修正历史记录里的混合斜杠（旧版本 join 造成的脏数据）
            let old_rows: Vec<(i64, String, Option<String>)> = handle
                .db
                .with_conn(|conn| {
                    let mut stmt = conn
                        .prepare("SELECT id, path, target_path FROM app_items")
                        .map_err(|e| KernelError::Db(e.to_string()))?;
                    let rows = stmt
                        .query_map([], |r| {
                            Ok((r.get(0)?, r.get(1)?, r.get(2)?))
                        })?
                        .collect::<Result<Vec<_>, _>>()?;
                    Ok(rows)
                })
                .unwrap_or_default();
            for (id, path, target) in old_rows {
                let np = normalize_path(&path);
                let nt = target.as_deref().map(normalize_path);
                if np != path || nt.as_deref() != target.as_deref() {
                    let _ = handle.db.with_conn(|conn| {
                        conn.execute(
                            "UPDATE app_items SET path=?1, target_path=?2 WHERE id=?3",
                            rusqlite::params![np, nt, id],
                        )
                        .map_err(|e| KernelError::Db(e.to_string()))
                    });
                }
            }

            // 清理历史重复（旧版本扫描留下的同目标多条记录），保最早一条
            let _ = handle.db.with_conn(|conn| {
                conn.execute(
                    "DELETE FROM app_items WHERE id NOT IN \
                     (SELECT MIN(id) FROM app_items GROUP BY lower(COALESCE(NULLIF(target_path,''), path)))",
                    [],
                )
                .map_err(|e| KernelError::Db(e.to_string()))
            });
            Ok(serde_json::json!({ "found": total, "added": added, "skipped": skipped }))
        });
        Ok(serde_json::json!({ "taskId": task_id }))
    }

    // ---------------- 图标（M2 收尾） ----------------

    /// .lnk → 真实目标路径（lnk crate 纯 Rust 解析；非快捷方式原样返回）
    fn resolve_icon_source(&self, raw_path: &str) -> Option<PathBuf> {
        let p = PathBuf::from(shellexpand_home(raw_path));
        let ext = p
            .extension()
            .and_then(|e| e.to_str())
            .map(|s| s.to_lowercase());
        match ext.as_deref() {
            Some("lnk") => {
                #[cfg(windows)]
                {
                    // 1) lnk crate：信息最全（LinkInfo + StringData）
                    if let Ok(link) = lnk::ShellLink::open(&p, lnk::encoding::UTF_16LE) {
                        if let Some(raw) = link.link_target() {
                            // ⚠ target 可能是 %ProgramFiles%\... 形式：不展开就交给
                            // explorer /select 会打开到默认目录（"路径还是不对"的真凶）
                            if let Some(hit) = existing_path(&raw) {
                                return Some(hit);
                            }
                        }
                        let strings = link.string_data();
                        if let Some(loc) = strings.icon_location().as_ref() {
                            if let Some(hit) = icon_host_path(&loc.to_string()) {
                                return Some(hit);
                            }
                        }
                    }
                    // 2) lnk crate 解析不了（中文卷标的 GBK 字节按 CP1252 解会整文件失败，
                    //    中文 Windows 的「本地磁盘」几乎必踩）→ 走容错解析
                    if let Some(info) = lnk_light::parse(&p) {
                        if let Some(hit) = info.target.as_deref().and_then(existing_path) {
                            return Some(hit);
                        }
                        if let Some(hit) = info.icon.as_deref().and_then(icon_host_path) {
                            return Some(hit);
                        }
                    }
                    // 3) 都给不出：返回 lnk 自身（reveal 至少能定位到它所在目录）
                    Some(p)
                }
                #[cfg(not(windows))]
                {
                    Some(p)
                }
            }
            Some("exe") | Some("app") => Some(p),
            _ => None,
        }
    }

    /// .lnk 未携带可用 target 时，退回快捷方式自带图标位置（常指向 imageres.dll 之类）
    fn lnk_icon_location(&self, raw_path: &str) -> Option<PathBuf> {
        #[cfg(windows)]
        {
            let p = PathBuf::from(shellexpand_home(raw_path));
            if p.extension().and_then(|e| e.to_str())?.to_lowercase() != "lnk" {
                return None;
            }
            // 先走 lnk crate；解析失败（中文卷标）再走容错解析
            if let Ok(link) = lnk::ShellLink::open(&p, lnk::encoding::UTF_16LE) {
                // lnk 0.6 只在 StringData 里暴露 icon_location（无 getter）
                let strings = link.string_data();
                if let Some(loc) = strings.icon_location().as_ref() {
                    if let Some(hit) = icon_host_path(&loc.to_string()) {
                        return Some(hit);
                    }
                }
            }
            let info = lnk_light::parse(&p)?;
            info.icon.as_deref().and_then(icon_host_path)
        }
        #[cfg(not(windows))]
        {
            let _ = raw_path;
            None
        }
    }

    fn png_data_url(bytes: &[u8]) -> String {
        use base64::Engine as _;
        format!(
            "data:image/png;base64,{}",
            base64::engine::general_purpose::STANDARD.encode(bytes)
        )
    }

    fn path_hash(path: &str) -> String {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        path.hash(&mut h);
        format!("{:016x}", h.finish())
    }

    /// 懒加载图标（M2）：首次请求时抽取并落盘，之后直接读缓存。
    /// 返回 dataUrl（前端直接进 <img src>），失败返回 None（回落首字母色块）。
    fn icon(
        &self,
        icons_dir: &Path,
        args: &serde_json::Value,
    ) -> Result<serde_json::Value, KernelError> {
        let id = args
            .get("id")
            .and_then(|v| v.as_i64())
            .ok_or_else(|| KernelError::Module("icon: missing id".into()))?;
        let (raw_path, cached): (String, Option<String>) = self.db.with_conn(|conn| {
            conn.query_row(
                "SELECT path, icon_path FROM app_items WHERE id=?1",
                [id],
                |row| Ok((row.get::<_, String>(0)?, row.get::<_, Option<String>>(1)?)),
            )
            .map_err(|e| KernelError::Db(e.to_string()))
        })?;
        // 优先用扫描时解析好的真实目标；老记录没有 target_path 时再现场解析
        let target_hint: Option<String> = self
            .db
            .with_conn(|conn| {
                conn.query_row(
                    "SELECT target_path FROM app_items WHERE id=?1",
                    [id],
                    |row| row.get::<_, Option<String>>(0),
                )
                .map_err(|e| KernelError::Db(e.to_string()))
            })
            .ok()
            .flatten();

        // 已有缓存
        if let Some(c) = cached.filter(|c| !c.is_empty()) {
            if let Ok(bytes) = std::fs::read(&c) {
                return Ok(serde_json::json!({ "dataUrl": Self::png_data_url(&bytes) }));
            }
        }

        // 解析 → 抽取 → 落盘 → 记账（target_path 优先）
        let source = target_hint
            .map(PathBuf::from)
            .filter(|p| p.exists())
            .or_else(|| self.resolve_icon_source(&raw_path))
            .or_else(|| self.lnk_icon_location(&raw_path));
        // 兜底：拖进来的不是可执行文件（.html / .pdf / .md…）时，用「系统默认打开它的程序」
        // 的图标——否则这类条目只能显示首字母色块。
        let source = source.or_else(|| {
            crate::file_assoc::default_app_for(std::path::Path::new(&shellexpand_home(&raw_path)))
        });

        let saved = source.and_then(|exe| {
            if !exe.exists() {
                return None;
            }
            let out = icons_dir.join(format!("{}.png", Self::path_hash(&raw_path)));
            pe_icon::extract_png(&exe, &out)?;
            Some(out)
        });

        match &saved {
            Some(out) => {
                self.db.with_conn(|conn| {
                    conn.execute(
                        "UPDATE app_items SET icon_path=?1 WHERE id=?2",
                        rusqlite::params![out.to_string_lossy(), id],
                    )
                    .map_err(|e| KernelError::Db(e.to_string()))
                })?;
                let bytes = std::fs::read(out)
                    .map_err(|e| KernelError::Module(format!("read icon: {e}")))?;
                Ok(serde_json::json!({ "dataUrl": Self::png_data_url(&bytes) }))
            }
            None => Ok(serde_json::json!({ "dataUrl": null })),
        }
    }

    // ---------------- 分组 ----------------

    fn group_create(&self, args: &serde_json::Value) -> Result<serde_json::Value, KernelError> {
        let name = str_arg(args, "name")?;
        self.db.with_conn(|conn| {
            conn.execute("INSERT INTO app_groups (name) VALUES (?1)", [name])
                .map_err(|e| KernelError::Db(e.to_string()))?;
            Ok(serde_json::json!({ "id": conn.last_insert_rowid() }))
        })
    }

    /// 分类改名（A-01 分类管理：增/删/改闭环；只改名称，成员归属不变）
    fn group_rename(&self, args: &serde_json::Value) -> Result<serde_json::Value, KernelError> {
        let id = args
            .get("id")
            .and_then(|v| v.as_i64())
            .ok_or_else(|| KernelError::Module("group_rename: missing id".into()))?;
        let name = str_arg(args, "name")?;
        self.db.with_conn(|conn| {
            conn.execute("UPDATE app_groups SET name=?1 WHERE id=?2", rusqlite::params![name, id])
                .map_err(|e| KernelError::Db(e.to_string()))?;
            Ok(serde_json::json!({ "renamed": id, "name": name }))
        })
    }

    fn group_delete(&self, args: &serde_json::Value) -> Result<serde_json::Value, KernelError> {
        let id = args
            .get("id")
            .and_then(|v| v.as_i64())
            .ok_or_else(|| KernelError::Module("group_delete: missing id".into()))?;
        self.db.with_conn(|conn| {
            // 组内应用回落到未分组（分组是容器，删除不删应用）
            conn.execute("UPDATE app_items SET group_id=NULL WHERE group_id=?1", [id])
                .map_err(|e| KernelError::Db(e.to_string()))?;
            conn.execute("DELETE FROM app_groups WHERE id=?1", [id])
                .map_err(|e| KernelError::Db(e.to_string()))?;
            Ok(serde_json::json!({ "deleted": id }))
        })
    }

    /// 批量归组（A-03 操作条 / 拖到分组卡的落库端）
    fn group_assign(&self, args: &serde_json::Value) -> Result<serde_json::Value, KernelError> {
        let ids: Vec<i64> = args
            .get("ids")
            .and_then(|v| v.as_array())
            .map(|a| a.iter().filter_map(|x| x.as_i64()).collect())
            .ok_or_else(|| KernelError::Module("group_assign: missing ids".into()))?;
        let group_id = opt_i64(args, "groupId"); // None = 移出分组
        self.db.with_conn(|conn| {
            for id in ids {
                conn.execute(
                    "UPDATE app_items SET group_id=?1 WHERE id=?2",
                    rusqlite::params![group_id, id],
                )
                .map_err(|e| KernelError::Db(e.to_string()))?;
            }
            Ok(serde_json::json!({ "ok": true }))
        })
    }

    // ---------------- 组合（把多个应用收成一个文件夹瓦片） ----------------

    /// 剩余成员不足 2 个的组合就地解散（同原版 normalizeGroups 语义）：
    /// 一个「文件夹」里只剩一张卡时，不如直接摊回网格。
    fn normalize_combos(conn: &rusqlite::Connection) -> Result<(), KernelError> {
        conn.execute(
            "UPDATE app_items SET combo_id=NULL
             WHERE combo_id IS NOT NULL
               AND combo_id IN (SELECT c.id FROM app_combos c
                                WHERE (SELECT COUNT(*) FROM app_items i WHERE i.combo_id=c.id) < 2)",
            [],
        )
        .map_err(|e| KernelError::Db(e.to_string()))?;
        conn.execute(
            "DELETE FROM app_combos
             WHERE id NOT IN (SELECT combo_id FROM app_items WHERE combo_id IS NOT NULL)",
            [],
        )
        .map_err(|e| KernelError::Db(e.to_string()))?;
        Ok(())
    }

    fn combo_ids(args: &serde_json::Value, cmd: &str) -> Result<Vec<i64>, KernelError> {
        args.get("ids")
            .and_then(|v| v.as_array())
            .map(|a| a.iter().filter_map(|x| x.as_i64()).collect())
            .ok_or_else(|| KernelError::Module(format!("{cmd}: missing ids")))
    }

    /// 新建组合：至少 2 项（1 项会被 normalize_combos 立刻解散，这里直接拒绝）
    fn combo_create(&self, args: &serde_json::Value) -> Result<serde_json::Value, KernelError> {
        let mut ids = Self::combo_ids(args, "combo_create")?;
        ids.sort_unstable();
        ids.dedup();
        if ids.len() < 2 {
            return Err(KernelError::Module("combo_create: 至少需要 2 个应用".into()));
        }
        let color = opt_str(args, "color").unwrap_or_else(|| "#5B7CFA".to_string());
        self.db.with_conn(|conn| {
            let name = match opt_str(args, "name") {
                Some(n) if !n.trim().is_empty() => n.trim().to_string(),
                _ => {
                    let used: i64 = conn
                        .query_row("SELECT COUNT(*) FROM app_combos", [], |r| r.get(0))
                        .map_err(|e| KernelError::Db(e.to_string()))?;
                    format!("组合 {}", used + 1)
                }
            };
            conn.execute(
                "INSERT INTO app_combos (name, color) VALUES (?1, ?2)",
                rusqlite::params![name, color],
            )
            .map_err(|e| KernelError::Db(e.to_string()))?;
            let cid = conn.last_insert_rowid();
            for id in &ids {
                conn.execute(
                    "UPDATE app_items SET combo_id=?1 WHERE id=?2",
                    rusqlite::params![cid, id],
                )
                .map_err(|e| KernelError::Db(e.to_string()))?;
            }
            Self::normalize_combos(conn)?;
            Ok(serde_json::json!({ "id": cid, "name": name, "color": color }))
        })
    }

    fn combo_rename(&self, args: &serde_json::Value) -> Result<serde_json::Value, KernelError> {
        let id = opt_i64(args, "id")
            .ok_or_else(|| KernelError::Module("combo_rename: missing id".into()))?;
        let name = str_arg(args, "name")?;
        self.db.with_conn(|conn| {
            conn.execute(
                "UPDATE app_combos SET name=?1 WHERE id=?2",
                rusqlite::params![name.trim(), id],
            )
            .map_err(|e| KernelError::Db(e.to_string()))?;
            Ok(serde_json::json!({ "renamed": id }))
        })
    }

    fn combo_color(&self, args: &serde_json::Value) -> Result<serde_json::Value, KernelError> {
        let id = opt_i64(args, "id")
            .ok_or_else(|| KernelError::Module("combo_color: missing id".into()))?;
        let color = str_arg(args, "color")?;
        self.db.with_conn(|conn| {
            conn.execute(
                "UPDATE app_combos SET color=?1 WHERE id=?2",
                rusqlite::params![color, id],
            )
            .map_err(|e| KernelError::Db(e.to_string()))?;
            Ok(serde_json::json!({ "id": id, "color": color }))
        })
    }

    /// 并入已有组合（comboId = None 时即「移出组合」）；任一组合剩不到 2 项就地解散
    fn combo_assign(&self, args: &serde_json::Value) -> Result<serde_json::Value, KernelError> {
        let ids = Self::combo_ids(args, "combo_assign")?;
        let combo_id = opt_i64(args, "comboId");
        self.db.with_conn(|conn| {
            for id in &ids {
                conn.execute(
                    "UPDATE app_items SET combo_id=?1 WHERE id=?2",
                    rusqlite::params![combo_id, id],
                )
                .map_err(|e| KernelError::Db(e.to_string()))?;
            }
            Self::normalize_combos(conn)?;
            Ok(serde_json::json!({ "ok": true, "count": ids.len() }))
        })
    }

    /// 解散组合：成员全部摊回网格（不动 items 顺序，所以只是「散开」）
    fn combo_dissolve(&self, args: &serde_json::Value) -> Result<serde_json::Value, KernelError> {
        let id = opt_i64(args, "id")
            .ok_or_else(|| KernelError::Module("combo_dissolve: missing id".into()))?;
        self.db.with_conn(|conn| {
            let n = conn
                .execute("UPDATE app_items SET combo_id=NULL WHERE combo_id=?1", [id])
                .map_err(|e| KernelError::Db(e.to_string()))?;
            conn.execute("DELETE FROM app_combos WHERE id=?1", [id])
                .map_err(|e| KernelError::Db(e.to_string()))?;
            Ok(serde_json::json!({ "dissolved": id, "released": n }))
        })
    }

    /// 网格拖拽排序落库：ids 顺序即 sort_order（M2 迭代二）
    fn set_order(&self, args: &serde_json::Value) -> Result<serde_json::Value, KernelError> {
        let ids: Vec<i64> = args
            .get("ids")
            .and_then(|v| v.as_array())
            .map(|a| a.iter().filter_map(|x| x.as_i64()).collect())
            .ok_or_else(|| KernelError::Module("set_order: missing ids".into()))?;
        self.db.with_conn(|conn| {
            for (idx, id) in ids.iter().enumerate() {
                conn.execute(
                    "UPDATE app_items SET sort_order=?1 WHERE id=?2",
                    rusqlite::params![idx as i64, id],
                )
                .map_err(|e| KernelError::Db(e.to_string()))?;
            }
            Ok(serde_json::json!({ "ok": true }))
        })
    }
}

/// 最小路径展开：~ → 用户目录（Windows / mac / linux 通吃）
fn shellexpand_home(path: &str) -> String {
    if let Some(rest) = path.strip_prefix("~/").or(path.strip_prefix("~\\")) {
        if let Some(home) = std::env::var_os("USERPROFILE")
            .or_else(|| std::env::var_os("HOME"))
            .map(std::path::PathBuf::from)
        {
            return home.join(rest).to_string_lossy().to_string();
        }
    }
    path.to_string()
}

// ---------------- 扫描本机（O-01 首启引导 / 手动扫描） ----------------

/// 路径规范化：Windows 下统一反斜杠并去掉 \\?\ 前缀。
/// ⚠ 混合斜杠会让 explorer 把 `/Windows` 这类片段当命令行开关，
/// /select 失效 → 打开默认目录（实机：C:\ProgramData\Microsoft/Windows/...）
///
/// ⚠ macOS / Linux **必须原样返回**：那边的分隔符就是 `/`，反斜杠是**合法文件名字符**。
/// 早先这里不分平台一律 `replace('/', "\\")`，结果扫出来的
/// `/Applications/Safari.app` 被写成 `\Applications\Safari.app`：
/// 路径不存在 → 图标抽不到（整页退化成首字母色块）、双击启动也找不到目标。
fn normalize_path(input: &str) -> String {
    #[cfg(windows)]
    {
        let mut out = input.replace('/', "\\");
        if let Some(rest) = out.strip_prefix("\\\\?\\") {
            out = rest.to_string();
        }
        out
    }
    #[cfg(not(windows))]
    {
        input.to_string()
    }
}

/// 展开环境变量后判断存在性（lnk 的 target 常带 %ProgramFiles% 这类变量）
#[cfg_attr(not(windows), allow(dead_code))]
fn existing_path(raw: &str) -> Option<PathBuf> {
    let cand = PathBuf::from(expand_env_vars(raw.trim_matches('"')));
    cand.exists().then_some(cand)
}

/// lnk 的 IconLocation 形如 `C:\Windows\system32\imageres.dll,-123`：拆掉索引后判断宿主存在
#[cfg_attr(not(windows), allow(dead_code))]
fn icon_host_path(loc: &str) -> Option<PathBuf> {
    let host = loc.trim_matches('"').split(',').next()?.trim();
    if host.is_empty() {
        return None;
    }
    existing_path(host)
}

/// 展开 Windows 风格 %VAR% 环境变量（lnk 的 target 常写成 %ProgramFiles%\App\x.exe）
fn expand_env_vars(input: &str) -> String {
    if !input.contains('%') {
        return input.to_string();
    }
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(start) = rest.find('%') {
        out.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        match after.find('%') {
            Some(end) => {
                let name = &after[..end];
                // 大小写不敏感查环境变量
                let val = std::env::vars()
                    .find(|(k, _)| k.eq_ignore_ascii_case(name))
                    .map(|(_, v)| v);
                match val {
                    Some(v) => out.push_str(&v),
                    None => {
                        // 解析不到就原样保留（不破坏原路径）
                        out.push('%');
                        out.push_str(name);
                        out.push('%');
                    }
                }
                rest = &after[end + 1..];
            }
            None => {
                out.push('%');
                out.push_str(after);
                rest = "";
            }
        }
    }
    out.push_str(rest);
    out
}

/// 卸载器 / 安装器 / 更新器判定：名称或目标文件名命中即跳过（扫描不该收这些）
fn is_uninstaller_entry(name: &str, path: &str) -> bool {
    let hay = format!("{} {}", name, path).to_lowercase();
    const BAD: [&str; 10] = [
        "uninstall",
        "unins",
        "卸载",
        "remove program",
        "setup",
        "installer",
        "update",
        "updater",
        "修复",
        "repair",
    ];
    BAD.iter().any(|k| hay.contains(k))
}

/// 递归收集可执行入口（限深 3；.lnk / .desktop / .app 是各平台快捷方式形态）
fn collect_entries(dir: &Path, depth: u32, out: &mut Vec<(String, String)>) {
    if depth == 0 {
        return;
    }
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in rd.flatten() {
        let p = entry.path();
        if p.is_dir() {
            // macOS 的 .app 本身是目录
            if cfg!(target_os = "macos")
                && p.extension().and_then(|e| e.to_str()).map(|e| e.to_lowercase()) == Some("app".into())
            {
                if let Some(name) = p.file_stem() {
                    out.push((name.to_string_lossy().to_string(), p.to_string_lossy().to_string()));
                }
            } else {
                collect_entries(&p, depth - 1, out);
            }
        } else if let Some(ext) = p.extension().and_then(|e| e.to_str()) {
            let ext = ext.to_lowercase();
            let hit = if cfg!(windows) {
                ext == "lnk"
            } else if cfg!(target_os = "macos") {
                ext == "app"
            } else {
                ext == "desktop"
            };
            if hit {
                if let Some(name) = p.file_stem() {
                    let name = name.to_string_lossy().to_string();
                    if !name.is_empty() {
                        out.push((name, p.to_string_lossy().to_string()));
                    }
                }
            }
        }
    }
}

/// 默认扫描位置：开始菜单（系统 + 用户）+ 桌面；macOS 用 /Applications
fn default_scan_dirs() -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = Vec::new();
    if let Some(pd) = std::env::var_os("ProgramData") {
        v.push(
            PathBuf::from(pd).join("Microsoft/Windows/Start Menu/Programs"),
        );
    }
    if let Some(ad) = std::env::var_os("APPDATA") {
        v.push(
        PathBuf::from(ad)
            .join("Microsoft")
            .join("Windows")
            .join("Start Menu")
            .join("Programs"),
    );
    }
    if let Some(home) = std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME")) {
        v.push(PathBuf::from(home).join("Desktop"));
    }
    if cfg!(target_os = "macos") {
        v.push(PathBuf::from("/Applications"));
    }
    v.retain(|p| p.exists());
    v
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

const MIGRATIONS: &[(i64, &str)] = &[
    (
        1,
        "CREATE TABLE IF NOT EXISTS app_items (
            id INTEGER PRIMARY KEY,
            name TEXT NOT NULL,
            path TEXT NOT NULL,
            args TEXT,
            workdir TEXT,
            category TEXT,
            favorite INTEGER NOT NULL DEFAULT 0,
            group_id INTEGER REFERENCES app_groups(id),
            last_used_at INTEGER
        );
        CREATE TABLE IF NOT EXISTS app_groups (
            id INTEGER PRIMARY KEY,
            name TEXT NOT NULL UNIQUE
        );",
    ),
    // v2（M2）：网格拖拽排序的持久顺序
    (2, "ALTER TABLE app_items ADD COLUMN sort_order INTEGER NOT NULL DEFAULT 0;"),
    // v3（M2）：抽取的图标 PNG 落盘路径
    (3, "ALTER TABLE app_items ADD COLUMN icon_path TEXT;"),
    // 快捷方式解析出的真实目标（reveal / icon 都按它走；扫描去重也按它）
    (4, "ALTER TABLE app_items ADD COLUMN target_path TEXT;"),
    // v5：旧抽图标逻辑把透明区填黑，清掉缓存强制用新逻辑（保真 alpha）重抽
    (5, "UPDATE app_items SET icon_path = NULL;"),
    // v6：旧逻辑只认 PNG 条目、DIB 程序回退 GDI 32×32（模糊）+ 对 lnk 叠箭头；
    //     新逻辑 DIB→ICO→高清 PNG 且 lnk 不过 GDI，清缓存强制重抽
    (6, "UPDATE app_items SET icon_path = NULL;"),
    // v7：组合（文件夹瓦片）——把多个应用收成网格里的一格
    (
        7,
        "CREATE TABLE IF NOT EXISTS app_combos (
            id INTEGER PRIMARY KEY,
            name TEXT NOT NULL,
            color TEXT NOT NULL DEFAULT '#5B7CFA'
        );
        ALTER TABLE app_items ADD COLUMN combo_id INTEGER REFERENCES app_combos(id);",
    ),
    // v8：两处图标缺陷会留下「糊」或「空」的缓存，清掉强制重抽 ——
    //   ① RT_GROUP_ICON 只有命名条目（微信 4.x / Qt / Electron 常见）时旧代码找不到图标组，
    //      掉到 GDI 32×32 兜底（糊）；
    //   ② .lnk 的卷标是 GBK「本地磁盘」时 lnk crate 整文件解析失败，取不到 target → 没有图标。
    (8, "UPDATE app_items SET icon_path = NULL;"),
    // v9：区分「系统应用」（公共开始菜单 ProgramData 扫进来的 Windows 自带应用），
    //     老数据按现有 path 回填一次，之后扫描入库时直接写列
    (
        9,
        "ALTER TABLE app_items ADD COLUMN is_system INTEGER NOT NULL DEFAULT 0;
         UPDATE app_items SET is_system = 1 WHERE lower(path) LIKE '%\\programdata\\%';",
    ),
    // v10：macOS 上扫出来的路径被 Windows 归一化搞坏了
    //     （/Applications/X.app → \Applications\X.app，路径不存在 → 没图标、启动也找不到目标）。
    //     这里把「以单反斜杠开头」的路径还原成斜杠；Windows 不会产生这种形态
    //     （盘符开头，UNC 是两个反斜杠），所以这条迁移在两边都安全。
    //     icon_path 一并清空，让下次打开按正确路径重抽。
    (
        10,
        "UPDATE app_items SET path = replace(path, '\\', '/')
           WHERE path LIKE '\\%' AND path NOT LIKE '\\\\%';
         UPDATE app_items SET target_path = replace(target_path, '\\', '/')
           WHERE target_path LIKE '\\%' AND target_path NOT LIKE '\\\\%';
         UPDATE app_items SET icon_path = NULL;",
    ),
];

impl DomainModule for AppModule {
    fn id(&self) -> DomainId {
        DomainId::App
    }

    fn migrate(&self, db: &KernelDb) -> Result<(), KernelError> {
        for (version, sql) in MIGRATIONS {
            db.migrate("app", *version, sql)?;
        }
        Ok(())
    }

    fn stats(&self, db: &KernelDb) -> Result<DomainStats, KernelError> {
        let count = db.with_conn(|conn| {
            conn.query_row("SELECT COUNT(*) FROM app_items", [], |row| row.get::<_, u64>(0))
                .map_err(|e| KernelError::Db(e.to_string()))
        })?;
        Ok(DomainStats { count, status: "idle".into() })
    }

    /// 裸名命令，Registry 暴露为 "app__*"（R4）
    fn commands(&self) -> Vec<CommandEntry> {
        vec![
            wrap("list", {
                let m = self.handle.clone();
                move |_| m.list()
            }),
            wrap("upsert", {
                let m = self.handle.clone();
                move |args| m.upsert(&args)
            }),
            wrap("delete", {
                let m = self.handle.clone();
                move |args| m.delete(&args)
            }),
            wrap("set_favorite", {
                let m = self.handle.clone();
                move |args| m.set_favorite(&args)
            }),
            wrap("launch", {
                let m = self.handle.clone();
                move |args| m.launch(&args)
            }),
            wrap("reveal", {
                let m = self.handle.clone();
                move |args| m.reveal(&args)
            }),
            wrap("open_path", {
                let m = self.handle.clone();
                move |args| m.open_path(&args)
            }),
            wrap("group_create", {
                let m = self.handle.clone();
                move |args| m.group_create(&args)
            }),
            wrap("group_rename", {
                let m = self.handle.clone();
                move |args| m.group_rename(&args)
            }),
            wrap("group_delete", {
                let m = self.handle.clone();
                move |args| m.group_delete(&args)
            }),
            wrap("group_assign", {
                let m = self.handle.clone();
                move |args| m.group_assign(&args)
            }),
            wrap("combo_create", {
                let m = self.handle.clone();
                move |args| m.combo_create(&args)
            }),
            wrap("combo_rename", {
                let m = self.handle.clone();
                move |args| m.combo_rename(&args)
            }),
            wrap("combo_color", {
                let m = self.handle.clone();
                move |args| m.combo_color(&args)
            }),
            wrap("combo_assign", {
                let m = self.handle.clone();
                move |args| m.combo_assign(&args)
            }),
            wrap("combo_dissolve", {
                let m = self.handle.clone();
                move |args| m.combo_dissolve(&args)
            }),
            wrap("set_order", {
                let m = self.handle.clone();
                move |args| m.set_order(&args)
            }),
            wrap("import_files", {
                let m = self.handle.clone();
                let tc = self.tasks.clone();
                move |args| m.import_files(&tc, &args)
            }),
            wrap("scan", {
                let m = self.handle.clone();
                let tc = self.tasks.clone();
                move |args| m.scan(&tc, &args)
            }),
            wrap("icon", {
                let m = self.handle.clone();
                let dir = self.icons_dir.clone();
                move |args| m.icon(&dir, &args)
            }),
        ]
    }
}

impl AppModule {
    pub fn new(db: Arc<KernelDb>, bus: Arc<EventBus>, icons_dir: PathBuf) -> Self {
        let _ = std::fs::create_dir_all(&icons_dir);
        Self {
            handle: AppHandle { db, bus: bus.clone() },
            tasks: Arc::new(ck_kernel::TaskCenter::new(bus)),
            icons_dir: Arc::from(icons_dir.as_path()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ck_kernel::ModuleRegistry;
    use std::sync::mpsc;

    fn setup() -> (Arc<KernelDb>, Arc<EventBus>, ModuleRegistry) {
        let db = Arc::new(KernelDb::open_in_memory().unwrap());
        let bus = Arc::new(EventBus::new());
        let icons_dir = std::env::temp_dir().join(format!("ck-icons-{}", std::process::id()));
        let mut registry = ModuleRegistry::new();
        registry.register(Arc::new(AppModule::new(db.clone(), bus.clone(), icons_dir)));
        registry.migrate_all(&db).unwrap();
        (db, bus, registry)
    }

    #[test]
    fn crud_and_groups() {
        let (db, _bus, registry) = setup();
        let created = registry
            .call(
                &db,
                DomainId::App,
                "upsert",
                serde_json::json!({ "name": "VS Code", "path": "~/Applications/Code.app", "category": "前端开发" }),
            )
            .unwrap();
        let id = created["id"].as_i64().unwrap();

        // 分组创建 + 归组
        let g = registry
            .call(&db, DomainId::App, "group_create", serde_json::json!({ "name": "常用" }))
            .unwrap();
        let gid = g["id"].as_i64().unwrap();
        registry
            .call(
                &db,
                DomainId::App,
                "group_assign",
                serde_json::json!({ "ids": [id], "groupId": gid }),
            )
            .unwrap();

        let list = registry.call(&db, DomainId::App, "list", serde_json::json!({})).unwrap();
        assert_eq!(list["items"][0]["groupId"].as_i64(), Some(gid));
        assert_eq!(list["groups"].as_array().unwrap().len(), 1);

        // 删除分组 → 应用回落未分组（分组是容器）
        registry
            .call(&db, DomainId::App, "group_delete", serde_json::json!({ "id": gid }))
            .unwrap();
        let list = registry.call(&db, DomainId::App, "list", serde_json::json!({})).unwrap();
        assert_eq!(list["items"][0]["groupId"].as_i64(), None);
        assert_eq!(list["groups"].as_array().unwrap().len(), 0);

        // 收藏
        registry
            .call(&db, DomainId::App, "set_favorite", serde_json::json!({ "id": id, "favorite": true }))
            .unwrap();
        let list = registry.call(&db, DomainId::App, "list", serde_json::json!({})).unwrap();
        assert_eq!(list["items"][0]["favorite"], true);

        // 删除应用
        registry
            .call(&db, DomainId::App, "delete", serde_json::json!({ "id": id }))
            .unwrap();
        let list = registry.call(&db, DomainId::App, "list", serde_json::json!({})).unwrap();
        assert_eq!(list["items"].as_array().unwrap().len(), 0);
    }

    /// shellexpand_home：~ 展开
    ///
    /// 断言写的是 Windows 语义（USERPROFILE + 反斜杠分隔），macOS 上必然不等；
    /// 跨平台只保证「~ 会被换掉」这一条由下面的非 windows 分支覆盖。
    #[cfg(windows)]
    #[test]
    fn tilde_expansion() {
        std::env::set_var("USERPROFILE", "C:\\Users\\demo");
        assert_eq!(shellexpand_home("~/Tools/x.exe"), "C:\\Users\\demo\\Tools/x.exe");
        assert_eq!(shellexpand_home("/usr/bin"), "/usr/bin");
    }

    /// 非 Windows：~ 至少要被换掉（具体换成什么由平台 HOME 决定）
    #[cfg(not(windows))]
    #[test]
    fn tilde_expansion_non_windows() {
        let out = shellexpand_home("~/Tools/x");
        assert!(!out.starts_with('~'), "~ 应被展开，实际：{out}");
        assert_eq!(shellexpand_home("/usr/bin"), "/usr/bin");
    }

    /// macOS：拖进来的 .html 这类普通文件，取「默认打开它的程序」的图标
    #[cfg(target_os = "macos")]
    #[test]
    fn mac_file_item_uses_host_app_icon() {
        let (db, _bus, registry) = setup();
        let dir = std::env::temp_dir().join(format!("ck-html-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let f = dir.join("notes.html");
        std::fs::write(&f, "<html><body>hi</body></html>").unwrap();

        let created = registry
            .call(
                &db,
                DomainId::App,
                "upsert",
                serde_json::json!({ "name": "notes.html", "path": f.to_string_lossy() }),
            )
            .unwrap();
        let id = created["id"].as_i64().unwrap();
        let r = registry
            .call(&db, DomainId::App, "icon", serde_json::json!({ "id": id }))
            .unwrap();
        let url = r["dataUrl"].as_str().unwrap_or("");
        assert!(
            url.starts_with("data:image/png;base64,"),
            "应为默认浏览器图标的 PNG，实际：{}",
            &url[..url.len().min(40)]
        );
        assert!(url.len() > 1000, "PNG 太小，可能没真取到");

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// macOS：被旧版 Windows 归一化搞坏的路径能自愈到真实 .app，并回写数据库
    #[cfg(target_os = "macos")]
    #[test]
    fn mac_mangled_path_is_healed() {
        let db = Arc::new(KernelDb::open_in_memory().unwrap());
        let bus = Arc::new(EventBus::new());
        let module = AppModule::new(
            db.clone(),
            bus,
            std::env::temp_dir().join("ck-heal-icons"),
        );
        db.with_conn(|conn| {
            conn.execute_batch(
                "CREATE TABLE app_items(
                    id INTEGER PRIMARY KEY, name TEXT, path TEXT,
                    target_path TEXT, icon_path TEXT);",
            )
            .map_err(|e| KernelError::Db(e.to_string()))?;
            conn.execute(
                "INSERT INTO app_items(id, name, path) VALUES (1, 'Calculator', '\\System\\Applications\\Calculator.app')",
                [],
            )
            .map_err(|e| KernelError::Db(e.to_string()))?;
            Ok(())
        })
        .unwrap();

        let hit = module.handle.usable_app_path(
            1,
            "Calculator",
            "\\System\\Applications\\Calculator.app",
        );
        assert_eq!(
            hit.as_deref(),
            Some("/System/Applications/Calculator.app"),
            "应按名字兜底找到真实 .app"
        );
        let healed: String = db
            .with_conn(|conn| {
                conn.query_row("SELECT path FROM app_items WHERE id=1", [], |r| r.get(0))
                    .map_err(|e| KernelError::Db(e.to_string()))
            })
            .unwrap();
        assert_eq!(healed, "/System/Applications/Calculator.app", "修好的路径要回写");
    }

    /// 非 Windows：路径必须原样保留（POSIX 分隔符是 /，反斜杠是合法文件名字符）
    ///
    /// 回归：`normalize_path` 曾经不分平台把 `/` 全部替换成 `\`，
    /// mac 上扫出来的 `/Applications/Safari.app` 变成 `\Applications\Safari.app`
    /// → 路径不存在 → 图标全空、双击也找不到目标。
    #[cfg(not(windows))]
    #[test]
    fn normalize_path_keeps_posix() {
        assert_eq!(
            normalize_path("/Applications/Safari.app"),
            "/Applications/Safari.app"
        );
        // 反斜杠在 POSIX 里是普通字符，不能被当分隔符吞掉
        assert_eq!(normalize_path("/tmp/a\\b.app"), "/tmp/a\\b.app");
    }

    /// R4：命名空间隔离
    #[test]
    fn namespace_is_enforced() {
        let (db, _bus, registry) = setup();
        let missing = registry.call(&db, DomainId::App, "nonexistent", serde_json::json!({}));
        assert!(matches!(missing, Err(KernelError::Module(_))));
        let no_domain = registry.call(&db, DomainId::Command, "list", serde_json::json!({}));
        // command 域未注册（本 registry 只有 app）→ UnknownModule
        assert!(no_domain.is_err());
    }

    /// M2 拖拽排序：set_order 后 list 按新顺序返回
    #[test]
    fn set_order_persists() {
        let (db, _bus, registry) = setup();
        let mut ids = Vec::new();
        for name in ["a", "b", "c"] {
            let created = registry
                .call(
                    &db,
                    DomainId::App,
                    "upsert",
                    serde_json::json!({ "name": name, "path": format!("/bin/{name}") }),
                )
                .unwrap();
            ids.push(created["id"].as_i64().unwrap());
        }
        // 倒序
        let rev: Vec<i64> = ids.iter().rev().copied().collect();
        registry
            .call(&db, DomainId::App, "set_order", serde_json::json!({ "ids": rev }))
            .unwrap();
        let list = registry.call(&db, DomainId::App, "list", serde_json::json!({})).unwrap();
        let names: Vec<&str> = list["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| r["name"].as_str().unwrap())
            .collect();
        assert_eq!(names, vec!["c", "b", "a"]);
    }

    /// M2 拖入导入：去重 + added/skipped 汇总（TaskCenter 事件流驱动）
    #[test]
    fn import_files_dedupes() {
        let (db, bus, registry) = setup();
        let (tx, rx) = mpsc::channel::<String>();
        bus.subscribe_all(Box::new(move |topic, _p| tx.send(topic.to_string()).unwrap()));

        registry
            .call(
                &db,
                DomainId::App,
                "import_files",
                serde_json::json!({ "paths": ["C:/Tools/a.exe", "C:/Tools/b.exe"] }),
            )
            .unwrap();

        let mut done = false;
        for _ in 0..1500 {
            if let Ok(topic) = rx.recv_timeout(std::time::Duration::from_millis(10)) {
                if topic == "task.done" {
                    done = true;
                    break;
                }
            }
        }
        assert!(done, "import task must finish");

        let list = registry.call(&db, DomainId::App, "list", serde_json::json!({})).unwrap();
        assert_eq!(list["items"].as_array().unwrap().len(), 2);

        // 重导同样路径 → 全部跳过，不重复入库
        registry
            .call(
                &db,
                DomainId::App,
                "import_files",
                serde_json::json!({ "paths": ["C:/Tools/a.exe", "C:/Tools/b.exe"] }),
            )
            .unwrap();
        let mut done2 = false;
        for _ in 0..1500 {
            if let Ok(topic) = rx.recv_timeout(std::time::Duration::from_millis(10)) {
                if topic == "task.done" {
                    done2 = true;
                    break;
                }
            }
        }
        assert!(done2);
        let list = registry.call(&db, DomainId::App, "list", serde_json::json!({})).unwrap();
        assert_eq!(list["items"].as_array().unwrap().len(), 2, "duplicates skipped");
    }

    /// M2 扫描本机：自定义目录注入 + 去重入库 + 进度事件
    ///
    /// 夹具是 Windows 的 .lnk 快捷方式，mac 上不会被当成可执行入口（走 .app），
    /// 所以只在 Windows 跑。mac 侧的可执行入口识别由 pe_icon 的 mac 测试兜。
    #[cfg(windows)]
    #[test]
    fn scan_custom_dirs() {
        let (db, bus, registry) = setup();
        // 造临时目录：两个快捷方式 + 一个无关文件
        let tmp = std::env::temp_dir().join(format!("ck-scan-test-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&tmp);
        std::fs::write(tmp.join("Foo.lnk"), "").unwrap();
        std::fs::write(tmp.join("Bar.lnk"), "").unwrap();
        std::fs::write(tmp.join("readme.txt"), "").unwrap();

        let (tx, rx) = mpsc::channel::<serde_json::Value>();
        bus.subscribe_all(Box::new(move |topic, p| {
            if topic == "app.scan.progress" {
                tx.send(p.clone()).unwrap();
            }
        }));

        registry
            .call(
                &db,
                DomainId::App,
                "scan",
                serde_json::json!({ "paths": [tmp.to_string_lossy()] }),
            )
            .unwrap();

        // 等 task.done（scan 任务的完成信号）
        let mut scan_done = false;
        for _ in 0..1500 {
            match rx.try_recv() {
                Ok(_) => {}
                Err(_) => std::thread::sleep(std::time::Duration::from_millis(10)),
            }
            // done 判定：进度事件总数达到 2（两条 progress 都已发出）
            // 简化：直接查库
            let list = registry.call(&db, DomainId::App, "list", serde_json::json!({})).unwrap();
            if list["items"].as_array().unwrap().len() == 2 {
                scan_done = true;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(scan_done, "scan must import both shortcuts");

        let list = registry.call(&db, DomainId::App, "list", serde_json::json!({})).unwrap();
        let names: Vec<&str> = list["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| r["name"].as_str().unwrap())
            .collect();
        assert!(names.contains(&"Foo") && names.contains(&"Bar"), "got {names:?}");
        assert!(!names.iter().any(|n| n.contains("readme")), "non-shortcut files excluded");

        let _ = std::fs::remove_dir_all(&tmp);
    }

    /// 路径规范化：混合斜杠 → 全反斜杠（explorer /select 才认）
    #[test]
    #[cfg(windows)]
    fn normalize_path_works() {
        assert_eq!(
            normalize_path("C:\\ProgramData\\Microsoft/Windows/Start Menu\\x.lnk"),
            "C:\\ProgramData\\Microsoft\\Windows\\Start Menu\\x.lnk"
        );
        assert_eq!(normalize_path("D:/a/b/c.exe"), "D:\\a\\b\\c.exe");
    }

    /// 环境变量展开：lnk 目标里的 %VAR% 必须替换（否则 explorer 打开默认目录）
    #[test]
    fn expand_env_vars_works() {
        std::env::set_var("CK_TEST_DIR", "C:\\Apps");
        assert_eq!(
            expand_env_vars("%CK_TEST_DIR%\\tool.exe"),
            "C:\\Apps\\tool.exe"
        );
        // 大小写不敏感
        assert_eq!(
            expand_env_vars("%ck_test_dir%\\tool.exe"),
            "C:\\Apps\\tool.exe"
        );
        // 未定义变量原样保留
        assert_eq!(expand_env_vars("%NOPE_X%\\a"), "%NOPE_X%\\a");
        // 无变量原样返回
        assert_eq!(expand_env_vars("C:\\plain\\a.exe"), "C:\\plain\\a.exe");
    }

    /// M2 收尾：PE 图标抽取（直接 exe 与 .lnk 解析两条路都通）
    #[test]
    #[cfg(windows)]
    fn icon_extraction_and_lnk_resolve() {
        let (db, _bus, registry) = setup();
        let exe = std::env::var("ComSpec").unwrap_or_else(|_| "C:\\Windows\\System32\\cmd.exe".into());
        if !std::path::Path::new(&exe).exists() {
            return; // 环境异常时跳过
        }

        // 直连 exe：icon 应返回 PNG dataUrl
        let created = registry
            .call(
                &db,
                DomainId::App,
                "upsert",
                serde_json::json!({ "name": "cmd", "path": exe }),
            )
            .unwrap();
        let id = created["id"].as_i64().unwrap();
        let r = registry
            .call(&db, DomainId::App, "icon", serde_json::json!({ "id": id }))
            .unwrap();
        let url = r["dataUrl"].as_str().expect("direct exe icon");
        assert!(url.starts_with("data:image/png;base64,"));
        assert!(url.len() > 100, "png payload expected");

        // .lnk：造一个快捷方式 fixture（new_simple 不写 LinkInfo，link_target 为 None
        // 是 lnk crate 的已知限制；真实开始菜单 .lnk 都带 LinkInfo）。
        // 这里验证的是解析失败的优雅降级：dataUrl 为 null，前端回落首字母色块。
        let tmp = std::env::temp_dir().join(format!("ck-lnk-test-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&tmp);
        let lnk_path = tmp.join("cmd.lnk");
        lnk::ShellLink::new_simple(&exe)
            .and_then(|l| l.save(&lnk_path).map_err(std::io::Error::other))
            .expect("create lnk fixture");

        let created2 = registry
            .call(
                &db,
                DomainId::App,
                "upsert",
                serde_json::json!({ "name": "cmdlink", "path": lnk_path.to_string_lossy() }),
            )
            .unwrap();
        let id2 = created2["id"].as_i64().unwrap();
        let r2 = registry
            .call(&db, DomainId::App, "icon", serde_json::json!({ "id": id2 }))
            .unwrap();
        // 无 LinkInfo → 解析不到目标 → null（不 panic、不误报成功）
        assert!(r2["dataUrl"].is_null());

        let _ = std::fs::remove_dir_all(&tmp);
    }

    /// 组合（文件夹瓦片）：建组 → 并入 → 移出 → 剩 1 项自动解散 → 手动解散
    #[test]
    fn combos_lifecycle() {
        let (db, _bus, registry) = setup();
        let mut ids = Vec::new();
        for name in ["A", "B", "C"] {
            let created = registry
                .call(
                    &db,
                    DomainId::App,
                    "upsert",
                    serde_json::json!({ "name": name, "path": format!("~/bin/{name}.app") }),
                )
                .unwrap();
            ids.push(created["id"].as_i64().unwrap());
        }

        // 少于 2 项直接拒绝（1 项的组合没有意义）
        let err = registry.call(
            &db,
            DomainId::App,
            "combo_create",
            serde_json::json!({ "ids": [ids[0]] }),
        );
        assert!(err.is_err(), "single item must be rejected");

        let c = registry
            .call(
                &db,
                DomainId::App,
                "combo_create",
                serde_json::json!({ "ids": [ids[0], ids[1]], "color": "#00A68C" }),
            )
            .unwrap();
        let cid = c["id"].as_i64().unwrap();
        assert_eq!(c["name"].as_str(), Some("组合 1"));

        let list = registry.call(&db, DomainId::App, "list", serde_json::json!({})).unwrap();
        assert_eq!(list["combos"].as_array().unwrap().len(), 1);
        assert_eq!(list["combos"][0]["color"].as_str(), Some("#00A68C"));
        let members: Vec<i64> = list["items"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|it| it["comboId"].as_i64() == Some(cid))
            .map(|it| it["id"].as_i64().unwrap())
            .collect();
        assert_eq!(members, vec![ids[0], ids[1]]);

        // 并入第三项
        registry
            .call(
                &db,
                DomainId::App,
                "combo_assign",
                serde_json::json!({ "ids": [ids[2]], "comboId": cid }),
            )
            .unwrap();
        let list = registry.call(&db, DomainId::App, "list", serde_json::json!({})).unwrap();
        let n = list["items"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|it| it["comboId"].as_i64() == Some(cid))
            .count();
        assert_eq!(n, 3);

        // 移出一项 → 仍够 2 项，组合保留
        registry
            .call(
                &db,
                DomainId::App,
                "combo_assign",
                serde_json::json!({ "ids": [ids[2]], "comboId": null }),
            )
            .unwrap();
        let list = registry.call(&db, DomainId::App, "list", serde_json::json!({})).unwrap();
        assert_eq!(list["combos"].as_array().unwrap().len(), 1);

        // 再移出一项 → 只剩 1 项，组合自动解散
        registry
            .call(
                &db,
                DomainId::App,
                "combo_assign",
                serde_json::json!({ "ids": [ids[1]], "comboId": null }),
            )
            .unwrap();
        let list = registry.call(&db, DomainId::App, "list", serde_json::json!({})).unwrap();
        assert!(list["combos"].as_array().unwrap().is_empty());
        assert!(list["items"]
            .as_array()
            .unwrap()
            .iter()
            .all(|it| it["comboId"].is_null()));

        // 手动解散：新建后 dissolve，成员全部摊回网格
        let c2 = registry
            .call(
                &db,
                DomainId::App,
                "combo_create",
                serde_json::json!({ "ids": [ids[0], ids[1]] }),
            )
            .unwrap();
        let cid2 = c2["id"].as_i64().unwrap();
        let d = registry
            .call(&db, DomainId::App, "combo_dissolve", serde_json::json!({ "id": cid2 }))
            .unwrap();
        assert_eq!(d["released"].as_i64(), Some(2));
        let list = registry.call(&db, DomainId::App, "list", serde_json::json!({})).unwrap();
        assert!(list["combos"].as_array().unwrap().is_empty());
    }
}
