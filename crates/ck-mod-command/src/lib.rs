//! 命令域后端（M1.5）：管道 + PTY 双模式运行、拓扑排序批量执行。
//! 运行期事件全部走 EventBus（R7）：`command.run.*`、`command.chain.*`。
//! 前端要听的任何状态变化都必须能从事件流推出来——不存在跨域轮询接口。

use std::collections::{HashMap, HashSet, VecDeque};
use std::io::{BufRead, BufReader, Read, Write};
use std::process::{Child, Command, Stdio};
use std::time::Duration;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use portable_pty::{native_pty_system, CommandBuilder, MasterPty, PtySize};
use rusqlite::OptionalExtension;
use serde::Serialize;

use ck_kernel::{CommandEntry, DomainId, DomainModule, DomainStats, EventBus, KernelDb, KernelError};

// ---------------- 运行句柄表（模块私有；R7——别的域永远拿不到进程） ----------------

struct PtyEntry {
    master: Box<dyn MasterPty + Send>,
    /// 杀进程专用句柄（wait 线程持有 child 本体，kill 走这里）
    killer: Box<dyn portable_pty::ChildKiller + Send + Sync>,
    /// 共享给 pty_input 与输出泵：ConPTY 会发 DSR（\x1b[6n）查询光标位置，
    /// 必须在同一写端应答，否则 PowerShell 卡在启动阶段不出任何输出。
    writer: Arc<Mutex<Box<dyn Write + Send>>>,
    /// 根进程 pid：Windows 用 taskkill /T 杀整棵进程树，Unix 杀进程组
    pid: Option<u32>,
}

#[derive(Default)]
struct RunRegistry {
    pipe: Mutex<HashMap<u64, Arc<Mutex<Child>>>>,
    pty: Mutex<HashMap<u64, Arc<Mutex<PtyEntry>>>>,
    /// item_id → 当前正在运行的 run_id 列表（同一条命令允许开多个实例，如多个 claude）
    active: Mutex<HashMap<i64, Vec<i64>>>,
    /// 已被 stop 请求的 run：spawn 前后都检查，避免「刚点运行就点停止」漏杀
    cancelled: Mutex<HashSet<u64>>,
}

impl RunRegistry {
    fn insert_pipe(&self, run_id: u64, item_id: i64, child: Arc<Mutex<Child>>) {
        self.pipe.lock().unwrap().insert(run_id, child);
        self.mark_active(item_id, run_id as i64);
    }
    fn insert_pty(&self, run_id: u64, item_id: i64, entry: PtyEntry) {
        self.pty.lock().unwrap().insert(run_id, Arc::new(Mutex::new(entry)));
        self.mark_active(item_id, run_id as i64);
    }
    fn mark_active(&self, item_id: i64, run_id: i64) {
        let mut map = self.active.lock().unwrap();
        let list = map.entry(item_id).or_default();
        if !list.contains(&run_id) {
            list.push(run_id);
        }
    }
    fn remove(&self, run_id: u64) {
        self.pipe.lock().unwrap().remove(&run_id);
        self.pty.lock().unwrap().remove(&run_id);
        self.cancelled.lock().unwrap().remove(&run_id);
        // active 表按 run_id 反查清理（不依赖调用方是否记得 item_id）
        let mut map = self.active.lock().unwrap();
        map.retain(|_, v| {
            v.retain(|x| *x != run_id as i64);
            !v.is_empty()
        });
    }
    /// 当前模块内还活着的 run id（pipe + pty），用于区分「本次会话的活跃运行」与「上次退出遗留」
    fn live_ids(&self) -> HashSet<i64> {
        let mut out = HashSet::new();
        out.extend(self.pipe.lock().unwrap().keys().map(|k| *k as i64));
        out.extend(self.pty.lock().unwrap().keys().map(|k| *k as i64));
        out
    }
    fn kill_all(&self) -> usize {
        let ids = self.live_ids();
        let mut n = 0usize;
        for id in ids {
            if id > 0 && self.kill(id as u64) {
                n += 1;
            }
        }
        n
    }
    fn is_cancelled(&self, run_id: u64) -> bool {
        self.cancelled.lock().unwrap().contains(&run_id)
    }
    /// 终止一次运行：杀掉整棵进程树（shell + 它启动的子进程），保留句柄到 wait 线程收尸。
    fn kill(&self, run_id: u64) -> bool {
        let pipe = self.pipe.lock().unwrap().get(&run_id).cloned();
        let pty = self.pty.lock().unwrap().get(&run_id).cloned();
        let active = self
            .active
            .lock()
            .unwrap()
            .values()
            .any(|v| v.contains(&(run_id as i64)));
        if pipe.is_none() && pty.is_none() && !active {
            return false;
        }
        self.cancelled.lock().unwrap().insert(run_id);
        if let Some(entry) = pty {
            let pid = entry.lock().ok().and_then(|e| e.pid);
            if let Some(pid) = pid {
                kill_process_tree(pid);
            }
            if let Ok(mut e) = entry.lock() {
                // 兜底：ConPTY/PTY 根进程本身再 kill 一次
                let _ = e.killer.kill();
            }
        }
        if let Some(child) = pipe {
            let pid = child.lock().ok().map(|c| c.id());
            if let Some(pid) = pid {
                kill_process_tree(pid);
            }
            if let Ok(mut c) = child.lock() {
                let _ = c.kill();
            }
        }
        true
    }
}

/// 杀掉进程树：Windows 用 taskkill /T /F（连同子孙进程），Unix 杀进程组 + 进程本身。
#[cfg(windows)]
fn kill_process_tree(pid: u32) {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let _ = Command::new("taskkill")
        .args(["/PID", &pid.to_string(), "/T", "/F"])
        .creation_flags(CREATE_NO_WINDOW)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

#[cfg(unix)]
fn kill_process_tree(pid: u32) {
    let p = pid as i32;
    unsafe {
        // pipe 模式 setpgid(0,0) / PTY 模式 setsid()：pid 同时是进程组组长
        let _ = libc::kill(-p, libc::SIGKILL);
        let _ = libc::kill(p, libc::SIGKILL);
    }
}

#[cfg(not(any(windows, unix)))]
fn kill_process_tree(_pid: u32) {}

/// 运行输出缓冲：事件流之外再留一份（按 runId），避免前端订阅晚到/页面切换时丢行；
/// 同时给 Terminal 页提供 `run_output` 补拉入口。
const RUN_OUTPUT_LIMIT: usize = 4000;
const RUN_OUTPUT_RUNS: usize = 40;

#[derive(Default)]
struct OutputStore {
    lines: HashMap<i64, Vec<serde_json::Value>>,
    order: VecDeque<i64>,
}

impl OutputStore {
    fn push(&mut self, run_id: i64, stream: &str, line: String) -> serde_json::Value {
        let payload = serde_json::json!({ "runId": run_id, "stream": stream, "line": line });
        if !self.lines.contains_key(&run_id) {
            self.order.push_back(run_id);
            while self.order.len() > RUN_OUTPUT_RUNS {
                if let Some(old) = self.order.pop_front() {
                    self.lines.remove(&old);
                }
            }
        }
        let entry = self.lines.entry(run_id).or_default();
        entry.push(payload.clone());
        if entry.len() > RUN_OUTPUT_LIMIT {
            let drop = entry.len() - RUN_OUTPUT_LIMIT;
            entry.drain(0..drop);
        }
        payload
    }
    /// 覆盖该 run 的最后一行（PTY 未换行的提示符 / TUI 重绘：同一逻辑行内容不断刷新）
    fn replace_last(&mut self, run_id: i64, stream: &str, line: String) -> serde_json::Value {
        let payload = serde_json::json!({ "runId": run_id, "stream": stream, "line": line, "replace": true });
        if !self.lines.contains_key(&run_id) {
            self.order.push_back(run_id);
            while self.order.len() > RUN_OUTPUT_RUNS {
                if let Some(old) = self.order.pop_front() {
                    self.lines.remove(&old);
                }
            }
        }
        let entry = self.lines.entry(run_id).or_default();
        if let Some(last) = entry.last_mut() {
            *last = payload.clone();
        } else {
            entry.push(payload.clone());
        }
        payload
    }
    fn get(&self, run_id: i64) -> Vec<serde_json::Value> {
        self.lines.get(&run_id).cloned().unwrap_or_default()
    }
}

fn publish_output(
    bus: &EventBus,
    outputs: &Mutex<OutputStore>,
    run_id: i64,
    stream: &str,
    line: String,
) {
    let payload = outputs.lock().unwrap().push(run_id, stream, line);
    bus.publish("command.run.output", &payload);
}

fn publish_replace(
    bus: &EventBus,
    outputs: &Mutex<OutputStore>,
    run_id: i64,
    stream: &str,
    line: String,
) {
    let payload = outputs.lock().unwrap().replace_last(run_id, stream, line);
    bus.publish("command.run.output", &payload);
}

/// PTY 原始字节流缓冲：终端页用 xterm 渲染需要完整保留 ANSI 颜色、光标定位、清屏等序列，
/// 不能再走「逐行 strip_ansi」的文本通道。事件 `command.run.pty` 实时推，`pty_raw` 补拉历史。
/// 每个 run 只保留最近 2MB（全屏 TUI 每秒可能输出几十 KB），按 chunk 记录递增 seq 供前端去重。
const PTY_RAW_LIMIT_BYTES: usize = 2 * 1024 * 1024;
const PTY_RAW_RUNS: usize = 24;

#[derive(Default)]
struct PtyRawRun {
    next_seq: u64,
    chunks: VecDeque<(u64, Vec<u8>)>,
    bytes: usize,
}

#[derive(Default)]
struct PtyRawStore {
    runs: HashMap<i64, PtyRawRun>,
    order: VecDeque<i64>,
}

impl PtyRawStore {
    fn push(&mut self, run_id: i64, data: &[u8]) -> serde_json::Value {
        if !self.runs.contains_key(&run_id) {
            self.order.push_back(run_id);
            while self.order.len() > PTY_RAW_RUNS {
                if let Some(old) = self.order.pop_front() {
                    self.runs.remove(&old);
                }
            }
        }
        let run = self.runs.entry(run_id).or_default();
        run.next_seq += 1;
        let seq = run.next_seq;
        run.chunks.push_back((seq, data.to_vec()));
        run.bytes += data.len();
        while run.bytes > PTY_RAW_LIMIT_BYTES && run.chunks.len() > 1 {
            if let Some((_, old)) = run.chunks.pop_front() {
                run.bytes -= old.len();
            }
        }
        use base64::Engine as _;
        let b64 = base64::engine::general_purpose::STANDARD.encode(data);
        serde_json::json!({ "runId": run_id, "seq": seq, "data": b64 })
    }

    fn snapshot(&self, run_id: i64) -> serde_json::Value {
        use base64::Engine as _;
        let Some(run) = self.runs.get(&run_id) else {
            return serde_json::json!({ "runId": run_id, "startSeq": 0, "endSeq": 0, "data": "" });
        };
        let mut all = Vec::with_capacity(run.bytes);
        for (_, b) in &run.chunks {
            all.extend_from_slice(b);
        }
        let start_seq = run.chunks.front().map(|(s, _)| *s).unwrap_or(0);
        let data = base64::engine::general_purpose::STANDARD.encode(&all);
        serde_json::json!({
            "runId": run_id,
            "startSeq": start_seq,
            "endSeq": run.next_seq,
            "data": data,
        })
    }
}

// ---------------- 数据模型 ----------------

/// 去掉 ANSI 控制序列与 C0 控制字符。
///
/// PTY 的输出是**终端字节流**，带颜色（`\x1b[1m`）、光标控制（`\x1b[?25l`）、
/// 标题设置（OSC）以及用 `\r` 原地重绘的进度条。原样塞进「最近输出」就是一片乱码，
/// 所以统一清洗一遍：CSI/OSC 整段丢弃，行内 `\r` 只留最后一段（进度条的最终状态）。
fn strip_ansi(line: &str) -> String {
    // 进度条这类靠回车符回到行首重画：只保留最后一段才有意义
    let line = match line.rfind('\r') {
        Some(i) => &line[i + 1..],
        None => line,
    };
    let chars: Vec<char> = line.chars().collect();
    let mut out = String::with_capacity(line.len());
    let mut i = 0usize;
    while i < chars.len() {
        let c = chars[i];
        if c == '\x1b' {
            i += 1;
            if i >= chars.len() {
                break;
            }
            match chars[i] {
                // CSI：参数串 + 终止字符（0x40–0x7E）
                '[' => {
                    i += 1;
                    while i < chars.len() && !('@'..='~').contains(&chars[i]) {
                        i += 1;
                    }
                    i += 1;
                }
                // OSC：直到 BEL 或 ESC \
                ']' => {
                    i += 1;
                    while i < chars.len() {
                        if chars[i] == '\x07' {
                            i += 1;
                            break;
                        }
                        if chars[i] == '\x1b' && i + 1 < chars.len() && chars[i + 1] == '\\' {
                            i += 2;
                            break;
                        }
                        i += 1;
                    }
                }
                _ => i += 1,
            }
            continue;
        }
        if c == '\t' {
            out.push('\t');
        } else if (c as u32) < 0x20 || c == '\x7f' {
            // 其余控制字符丢掉（含行内残留的 \r）
        } else {
            out.push(c);
        }
        i += 1;
    }
    out.trim_end().to_string()
}

/// 展开环境变量值里的引用。
///
/// 支持三种写法（Windows 习惯 / 通用花括号 / POSIX 裸变量）：
/// - `%JAVA_HOME%\bin`、`${JAVA_HOME}/bin`、`$JAVA_HOME/bin`
///
/// 解析顺序：本环境里同名变量 → 系统环境 → 都没有就**原样保留**（`%FOO%` 留在值里是可见的，
/// 比悄悄变成空串好排查）。
/// 引用自己（`PATH=%JAVA_HOME%\bin;%PATH%` 里的第二个 PATH）取系统原值，即"追加"语义。
/// `depth` 防止 A→B→A 互相引用时无限递归。
fn render_env_value(
    raw: &str,
    key: &str,
    vars: &std::collections::BTreeMap<String, String>,
    depth: u8,
    ambient: &dyn Fn(&str) -> Option<String>,
) -> String {
    if depth == 0 {
        return raw.to_string();
    }
    let chars: Vec<char> = raw.chars().collect();
    let mut out = String::with_capacity(raw.len());
    let mut i = 0usize;
    while i < chars.len() {
        let c = chars[i];
        // %NAME%
        if c == '%' {
            if let Some(len) = chars[i + 1..].iter().position(|&x| x == '%') {
                let name: String = chars[i + 1..i + 1 + len].iter().collect();
                if is_env_name(&name) {
                    out.push_str(&resolve_env_name(&name, key, vars, depth, ambient));
                    i += len + 2;
                    continue;
                }
            }
        }
        // ${NAME}
        if c == '$' && chars.get(i + 1) == Some(&'{') {
            if let Some(len) = chars[i + 2..].iter().position(|&x| x == '}') {
                let name: String = chars[i + 2..i + 2 + len].iter().collect();
                if !name.is_empty() {
                    out.push_str(&resolve_env_name(&name, key, vars, depth, ambient));
                    i += len + 3;
                    continue;
                }
            }
        }
        // $NAME（POSIX 裸写法）
        if c == '$' && chars.get(i + 1).is_some_and(|x| x.is_ascii_alphabetic() || *x == '_') {
            let mut j = i + 1;
            while j < chars.len() && (chars[j].is_ascii_alphanumeric() || chars[j] == '_') {
                j += 1;
            }
            let name: String = chars[i + 1..j].iter().collect();
            out.push_str(&resolve_env_name(&name, key, vars, depth, ambient));
            i = j;
            continue;
        }
        out.push(c);
        i += 1;
    }
    out
}

fn is_env_name(name: &str) -> bool {
    !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

fn resolve_env_name(
    name: &str,
    key: &str,
    vars: &std::collections::BTreeMap<String, String>,
    depth: u8,
    ambient: &dyn Fn(&str) -> Option<String>,
) -> String {
    // 引用自己 = 系统原有值（PATH 追加）
    if name.eq_ignore_ascii_case(key) {
        return ambient(name).unwrap_or_else(|| format!("%{name}%"));
    }
    if let Some((k, v)) = vars.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)) {
        return render_env_value(v, k, vars, depth - 1, ambient);
    }
    ambient(name).unwrap_or_else(|| format!("%{name}%"))
}

/// fetch_item 的返回：name / body / workdir / shell / envProfileId / terminal / runMode
type ItemTuple = (String, String, String, String, Option<i64>, String, String);

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct CommandRow {
    id: i64,
    name: String,
    body: String,
    category: Option<String>,
    workdir: Option<String>,
    depends_on: Option<i64>,
    /// 运行用的 shell：'' 默认（win→powershell / unix→zsh）、cmd、powershell、zsh
    shell: Option<String>,
    env_profile_id: Option<i64>,
    terminal: Option<String>,
    /// 'pipe' 只读管道 / 'pty' 交互式伪终端（可输入，适合 claude 等交互程序）
    run_mode: String,
}

#[derive(Debug, Serialize)]
struct RunRow {
    id: i64,
    item_id: i64,
    name: String,
    exit_code: Option<i64>,
    started_at: Option<i64>,
    finished_at: Option<i64>,
}

pub struct CommandModule {
    handle: CommandHandle,
}

fn now_millis() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// 参数替换：`${key}` → value（C-02 参数表单的执行端语义）
fn substitute(body: &str, params: &serde_json::Value) -> String {
    let mut out = body.to_string();
    if let Some(map) = params.as_object() {
        for (k, v) in map {
            let placeholder = format!("${{{k}}}");
            let value = match v {
                serde_json::Value::String(s) => s.clone(),
                other => other.to_string(),
            };
            out = out.replace(&placeholder, &value);
        }
    }
    out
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

/// 按命令配置的 shell 包装 body。
/// 空 = 平台默认：Windows → PowerShell（-NoProfile 保证启动快且不加载用户配置），unix → zsh
fn shell_parts_for(body: &str, shell: &str) -> (String, Vec<String>) {
    let s = shell.trim().to_lowercase();
    let pick = if s.is_empty() {
        if cfg!(windows) {
            "powershell"
        } else {
            "zsh"
        }
    } else {
        s.as_str()
    };
    // Windows 下 PowerShell / cmd 默认按系统代码页（中文 Windows 为 GBK）输出，
    // 终端按 UTF-8 解码会乱码；统一在启动脚本前切到 UTF-8 再执行用户命令。
    // 输出重定向/无控制台时直接给控制台编码赋值可能抛异常并中断脚本（表现为启动后没有任何输出），包一层 try/catch 兜底
    let ps_utf8 = format!(
        "$ProgressPreference='SilentlyContinue'; try {{ [Console]::OutputEncoding = New-Object System.Text.UTF8Encoding $false; $OutputEncoding = [Console]::OutputEncoding }} catch {{}}; {body}"
    );
    let cmd_utf8 = format!("chcp 65001>nul & {body}");
    match pick {
        "cmd" => ("cmd".into(), vec!["/C".into(), cmd_utf8.clone()]),
        "powershell" | "pwsh" => (
            if pick == "pwsh" { "pwsh".into() } else { "powershell".into() },
            vec![
                "-NoLogo".into(),
                "-NoProfile".into(),
                "-NonInteractive".into(),
                "-InputFormat".into(),
                "None".into(),
                "-ExecutionPolicy".into(),
                "Bypass".into(),
                "-Command".into(),
                ps_utf8.clone(),
            ],
        ),
        "zsh" => ("zsh".into(), vec!["-c".into(), body.to_string()]),
        "sh" | "bash" => ("sh".into(), vec!["-c".into(), body.to_string()]),
        _ => {
            if cfg!(windows) {
                (
                    "powershell".into(),
                    vec![
                        "-NoLogo".into(),
                        "-NoProfile".into(),
                        "-NonInteractive".into(),
                        "-InputFormat".into(),
                        "None".into(),
                        "-ExecutionPolicy".into(),
                        "Bypass".into(),
                        "-Command".into(),
                        ps_utf8,
                    ],
                )
            } else {
                ("zsh".into(), vec!["-c".into(), body.to_string()])
            }
        }
    }
}

// ---------------- 核心执行句柄 ----------------

#[derive(Clone)]
struct CommandHandle {
    db: Arc<KernelDb>,
    bus: Arc<EventBus>,
    runs: Arc<RunRegistry>,
    outputs: Arc<Mutex<OutputStore>>,
    /// PTY 原始字节流（xterm 完整终端仿真用）
    pty_raw: Arc<Mutex<PtyRawStore>>,
}

impl CommandHandle {
    fn list(&self) -> Result<serde_json::Value, KernelError> {
        let items: Vec<CommandRow> = self.db.with_conn(|conn| {
            let mut stmt = conn
                .prepare(
                    "SELECT id, name, body, category, workdir, depends_on, shell, env_profile_id, COALESCE(terminal, ''), COALESCE(run_mode, 'pipe')
                     FROM cmd_items ORDER BY name",
                )
                .map_err(|e| KernelError::Db(e.to_string()))?;
            let rows = stmt
                .query_map([], |row| {
                    Ok(CommandRow {
                        id: row.get(0)?,
                        name: row.get(1)?,
                        body: row.get(2)?,
                        category: row.get(3)?,
                        workdir: row.get(4)?,
                        depends_on: row.get(5)?,
                        shell: row.get(6)?,
                        env_profile_id: row.get(7)?,
                        terminal: row.get(8)?,
                        run_mode: row.get(9)?,
                    })
                })
                .map_err(|e| KernelError::Db(e.to_string()))?;
            rows.collect::<Result<Vec<_>, _>>()
                .map_err(|e| KernelError::Db(e.to_string()))
        })?;
        let env_profiles = self.env_profiles()?;
        let runs = self.recent_runs(100)?;
        Ok(serde_json::json!({ "items": items, "runs": runs, "envProfiles": env_profiles }))
    }

    fn recent_runs(&self, limit: i64) -> Result<Vec<RunRow>, KernelError> {
        self.db.with_conn(|conn| {
            let mut stmt = conn
                .prepare(
                    "SELECT r.id, r.item_id, i.name, r.exit_code, r.started_at, r.finished_at
                     FROM cmd_runs r JOIN cmd_items i ON i.id = r.item_id
                     ORDER BY r.id DESC LIMIT ?1",
                )
                .map_err(|e| KernelError::Db(e.to_string()))?;
            let rows = stmt
                .query_map([limit], |row| {
                    Ok(RunRow {
                        id: row.get(0)?,
                        item_id: row.get(1)?,
                        name: row.get(2)?,
                        exit_code: row.get(3)?,
                        started_at: row.get(4)?,
                        finished_at: row.get(5)?,
                    })
                })
                .map_err(|e| KernelError::Db(e.to_string()))?;
            rows.collect::<Result<Vec<_>, _>>()
                .map_err(|e| KernelError::Db(e.to_string()))
        })
    }

    /// 环境配置列表（id/name/vars 展开成 [{key,value}]，供前端编辑）
    fn env_profiles(&self) -> Result<Vec<serde_json::Value>, KernelError> {
        self.db.with_conn(|conn| {
            let mut stmt = conn
                .prepare("SELECT id, name, vars FROM cmd_env_profiles ORDER BY name")
                .map_err(|e| KernelError::Db(e.to_string()))?;
            let rows = stmt
                .query_map([], |row| {
                    let id: i64 = row.get(0)?;
                    let name: String = row.get(1)?;
                    let vars: String = row.get(2)?;
                    Ok((id, name, vars))
                })
                .map_err(|e| KernelError::Db(e.to_string()))?
                .collect::<Result<Vec<_>, _>>()
                .map_err(|e| KernelError::Db(e.to_string()))?;
            Ok(rows
                .into_iter()
                .map(|(id, name, vars)| {
                    serde_json::json!({ "id": id, "name": name, "vars": vars })
                })
                .collect())
        })
    }

    /// 某环境配置的键值对（运行注入用；解析失败返回空）
    fn env_pairs(&self, id: Option<i64>) -> Vec<(String, String)> {
        let Some(id) = id else { return Vec::new() };
        let raw: Option<String> = self
            .db
            .with_conn(|conn| {
                conn.query_row("SELECT vars FROM cmd_env_profiles WHERE id=?1", [id], |r| r.get(0))
                    .map_err(|e| KernelError::Db(e.to_string()))
            })
            .ok();
        let Some(raw) = raw else { return Vec::new() };
        let Ok(map) = serde_json::from_str::<serde_json::Map<String, serde_json::Value>>(&raw) else {
            return Vec::new();
        };
        let vars: std::collections::BTreeMap<String, String> = map
            .into_iter()
            .filter_map(|(k, v)| v.as_str().map(|sv| (k, sv.to_string())))
            .collect();
        // 值里可以引用别的变量：`%JAVA_HOME%\bin;%PATH%` / `${JAVA_HOME}/bin:${PATH}`。
        // 引用「自己」（PATH 里的 %PATH%）取的是系统原有的值 —— 这才是"追加"的正确写法，
        // 否则用户只能手抄一遍完整 PATH。
        vars.iter()
            .map(|(k, v)| {
                (
                    k.clone(),
                    render_env_value(v, k, &vars, 4, &|name| std::env::var(name).ok()),
                )
            })
            .collect()
    }

    /// 环境配置保存（id 有则更新）
    fn env_save(&self, args: &serde_json::Value) -> Result<serde_json::Value, KernelError> {
        let name = str_arg(args, "name")?;
        let vars = args
            .get("vars")
            .and_then(|v| v.as_object())
            .map(|o| serde_json::Value::Object(o.clone()))
            .unwrap_or_else(|| serde_json::json!({}));
        let vars_str = vars.to_string();
        let id = opt_i64(args, "id");
        self.db.with_conn(|conn| match id {
            Some(id) => {
                conn.execute(
                    "UPDATE cmd_env_profiles SET name=?1, vars=?2 WHERE id=?3",
                    rusqlite::params![name, vars_str, id],
                )
                .map_err(|e| KernelError::Db(e.to_string()))?;
                Ok(serde_json::json!({ "id": id }))
            }
            None => {
                conn.execute(
                    "INSERT INTO cmd_env_profiles (name, vars) VALUES (?1, ?2)",
                    rusqlite::params![name, vars_str],
                )
                .map_err(|e| KernelError::Db(e.to_string()))?;
                Ok(serde_json::json!({ "id": conn.last_insert_rowid() }))
            }
        })
    }

    fn env_delete(&self, args: &serde_json::Value) -> Result<serde_json::Value, KernelError> {
        let id = opt_i64(args, "id")
            .ok_or_else(|| KernelError::Module("env_delete: missing id".into()))?;
        self.db.with_conn(|conn| {
            conn.execute("UPDATE cmd_items SET env_profile_id=NULL WHERE env_profile_id=?1", [id])
                .map_err(|e| KernelError::Db(e.to_string()))?;
            conn.execute("DELETE FROM cmd_env_profiles WHERE id=?1", [id])
                .map_err(|e| KernelError::Db(e.to_string()))?;
            Ok(serde_json::json!({ "deleted": id }))
        })
    }

    /// 分类改名 / 清空（命令域分类管理）
    fn category_rename(&self, args: &serde_json::Value) -> Result<serde_json::Value, KernelError> {
        let from = str_arg(args, "from")?;
        let to = args.get("to").and_then(|v| v.as_str()).map(|s| s.to_string());
        self.db.with_conn(|conn| {
            conn.execute(
                "UPDATE cmd_items SET category=?1 WHERE COALESCE(category,'')=?2",
                rusqlite::params![to, from],
            )
            .map_err(|e| KernelError::Db(e.to_string()))
        })?;
        Ok(serde_json::json!({ "ok": true }))
    }

    /// 分类管理：列表（含每个分类的命令数）
    fn cat_list(&self) -> Result<serde_json::Value, KernelError> {
        self.db.with_conn(|conn| {
            let mut stmt = conn
                .prepare(
                    "SELECT c.id, c.name,
                            (SELECT COUNT(*) FROM cmd_items i WHERE COALESCE(i.category,'')=c.name)
                     FROM cmd_categories c ORDER BY c.id",
                )
                .map_err(|e| KernelError::Db(e.to_string()))?;
            let rows = stmt
                .query_map([], |r| {
                    Ok(serde_json::json!({
                        "id": r.get::<_, i64>(0)?,
                        "name": r.get::<_, String>(1)?,
                        "count": r.get::<_, i64>(2)?,
                    }))
                })
                .map_err(|e| KernelError::Db(e.to_string()))?
                .collect::<Result<Vec<_>, _>>()
                .map_err(|e| KernelError::Db(e.to_string()))?;
            Ok(serde_json::json!({ "categories": rows }))
        })
    }

    /// 分类新增 / 改名（改名会批量改写命令上的 category）
    fn cat_save(&self, args: &serde_json::Value) -> Result<serde_json::Value, KernelError> {
        let name = str_arg(args, "name")?;
        let id = opt_i64(args, "id");
        let from = opt_str(args, "from");
        self.db.with_conn(|conn| {
            match id {
                Some(cid) => {
                    conn.execute(
                        "UPDATE cmd_categories SET name=?1 WHERE id=?2",
                        rusqlite::params![name, cid],
                    )
                    .map_err(|e| KernelError::Db(e.to_string()))?;
                    if let Some(f) = from {
                        conn.execute(
                            "UPDATE cmd_items SET category=?1 WHERE COALESCE(category,'')=?2",
                            rusqlite::params![name, f],
                        )
                        .map_err(|e| KernelError::Db(e.to_string()))?;
                    }
                }
                None => {
                    conn.execute(
                        "INSERT OR IGNORE INTO cmd_categories (name) VALUES (?1)",
                        rusqlite::params![name],
                    )
                    .map_err(|e| KernelError::Db(e.to_string()))?;
                }
            }
            Ok(serde_json::json!({ "ok": true }))
        })
    }

    /// 分类删除（命令上的 category 清空 = 未分类）
    fn cat_delete(&self, args: &serde_json::Value) -> Result<serde_json::Value, KernelError> {
        let name = str_arg(args, "name")?;
        self.db.with_conn(|conn| {
            conn.execute("DELETE FROM cmd_categories WHERE name=?1", [&name])
                .map_err(|e| KernelError::Db(e.to_string()))?;
            conn.execute(
                "UPDATE cmd_items SET category=NULL WHERE COALESCE(category,'')=?1",
                [&name],
            )
            .map_err(|e| KernelError::Db(e.to_string()))?;
            Ok(serde_json::json!({ "ok": true }))
        })
    }

    /// C2：用系统终端打开该命令（Windows：wt / 新控制台窗口；macOS：Terminal.app）
    fn run_external(&self, args: &serde_json::Value) -> Result<serde_json::Value, KernelError> {
        let id = opt_i64(args, "id")
            .ok_or_else(|| KernelError::Module("run_external: missing id".into()))?;
        let (_, body, workdir, shell, _, terminal, _) = self.fetch_item(id)?;
        // shell / terminal 只在 windows 分支用得到；macOS 上 clippy 会报 unused
        #[cfg(not(windows))]
        let _ = (&body, &shell, &terminal);
        let params = args.get("params").cloned().unwrap_or(serde_json::json!({}));
        let body = substitute(&body, &params);

        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            // 用户在命令上选了哪个终端就用哪个；留空走原来的「新控制台 + powershell -NoExit」
            let term = terminal.trim().to_lowercase();
            let mut cmd = if term == "wt" {
                // Windows Terminal：-d 指定起始目录，跑完用 -NoExit 留住窗口
                let mut c = std::process::Command::new("wt.exe");
                if !workdir.is_empty() {
                    c.args(["-d", workdir.as_str()]);
                }
                c.args(["powershell", "-NoLogo", "-NoProfile", "-NoExit", "-Command", body.as_str()]);
                c
            } else if term == "cmd" {
                let mut c = std::process::Command::new("cmd");
                c.raw_arg(format!("/k {}", body));
                if !workdir.is_empty() {
                    c.current_dir(&workdir);
                }
                c
            } else {
                let probe = if shell.trim().is_empty() || shell.eq_ignore_ascii_case("powershell") {
                    "powershell"
                } else if shell.eq_ignore_ascii_case("cmd") {
                    "cmd"
                } else {
                    shell.as_str()
                };
                let inner = if probe.eq_ignore_ascii_case("cmd") {
                    format!("cmd /k {}", body)
                } else {
                    format!("powershell -NoLogo -NoProfile -NoExit -Command \"{}\"", body.replace('"', "'"))
                };
                let mut c = std::process::Command::new("cmd");
                c.raw_arg(format!("/C start \"\" {}", inner));
                if !workdir.is_empty() {
                    c.current_dir(&workdir);
                }
                // 这层 cmd 只是「启动器」：不加 CREATE_NO_WINDOW 它会给自己分配一个控制台，
                // 于是先闪一个黑窗、再由 start 打开真正的 powershell 窗口。
                // 真正的终端窗口由 start 里的新进程创建，不受这个标志影响。
                const CREATE_NO_WINDOW: u32 = 0x0800_0000;
                c.creation_flags(CREATE_NO_WINDOW);
                c
            };
            cmd.spawn()
                .map_err(|e| KernelError::Module(format!("系统终端启动失败：{e}")))?;
        }

        #[cfg(target_os = "macos")]
        {
            let script = format!(
                "tell application \"Terminal\" to do script \"cd {} && {}\"",
                workdir.replace('"', ""),
                body.replace('"', "'")
            );
            std::process::Command::new("osascript")
                .arg("-e")
                .arg(script)
                .spawn()
                .map_err(|e| KernelError::Module(format!("Terminal 启动失败：{e}")))?;
        }

        #[cfg(all(not(windows), not(target_os = "macos")))]
        {
            std::process::Command::new("x-terminal-emulator")
                .arg("-e")
                .arg("sh")
                .arg("-c")
                .arg(&body)
                .spawn()
                .map_err(|e| KernelError::Module(format!("终端启动失败：{e}")))?;
        }

        Ok(serde_json::json!({ "external": true }))
    }

    fn upsert(&self, args: &serde_json::Value) -> Result<serde_json::Value, KernelError> {
        let name = str_arg(args, "name")?;
        let body = str_arg(args, "body")?;
        let category = opt_str(args, "category");
        let workdir = opt_str(args, "workdir");
        let depends_on = opt_i64(args, "dependsOn");
        let shell = opt_str(args, "shell");
        let env_profile_id = opt_i64(args, "envProfileId");
        let terminal = opt_str(args, "terminal");
        let run_mode = match opt_str(args, "runMode").as_deref() {
            Some("pty") => "pty",
            _ => "pipe",
        };
        let id = opt_i64(args, "id");
        self.db.with_conn(|conn| match id {
            Some(id) => {
                conn.execute(
                    "UPDATE cmd_items SET name=?1, body=?2, category=?3, workdir=?4, depends_on=?5,
                        shell=?6, env_profile_id=?7, terminal=?8, run_mode=?9 WHERE id=?10",
                    rusqlite::params![name, body, category, workdir, depends_on, shell, env_profile_id, terminal, run_mode, id],
                )
                .map_err(|e| KernelError::Db(e.to_string()))?;
                Ok(serde_json::json!({ "id": id }))
            }
            None => {
                conn.execute(
                    "INSERT INTO cmd_items (name, body, category, workdir, depends_on, shell, env_profile_id, terminal, run_mode)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
                    rusqlite::params![name, body, category, workdir, depends_on, shell, env_profile_id, terminal, run_mode],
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
            // 依赖本项的命令解除依赖，避免悬空引用
            conn.execute("UPDATE cmd_items SET depends_on=NULL WHERE depends_on=?1", [id])
                .map_err(|e| KernelError::Db(e.to_string()))?;
            conn.execute("DELETE FROM cmd_runs WHERE item_id=?1", [id])
                .map_err(|e| KernelError::Db(e.to_string()))?;
            conn.execute("DELETE FROM cmd_items WHERE id=?1", [id])
                .map_err(|e| KernelError::Db(e.to_string()))?;
            Ok(serde_json::json!({ "deleted": id }))
        })
    }

    fn fetch_item(&self, id: i64) -> Result<ItemTuple, KernelError> {
        self.db.with_conn(|conn| {
            conn.query_row(
                "SELECT name, body, COALESCE(workdir, ''), COALESCE(shell, ''), env_profile_id, COALESCE(terminal, ''), COALESCE(run_mode, 'pipe')
                 FROM cmd_items WHERE id=?1",
                [id],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, String>(2)?,
                        row.get::<_, String>(3)?,
                        row.get::<_, Option<i64>>(4)?,
                        row.get::<_, String>(5)?,
                        row.get::<_, String>(6)?,
                    ))
                },
            )
            .map_err(|e| KernelError::Db(e.to_string()))
        })
    }

    /// 查询一次运行记录的模式（pty / pipe）：重进已结束的会话时前端据此恢复 xterm 视图
    fn run_mode_of(&self, run_id: i64) -> String {
        self.db
            .with_conn(|conn| {
                conn.query_row(
                    "SELECT COALESCE(mode, 'pipe') FROM cmd_runs WHERE id=?1",
                    [run_id],
                    |row| row.get::<_, String>(0),
                )
                .optional()
                .map_err(|e| KernelError::Db(e.to_string()))
            })
            .ok()
            .flatten()
            .unwrap_or_else(|| "pipe".into())
    }

    fn start_run(&self, item_id: i64) -> Result<i64, KernelError> {
        let started = now_millis();
        self.db.with_conn(|conn| {
            conn.execute(
                "INSERT INTO cmd_runs (item_id, exit_code, started_at) VALUES (?1, NULL, ?2)",
                rusqlite::params![item_id, started],
            )
            .map_err(|e| KernelError::Db(e.to_string()))?;
            Ok(conn.last_insert_rowid())
        })
    }

    /// 记录本次运行的根进程 pid 与模式：应用异常退出后，下次打开可按 pid 终止遗留进程
    fn record_run_proc(&self, run_id: i64, pid: Option<i64>, mode: &str) {
        if pid.is_none() && mode == "pipe" {
            return;
        }
        let _ = self.db.with_conn(|conn| {
            conn.execute(
                "UPDATE cmd_runs SET pid=?1, mode=?2 WHERE id=?3",
                rusqlite::params![pid, mode, run_id],
            )
            .map_err(|e| KernelError::Db(e.to_string()))
        });
    }

    /// 单次执行：spawn → 事件流 → 落库 → finished 事件。pty=true 走伪终端（ConPTY / Unix PTY）。
    fn execute(
        &self,
        run_id: i64,
        item_id: i64,
        params: &serde_json::Value,
        pty: bool,
    ) -> Result<Option<i64>, KernelError> {
        let (name, body, workdir, shell, env_profile_id, _terminal, _run_mode) = self.fetch_item(item_id)?;
        let body = substitute(&body, params);
        // C2：按命令配置的 shell 包装；空 = 平台默认（win→powershell / unix→zsh）。
        // PTY 交互模式：Windows PowerShell 走 -NoLogo -NoProfile -Command（不加 -NonInteractive，
        // 让 claude 这类交互程序能正常读键盘；同时用 -NoExit 保持会话可继续输入）。
        let (prog, prog_args) = if pty && cfg!(windows) {
            let s = shell.trim().to_lowercase();
            if s == "cmd" {
                ("cmd".to_string(), vec!["/Q".to_string(), "/K".to_string(), body.clone()])
            } else if s == "pwsh" {
                ("pwsh".to_string(), vec!["-NoLogo".to_string(), "-NoProfile".to_string(), "-NoExit".to_string(), "-Command".to_string(), body.clone()])
            } else {
                ("powershell".to_string(), vec!["-NoLogo".to_string(), "-NoProfile".to_string(), "-NoExit".to_string(), "-Command".to_string(), body.clone()])
            }
        } else {
            shell_parts_for(&body, &shell)
        };
        // C1：注入环境配置（只进子进程，与系统环境隔离）
        let env_pairs = self.env_pairs(env_profile_id);

        if pty {
            let pty_system = native_pty_system();
            let pair = pty_system
                .openpty(PtySize { rows: 24, cols: 100, pixel_width: 0, pixel_height: 0 })
                .map_err(|e| KernelError::Module(format!("openpty: {e}")))?;
            let mut cmd = CommandBuilder::new(&prog);
            cmd.args(&prog_args);
            if !workdir.is_empty() {
                cmd.cwd(&workdir);
            }
            for (k, v) in std::env::vars() {
                cmd.env(k, v);
            }
            // 告诉子进程这是一个支持 256 色/真彩色的 xterm 兼容终端：
            // claude 这类 TUI（ink / node）据此决定是否启用颜色、光标控制和交互模式。
            cmd.env("TERM", "xterm-256color");
            cmd.env("COLORTERM", "truecolor");
            cmd.env("TERM_PROGRAM", "ConsoleKit");
            #[cfg(not(windows))]
            {
                if std::env::var_os("LANG").is_none() {
                    cmd.env("LANG", "en_US.UTF-8");
                }
                if std::env::var_os("LC_ALL").is_none() {
                    cmd.env("LC_ALL", "en_US.UTF-8");
                }
            }
            for (k, v) in &env_pairs {
                cmd.env(k, v);
            }
            let mut child = pair
                .slave
                .spawn_command(cmd)
                .map_err(|e| KernelError::Module(format!("spawn pty \"{name}\": {e}")))?;
            let mut reader = pair
                .master
                .try_clone_reader()
                .map_err(|e| KernelError::Module(format!("pty reader: {e}")))?;
            let killer = child.clone_killer();
            let pid = child.process_id();
            let writer: Arc<Mutex<Box<dyn Write + Send>>> = Arc::new(Mutex::new(
                pair.master
                    .take_writer()
                    .map_err(|e| KernelError::Module(format!("pty writer: {e}")))?,
            ));
            let pump_writer = writer.clone();

            self.runs.insert_pty(
                run_id as u64,
                item_id,
                PtyEntry { master: pair.master, killer, writer, pid },
            );
            self.record_run_proc(run_id, pid.map(|p| p as i64), "pty");
            drop(pair.slave);
            if self.runs.is_cancelled(run_id as u64) {
                // spawn 与 stop 相撞：落地后立刻补杀
                if let Some(p) = pid {
                    kill_process_tree(p);
                }
                let entry = self
                    .runs
                    .pty
                    .lock()
                    .ok()
                    .and_then(|m| m.get(&(run_id as u64)).cloned());
                if let Some(e) = entry {
                    let guard = e.lock();
                    if let Ok(mut guard) = guard {
                        let _ = guard.killer.kill();
                    }
                }
            }

            self.bus.publish(
                "command.run.started",
                &serde_json::json!({ "runId": run_id, "itemId": item_id, "name": name, "mode": "pty" }),
            );

            // 输出泵：PTY 字节流 → 逐行事件（同时写入缓冲，供补拉）
            // 1) 必须应答 ConPTY 的 DSR（\x1b[6n）：否则 shell 在启动阶段一直等光标位置，表现为「没有任何输出」
            // 2) 未换行的内容（交互提示符 / 全屏重绘）用 replace 事件实时刷新最后一行，不憋到进程退出
            let (bus2, out2, rid) = (self.bus.clone(), self.outputs.clone(), run_id);
            let raw2 = self.pty_raw.clone();
            let (pump_done_tx, pump_done_rx) = std::sync::mpsc::channel::<()>();
            let pump = std::thread::spawn(move || {
                let mut buf: Vec<u8> = Vec::new();
                let mut chunk = [0u8; 4096];
                // 未完成的 DSR 前缀（最多 4 字节）：不能把已处理过的序列尾部留进来，否则会重复应答
                let mut probe_pending: Vec<u8> = Vec::new();
                let mut partial_open = false;
                loop {
                    match reader.read(&mut chunk) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => {
                            // 1) 原始字节流：保留全部 ANSI/光标控制序列，给前端 xterm 完整终端仿真
                            let payload = raw2.lock().unwrap().push(rid, &chunk[..n]);
                            bus2.publish("command.run.pty", &payload);

                            // 2) 跨块扫描 DSR：ConPTY 启动时会发 CSI 6n / CSI ?6n 并等待终端应答，
                            //    否则 shell 卡在启动阶段不输出任何东西。只保留可能是「未完成前缀」的尾部。
                            probe_pending.extend_from_slice(&chunk[..n]);
                            let mut reply_cur = 0usize;
                            let mut reply_priv = 0usize;
                            let mut i = 0usize;
                            while i < probe_pending.len() {
                                if probe_pending[i] == 0x1b {
                                    let rest = &probe_pending[i..];
                                    if rest.starts_with(b"\x1b[6n") {
                                        reply_cur += 1;
                                        i += 4;
                                        continue;
                                    }
                                    if rest.starts_with(b"\x1b[?6n") {
                                        reply_priv += 1;
                                        i += 5;
                                        continue;
                                    }
                                    let is_prefix = matches!(
                                        rest,
                                        b"\x1b" | b"\x1b[" | b"\x1b[6" | b"\x1b[?" | b"\x1b[?6"
                                    );
                                    if is_prefix {
                                        break;
                                    }
                                }
                                i += 1;
                            }
                            probe_pending.drain(..i);
                            if reply_cur > 0 || reply_priv > 0 {
                                if let Ok(mut w) = pump_writer.lock() {
                                    for _ in 0..reply_cur {
                                        let _ = w.write_all(b"\x1b[1;1R");
                                    }
                                    for _ in 0..reply_priv {
                                        let _ = w.write_all(b"\x1b[?1;1R");
                                    }
                                    let _ = w.flush();
                                }
                            }

                            // 3) 逐行文本（运行中心 tail / 首页摘要仍然使用清洗后的行文本）
                            buf.extend_from_slice(&chunk[..n]);
                            while let Some(pos) = buf.iter().position(|&b| b == b'\n') {
                                let mut line: Vec<u8> = buf.drain(..=pos).collect();
                                line.pop(); // \n
                                if line.last() == Some(&b'\r') {
                                    line.pop();
                                }
                                let text = strip_ansi(&String::from_utf8_lossy(&line));
                                if text.is_empty() && !line.is_empty() {
                                    // 纯控制序列行（清屏/光标移动）不产生可见行
                                    continue;
                                }
                                if partial_open {
                                    publish_replace(&bus2, &out2, rid, "pty", text);
                                    partial_open = false;
                                } else {
                                    publish_output(&bus2, &out2, rid, "pty", text);
                                }
                            }
                            // 未换行的当前行：实时发布（replace 覆盖上一次的临时行）
                            if !buf.is_empty() {
                                let text = strip_ansi(&String::from_utf8_lossy(&buf));
                                if !text.is_empty() {
                                    if partial_open {
                                        publish_replace(&bus2, &out2, rid, "pty", text);
                                    } else {
                                        publish_output(&bus2, &out2, rid, "pty", text);
                                        partial_open = true;
                                    }
                                }
                                // 长时间没有换行的全屏重绘流：防止 buf 无限增长拖垮内存
                                if buf.len() > 64 * 1024 {
                                    buf.clear();
                                    partial_open = false;
                                }
                            }
                        }
                    }
                }
                if !buf.is_empty() {
                    let text = strip_ansi(&String::from_utf8_lossy(&buf));
                    if !text.is_empty() {
                        if partial_open {
                            publish_replace(&bus2, &out2, rid, "pty", text);
                        } else {
                            publish_output(&bus2, &out2, rid, "pty", text);
                        }
                    }
                }
                let _ = pump_done_tx.send(());
            });

            let status = child.wait().map_err(|e| KernelError::Module(format!("pty wait: {e}")))?;
            // 给输出泵一点时间把最后一行冲完；不无限等（ConPTY 偶发不关读端时不能卡住收尾）
            let _ = pump_done_rx.recv_timeout(Duration::from_millis(800));
            drop(pump);
            let code: Option<i64> = Some(i64::from(status.exit_code()));
            // 0xC0000142 = STATUS_DLL_INIT_FAILED：ConPTY 起不来 shell 时就是这个码。
            // 返回 Err 而不是就地收尾：run() 会拿同一个 runId 改用管道重跑，
            // 用户端只看到「已自动改用管道」，不会停在空终端上。
            if code == Some(0xC000_0142) {
                return Err(KernelError::Module(
                    "ConPTY 启动 shell 失败（0xC0000142）".into(),
                ));
            }
            self.finish_run(run_id, item_id, code);
            Ok(code)
        } else {
            let mut command = Command::new(&prog);
            command
                .args(&prog_args)
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped());
            // Windows：不设这个标志，控制台程序会各自分配一个窗口（列表点播放时
            // 那个「终端一闪而逝」就是它）。管道模式不需要任何窗口。
            #[cfg(windows)]
            {
                use std::os::windows::process::CommandExt;
                const CREATE_NO_WINDOW: u32 = 0x0800_0000;
                command.creation_flags(CREATE_NO_WINDOW);
            }
            for (k, v) in &env_pairs {
                command.env(k, v);
            }
            if !workdir.is_empty() {
                command.current_dir(&workdir);
            }
            // Unix：让 shell 成为独立进程组组长，终止时可以整组 SIGKILL
            #[cfg(unix)]
            {
                use std::os::unix::process::CommandExt;
                command.process_group(0);
            }
            let mut child = command
                .spawn()
                .map_err(|e| KernelError::Module(format!("spawn \"{name}\": {e}")))?;
            let stdout = child.stdout.take();
            let stderr = child.stderr.take();
            let pid_now = child.id();
            let child = Arc::new(Mutex::new(child));
            self.runs.insert_pipe(run_id as u64, item_id, child.clone());
            self.record_run_proc(run_id, Some(pid_now as i64), "pipe");
            if self.runs.is_cancelled(run_id as u64) {
                // spawn 与 stop 相撞：落地后立刻补杀
                let pid = child.lock().ok().map(|c| c.id());
                if let Some(p) = pid {
                    kill_process_tree(p);
                }
                if let Ok(mut c) = child.lock() {
                    let _ = c.kill();
                }
            }

            self.bus.publish(
                "command.run.started",
                &serde_json::json!({ "runId": run_id, "itemId": item_id, "name": name, "mode": "pipe" }),
            );

            // 逐行读字节并按 UTF-8 有损解码：不能用 `.lines()`，遇到非 UTF-8（中文 Windows
            // 下 GBK 输出 / 二进制进度）会 Err 并 map_while 终止整条管道，表现为「没有输出」。
            for (reader, stream) in [
                (stdout.map(|r| Box::new(r) as Box<dyn Read + Send>), "out"),
                (stderr.map(|r| Box::new(r) as Box<dyn Read + Send>), "err"),
            ] {
                let Some(reader) = reader else { continue };
                let (bus2, out2, rid) = (self.bus.clone(), self.outputs.clone(), run_id);
                std::thread::spawn(move || {
                    let mut br = BufReader::new(reader);
                    let mut buf: Vec<u8> = Vec::new();
                    loop {
                        buf.clear();
                        match br.read_until(b'\n', &mut buf) {
                            Ok(0) | Err(_) => break,
                            Ok(_) => {
                                while matches!(buf.last(), Some(b'\n') | Some(b'\r')) {
                                    buf.pop();
                                }
                                let line = String::from_utf8_lossy(&buf).to_string();
                                publish_output(&bus2, &out2, rid, stream, line);
                            }
                        }
                    }
                });
            }

            // 不能持锁 wait（stop 需要同一把锁去 kill 会死锁）：短轮询 try_wait
            let code: Option<i64> = loop {
                let status = match child.lock() {
                    Ok(mut c) => c.try_wait(),
                    Err(_) => break None,
                };
                match status {
                    Ok(Some(s)) => break s.code().map(i64::from),
                    Ok(None) => std::thread::sleep(Duration::from_millis(25)),
                    Err(_) => break None,
                }
            };
            self.finish_run(run_id, item_id, code);
            Ok(code)
        }
    }

    fn finish_run(&self, run_id: i64, item_id: i64, code: Option<i64>) {
        let finished = now_millis();
        let _ = self.db.with_conn(|conn| {
            conn.execute(
                "UPDATE cmd_runs SET exit_code=?1, finished_at=?2 WHERE id=?3",
                rusqlite::params![code, finished, run_id],
            )
            .map_err(|e| KernelError::Db(e.to_string()))
        });
        self.runs.remove(run_id as u64);
        self.bus.publish(
            "command.run.finished",
            &serde_json::json!({
                "runId": run_id,
                "itemId": item_id,
                "exitCode": code,
            }),
        );
    }

    /// 拓扑排序（brief C-01：依赖拓扑排序启动）。自动并入传递依赖；成环 → 明确报错。
    fn topo_order(&self, selected: &[i64]) -> Result<Vec<i64>, KernelError> {
        let deps: HashMap<i64, Option<i64>> = self.db.with_conn(|conn| {
            let mut stmt = conn
                .prepare("SELECT id, depends_on FROM cmd_items")
                .map_err(|e| KernelError::Db(e.to_string()))?;
            let rows = stmt
                .query_map([], |row| Ok((row.get::<_, i64>(0)?, row.get::<_, Option<i64>>(1)?)))
                .map_err(|e| KernelError::Db(e.to_string()))?;
            rows.collect::<Result<HashMap<_, _>, _>>()
                .map_err(|e| KernelError::Db(e.to_string()))
        })?;

        let mut set: HashSet<i64> = HashSet::new();
        let mut stack: Vec<i64> = selected.to_vec();
        while let Some(id) = stack.pop() {
            if !set.insert(id) {
                continue;
            }
            if let Some(dep) = deps.get(&id).copied().flatten() {
                stack.push(dep);
            }
        }

        // Kahn：边 dep -> item（仅限集合内）
        let mut indegree: HashMap<i64, usize> = set.iter().map(|&i| (i, 0)).collect();
        let mut children: HashMap<i64, Vec<i64>> = HashMap::new();
        for &id in &set {
            if let Some(dep) = deps.get(&id).copied().flatten() {
                if set.contains(&dep) {
                    *indegree.get_mut(&id).unwrap() += 1;
                    children.entry(dep).or_default().push(id);
                }
            }
        }
        let mut queue: Vec<i64> = set.iter().copied().filter(|i| indegree[i] == 0).collect();
        queue.sort_unstable();
        let mut order = Vec::with_capacity(set.len());
        while let Some(id) = queue.pop() {
            order.push(id);
            if let Some(kids) = children.get(&id) {
                for &kid in kids {
                    let d = indegree.get_mut(&kid).unwrap();
                    *d -= 1;
                    if *d == 0 {
                        queue.push(kid);
                    }
                }
            }
            queue.sort_unstable_by(|a, b| b.cmp(a));
        }
        if order.len() != set.len() {
            return Err(KernelError::Module(
                "依赖成环：批量执行需要无环依赖图（先在编辑里解除依赖）".into(),
            ));
        }
        Ok(order)
    }

    /// 上次退出遗留的运行（finished_at 为空、不是本次会话活跃 run）：进程可能还在跑
    fn orphan_runs(&self) -> Result<serde_json::Value, KernelError> {
        let live = self.runs.live_ids();
        let rows: Vec<serde_json::Value> = self.db.with_conn(|conn| {
            let mut stmt = conn
                .prepare(
                    "SELECT r.id, r.item_id, i.name, r.started_at, r.pid, COALESCE(r.mode, 'pipe')
                     FROM cmd_runs r JOIN cmd_items i ON i.id = r.item_id
                     WHERE r.finished_at IS NULL AND r.pid IS NOT NULL
                     ORDER BY r.id DESC LIMIT 30",
                )
                .map_err(|e| KernelError::Db(e.to_string()))?;
            let mapped = stmt
                .query_map([], |r| {
                    Ok((
                        r.get::<_, i64>(0)?,
                        r.get::<_, i64>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, Option<i64>>(3)?,
                        r.get::<_, Option<i64>>(4)?,
                        r.get::<_, String>(5)?,
                    ))
                })
                .map_err(|e| KernelError::Db(e.to_string()))?;
            let mut out = Vec::new();
            for row in mapped.flatten() {
                let (id, item_id, name, started_at, pid, mode) = row;
                if live.contains(&id) {
                    continue;
                }
                out.push(serde_json::json!({
                    "id": id,
                    "itemId": item_id,
                    "name": name,
                    "startedAt": started_at,
                    "pid": pid,
                    "mode": mode,
                }));
            }
            Ok(out)
        })?;
        Ok(serde_json::json!({ "items": rows }))
    }

    /// 手动停止一条遗留运行：按持久化的 pid 杀进程树，并把运行记录收尾
    fn stop_orphan(&self, args: &serde_json::Value) -> Result<serde_json::Value, KernelError> {
        let run_id = args
            .get("runId")
            .and_then(|v| v.as_i64())
            .ok_or_else(|| KernelError::Module("stop_orphan: missing runId".into()))?;
        let info: Option<(Option<i64>, Option<i64>)> = self
            .db
            .with_conn(|conn| {
                conn.query_row(
                    "SELECT pid, finished_at FROM cmd_runs WHERE id=?1",
                    [run_id],
                    |r| Ok((r.get::<_, Option<i64>>(0)?, r.get::<_, Option<i64>>(1)?)),
                )
                .optional()
                .map_err(|e| KernelError::Db(e.to_string()))
            })?;
        let Some((pid, finished_at)) = info else {
            return Err(KernelError::Module(format!("没有这条运行记录：{run_id}")));
        };
        let live = self.runs.live_ids().contains(&run_id);
        if let Some(p) = pid {
            if p > 0 && !live {
                kill_process_tree(p as u32);
            }
        }
        if finished_at.is_none() {
            let _ = self.db.with_conn(|conn| {
                conn.execute(
                    "UPDATE cmd_runs SET exit_code=NULL, finished_at=?1 WHERE id=?2",
                    rusqlite::params![now_millis(), run_id],
                )
                .map_err(|e| KernelError::Db(e.to_string()))
            });
        }
        Ok(serde_json::json!({ "runId": run_id, "stopped": !live }))
    }

    /// 批量执行：拓扑序逐个跑（依赖先行）；failFast 时首个非零退出即中止。
    fn batch(&self, args: &serde_json::Value) -> Result<serde_json::Value, KernelError> {
        let ids: Vec<i64> = args
            .get("ids")
            .and_then(|v| v.as_array())
            .map(|a| a.iter().filter_map(|x| x.as_i64()).collect())
            .ok_or_else(|| KernelError::Module("batch: missing ids".into()))?;
        let fail_fast = args.get("failFast").and_then(|v| v.as_bool()).unwrap_or(true);
        if ids.is_empty() {
            return Ok(serde_json::json!({ "order": [], "chainRun": null }));
        }
        let order = self.topo_order(&ids)?;
        let chain_run = self.next_chain_seq();

        let (bus2, handle, order2, ff) = (self.bus.clone(), self.clone(), order.clone(), fail_fast);
        std::thread::spawn(move || {
            let total = order2.len();
            let mut aborted = false;
            for (idx, &id) in order2.iter().enumerate() {
                let name = handle.fetch_item(id).map(|(n, _, _, _, _, _, _)| n).unwrap_or_default();
                bus2.publish(
                    "command.chain.progress",
                    &serde_json::json!({
                        "chainRun": chain_run,
                        "done": idx,
                        "total": total,
                        "currentName": name,
                    }),
                );
                let run_id = match handle.start_run(id) {
                    Ok(r) => r,
                    Err(_) => {
                        aborted = true;
                        break;
                    }
                };
                match handle.execute(run_id, id, &serde_json::json!({}), false) {
                    Ok(Some(code)) if code != 0 && ff => {
                        aborted = true;
                        break;
                    }
                    Ok(_) => {}
                    Err(_) => {
                        if ff {
                            aborted = true;
                            break;
                        }
                    }
                }
            }
            bus2.publish(
                "command.chain.finished",
                &serde_json::json!({ "chainRun": chain_run, "aborted": aborted }),
            );
        });

        Ok(serde_json::json!({ "order": order, "chainRun": chain_run }))
    }

    fn next_chain_seq(&self) -> u64 {
        static SEQ: AtomicU64 = AtomicU64::new(0);
        SEQ.fetch_add(1, Ordering::Relaxed) + 1
    }

    fn run(&self, args: &serde_json::Value) -> Result<serde_json::Value, KernelError> {
        let id = args
            .get("id")
            .and_then(|v| v.as_i64())
            .ok_or_else(|| KernelError::Module("run: missing id".into()))?;
        let params = args.get("params").cloned().unwrap_or(serde_json::json!({}));
        let want_pty = args.get("pty").and_then(|v| v.as_bool());
        let pty = match want_pty {
            Some(v) => v,
            None => self
                .fetch_item(id)
                .map(|(_, _, _, _, _, _, rm)| rm == "pty")
                .unwrap_or(false),
        };

        // 允许同一条命令同时跑多个实例（例如开多个 claude 会话），每次运行都是独立 runId
        let run_id = self.start_run(id)?;
        self.runs.mark_active(id, run_id);
        let handle = self.clone();
        std::thread::spawn(move || {
            if handle.runs.is_cancelled(run_id as u64) {
                handle.finish_run(run_id, id, None);
                return;
            }
            // 失败必须冒泡成事件：早先 `let _ = execute(...)` 把错误吞了，
            // 前端永远停在「等待输出…」，用户看到的就是「运行没用」。
            if let Err(e) = handle.execute(run_id, id, &params, pty) {
                let msg = match e {
                    KernelError::Module(s) => s,
                    other => other.to_string(),
                };
                // PTY 起不来（openpty 失败 / ConPTY 0xC0000142 / 本机 DLL 初始化失败）时
                // 自动改用管道重跑同一个 run：用户点的是「运行」，不该因为终端后端
                // 不支持就什么都不出。runId 不变，终端页仍然接得上。
                if pty {
                    publish_output(
                        &handle.bus,
                        &handle.outputs,
                        run_id,
                        "err",
                        format!("[提示] 交互式终端在本机启动失败（{msg}），已自动改用管道模式重跑。"),
                    );
                    match handle.execute(run_id, id, &params, false) {
                        Ok(_) => return,
                        Err(e2) => {
                            let m2 = match e2 {
                                KernelError::Module(s) => s,
                                other => other.to_string(),
                            };
                            publish_output(
                                &handle.bus,
                                &handle.outputs,
                                run_id,
                                "err",
                                format!("[启动失败] {m2}"),
                            );
                            handle.finish_run(run_id, id, None);
                            return;
                        }
                    }
                }
                publish_output(
                    &handle.bus,
                    &handle.outputs,
                    run_id,
                    "err",
                    format!("[启动失败] {msg}"),
                );
                handle.finish_run(run_id, id, None);
            }
        });
        Ok(serde_json::json!({ "runId": run_id }))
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

const MIGRATIONS: &[(i64, &str)] = &[
    (
        1,
        "CREATE TABLE IF NOT EXISTS cmd_items (
            id INTEGER PRIMARY KEY,
            name TEXT NOT NULL,
            body TEXT NOT NULL,
            category TEXT,
            workdir TEXT,
            disabled INTEGER NOT NULL DEFAULT 0
        );
        CREATE TABLE IF NOT EXISTS cmd_chains (
            id INTEGER PRIMARY KEY,
            name TEXT NOT NULL,
            mode TEXT NOT NULL DEFAULT 'and'
        );
        CREATE TABLE IF NOT EXISTS cmd_runs (
            id INTEGER PRIMARY KEY,
            item_id INTEGER NOT NULL REFERENCES cmd_items(id),
            exit_code INTEGER,
            started_at INTEGER,
            finished_at INTEGER
        );
        CREATE TABLE IF NOT EXISTS cmd_env_profiles (
            id INTEGER PRIMARY KEY,
            name TEXT NOT NULL UNIQUE,
            vars TEXT NOT NULL DEFAULT '{}'
        );",
    ),
    // v2（M1.5）：依赖列——批量执行拓扑排序的依据
    (2, "ALTER TABLE cmd_items ADD COLUMN depends_on INTEGER;"),
    // v3（M5+）：运行 shell 选择 + 环境配置关联
    (
        3,
        "ALTER TABLE cmd_items ADD COLUMN shell TEXT;
         ALTER TABLE cmd_items ADD COLUMN env_profile_id INTEGER;",
    ),
    // v4：分类表（默认四类可删改）+ 系统终端运行
    (
        4,
        "CREATE TABLE IF NOT EXISTS cmd_categories (
            id INTEGER PRIMARY KEY,
            name TEXT NOT NULL UNIQUE
        );
        INSERT OR IGNORE INTO cmd_categories (name) VALUES ('构建');
        INSERT OR IGNORE INTO cmd_categories (name) VALUES ('测试');
        INSERT OR IGNORE INTO cmd_categories (name) VALUES ('部署');
        INSERT OR IGNORE INTO cmd_categories (name) VALUES ('脚本');",
    ),
    // v5：系统终端用哪个终端程序（空 = 平台默认）
    (5, "ALTER TABLE cmd_items ADD COLUMN terminal TEXT;"),
    // v6：运行模式（pipe / pty 交互终端）+ 运行记录保存进程 pid / 模式，退出后可清理遗留
    (
        6,
        "ALTER TABLE cmd_items ADD COLUMN run_mode TEXT NOT NULL DEFAULT 'pipe';
         ALTER TABLE cmd_runs ADD COLUMN pid INTEGER;
         ALTER TABLE cmd_runs ADD COLUMN mode TEXT NOT NULL DEFAULT 'pipe';",
    ),
];

impl DomainModule for CommandModule {
    fn id(&self) -> DomainId {
        DomainId::Command
    }

    fn migrate(&self, db: &KernelDb) -> Result<(), KernelError> {
        for (version, sql) in MIGRATIONS {
            db.migrate("command", *version, sql)?;
        }
        Ok(())
    }

    fn stats(&self, db: &KernelDb) -> Result<DomainStats, KernelError> {
        let count = db.with_conn(|conn| {
            conn.query_row(
                "SELECT COUNT(*) FROM cmd_items WHERE disabled = 0",
                [],
                |row| row.get::<_, u64>(0),
            )
            .map_err(|e| KernelError::Db(e.to_string()))
        })?;
        Ok(DomainStats { count, status: "idle".into() })
    }

    /// 裸名命令，Registry 暴露为 "command__*"（R4）
    fn commands(&self) -> Vec<CommandEntry> {
        vec![
            wrap("list", {
                let m = self.handle.clone();
                move |_| m.list()
            }),
            wrap("cat_list", {
                let m = self.handle.clone();
                move |_args| m.cat_list()
            }),
            wrap("cat_save", {
                let m = self.handle.clone();
                move |args| m.cat_save(&args)
            }),
            wrap("cat_delete", {
                let m = self.handle.clone();
                move |args| m.cat_delete(&args)
            }),
            wrap("run_external", {
                let m = self.handle.clone();
                move |args| m.run_external(&args)
            }),
            wrap("env_save", {
                let m = self.handle.clone();
                move |args| m.env_save(&args)
            }),
            wrap("env_delete", {
                let m = self.handle.clone();
                move |args| m.env_delete(&args)
            }),
            wrap("category_rename", {
                let m = self.handle.clone();
                move |args| m.category_rename(&args)
            }),

            wrap("upsert", {
                let m = self.handle.clone();
                move |args| m.upsert(&args)
            }),
            wrap("delete", {
                let m = self.handle.clone();
                move |args| m.delete(&args)
            }),
            wrap("run", {
                let m = self.handle.clone();
                move |args| m.run(&args)
            }),
            wrap("batch", {
                let m = self.handle.clone();
                move |args| m.batch(&args)
            }),
            wrap("stop", {
                let m = self.handle.clone();
                move |args| {
                    let run_id = args
                        .get("runId")
                        .and_then(|v| v.as_u64())
                        .ok_or_else(|| KernelError::Module("stop: missing runId".into()))?;
                    Ok(serde_json::json!({ "stopped": m.runs.kill(run_id), "runId": run_id }))
                }
            }),
            wrap("stop_all", {
                let m = self.handle.clone();
                move |_args| {
                    let n = m.runs.kill_all();
                    Ok(serde_json::json!({ "stopped": n }))
                }
            }),
            wrap("orphan_runs", {
                let m = self.handle.clone();
                move |_args| m.orphan_runs()
            }),
            wrap("stop_orphan", {
                let m = self.handle.clone();
                move |args| m.stop_orphan(&args)
            }),
            wrap("run_output", {
                let m = self.handle.clone();
                move |args| {
                    let run_id = args
                        .get("runId")
                        .and_then(|v| v.as_i64())
                        .ok_or_else(|| KernelError::Module("run_output: missing runId".into()))?;
                    let lines = m.outputs.lock().unwrap().get(run_id);
                    let mode = m.run_mode_of(run_id);
                    Ok(serde_json::json!({ "runId": run_id, "mode": mode, "lines": lines }))
                }
            }),
            wrap("pty_raw", {
                let m = self.handle.clone();
                move |args| {
                    let run_id = args
                        .get("runId")
                        .and_then(|v| v.as_i64())
                        .ok_or_else(|| KernelError::Module("pty_raw: missing runId".into()))?;
                    Ok(m.pty_raw.lock().unwrap().snapshot(run_id))
                }
            }),
            wrap("pty_input", {
                let m = self.handle.clone();
                move |args| {
                    let run_id = args
                        .get("runId")
                        .and_then(|v| v.as_u64())
                        .ok_or_else(|| KernelError::Module("pty_input: missing runId".into()))?;
                    let data = str_arg(&args, "data")?;
                    let entry = m.runs.pty.lock().unwrap().get(&run_id).cloned();
                    match entry {
                        Some(e) => {
                            if let Ok(guard) = e.lock() {
                                if let Ok(mut w) = guard.writer.lock() {
                                    let _ = w.write_all(data.as_bytes());
                                    let _ = w.flush();
                                }
                            }
                            Ok(serde_json::json!({ "written": true }))
                        }
                        None => Ok(serde_json::json!({ "written": false })),
                    }
                }
            }),
            wrap("pty_resize", {
                let m = self.handle.clone();
                move |args| {
                    let run_id = args
                        .get("runId")
                        .and_then(|v| v.as_u64())
                        .ok_or_else(|| KernelError::Module("pty_resize: missing runId".into()))?;
                    let rows = args.get("rows").and_then(|v| v.as_u64()).unwrap_or(24);
                    let cols = args.get("cols").and_then(|v| v.as_u64()).unwrap_or(100);
                    let entry = m.runs.pty.lock().unwrap().get(&run_id).cloned();
                    if let Some(e) = entry {
                        let _ = e.lock().unwrap().master.resize(PtySize {
                            rows: rows.min(u16::MAX as u64) as u16,
                            cols: cols.min(u16::MAX as u64) as u16,
                            pixel_width: 0,
                            pixel_height: 0,
                        });
                    }
                    Ok(serde_json::json!({ "resized": true }))
                }
            }),
        ]
    }
}

impl CommandModule {
    pub fn new(db: Arc<KernelDb>, bus: Arc<EventBus>) -> Self {
        Self {
            handle: CommandHandle {
                db,
                bus,
                runs: Arc::new(RunRegistry::default()),
                outputs: Arc::new(Mutex::new(OutputStore::default())),
                pty_raw: Arc::new(Mutex::new(PtyRawStore::default())),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ck_kernel::ModuleRegistry;
    use std::sync::mpsc;

    /// 环境变量值的引用展开：%VAR% / ${VAR} / $VAR，引用自己取系统原值（追加语义）
    #[test]
    fn env_value_reference_expansion() {
        let mut vars = std::collections::BTreeMap::new();
        vars.insert("JAVA_HOME".to_string(), "C:\\jdk".to_string());
        vars.insert("PATH".to_string(), "%JAVA_HOME%\\bin;%PATH%".to_string());
        vars.insert(
            "CLASSPATH".to_string(),
            ".;%JAVA_HOME%\\lib\\tools.jar".to_string(),
        );
        let ambient = |n: &str| match n {
            "PATH" => Some("C:\\Windows".to_string()),
            "HOME" => Some("/home/lei".to_string()),
            _ => None,
        };

        // 引用别的变量 + 引用自己 = 追加
        assert_eq!(
            render_env_value("%JAVA_HOME%\\bin;%PATH%", "PATH", &vars, 4, &ambient),
            "C:\\jdk\\bin;C:\\Windows"
        );
        // 只有被引用的变量需要展开时也能展开（不要求顺序）
        assert_eq!(
            render_env_value(".;%JAVA_HOME%\\lib\\tools.jar", "CLASSPATH", &vars, 4, &ambient),
            ".;C:\\jdk\\lib\\tools.jar"
        );
        // POSIX 两种写法
        assert_eq!(
            render_env_value("${JAVA_HOME}/bin:${PATH}", "PATH", &vars, 4, &ambient),
            "C:\\jdk/bin:C:\\Windows"
        );
        assert_eq!(
            render_env_value("$HOME/proj", "PYTHONPATH", &vars, 4, &ambient),
            "/home/lei/proj"
        );
        // 解析不到的变量原样保留（可见才好排查，而不是悄悄变空串）
        assert_eq!(
            render_env_value("%NOPE%\\a", "X", &vars, 4, &ambient),
            "%NOPE%\\a"
        );
        // 纯文本不动
        assert_eq!(
            render_env_value("--max-old-space-size=4096", "NODE_OPTIONS", &vars, 4, &ambient),
            "--max-old-space-size=4096"
        );
    }

    /// 互相引用不能无限递归（depth 截断后原样返回）
    #[test]
    fn env_value_recursion_is_bounded() {
        let mut vars = std::collections::BTreeMap::new();
        vars.insert("A".to_string(), "%B%".to_string());
        vars.insert("B".to_string(), "%A%".to_string());
        let ambient = |_: &str| None;
        let out = render_env_value("%A%", "C", &vars, 4, &ambient);
        assert!(out.len() < 64, "不应无限展开：{out}");
    }

    fn setup() -> (Arc<KernelDb>, Arc<EventBus>, ModuleRegistry) {
        let db = Arc::new(KernelDb::open_in_memory().unwrap());
        let bus = Arc::new(EventBus::new());
        let mut registry = ModuleRegistry::new();
        registry.register(Arc::new(CommandModule::new(db.clone(), bus.clone())));
        registry.migrate_all(&db).unwrap();
        (db, bus, registry)
    }

    fn create(
        registry: &ModuleRegistry,
        db: &Arc<KernelDb>,
        name: &str,
        depends_on: Option<i64>,
    ) -> i64 {
        let created = registry
            .call(
                db,
                DomainId::Command,
                "upsert",
                serde_json::json!({
                    "name": name,
                    "body": format!("echo {name}"),
                    "dependsOn": depends_on,
                }),
            )
            .unwrap();
        created["id"].as_i64().unwrap()
    }

    #[test]
    fn crud_flow() {
        let (db, _bus, registry) = setup();
        let created = registry
            .call(
                &db,
                DomainId::Command,
                "upsert",
                serde_json::json!({ "name": "echo hi", "body": "echo hi", "category": "脚本" }),
            )
            .unwrap();
        let id = created["id"].as_i64().unwrap();

        let list = registry.call(&db, DomainId::Command, "list", serde_json::json!({})).unwrap();
        assert_eq!(list["items"].as_array().unwrap().len(), 1);

        registry
            .call(&db, DomainId::Command, "delete", serde_json::json!({ "id": id }))
            .unwrap();
        let list = registry.call(&db, DomainId::Command, "list", serde_json::json!({})).unwrap();
        assert_eq!(list["items"].as_array().unwrap().len(), 0);
    }

    /// R4：拿不到不存在的命令，别的域也触达不到本域命令
    #[test]
    fn namespace_is_enforced() {
        let (db, _bus, registry) = setup();
        let missing = registry.call(&db, DomainId::Command, "nonexistent", serde_json::json!({}));
        assert!(matches!(missing, Err(KernelError::Module(_))));
        let no_domain = registry.call(&db, DomainId::App, "list", serde_json::json!({}));
        assert!(no_domain.is_err());
    }

    /// 参数替换语义（C-02 的执行端）
    #[test]
    fn substitute_params() {
        assert_eq!(
            substitute("echo ${a}-${b}", &serde_json::json!({ "a": "x", "b": "y" })),
            "echo x-y"
        );
        assert_eq!(substitute("echo ${a}", &serde_json::json!({})), "echo ${a}");
    }

    /// 管道模式运行 + finished 事件 + 落库
    #[test]
    fn run_echo_publishes_events() {
        let (db, bus, registry) = setup();
        let (tx, rx) = mpsc::channel::<(String, serde_json::Value)>();
        bus.subscribe_all(Box::new(move |topic, payload| {
            let _ = tx.send((topic.to_string(), payload.clone()));
        }));

        let id = create(&registry, &db, "echo", None);
        let r = registry
            .call(&db, DomainId::Command, "run", serde_json::json!({ "id": id }))
            .unwrap();
        assert!(r["runId"].as_i64().unwrap() > 0);

        let (mut started, mut finished, mut output) = (false, false, false);
        let mut lines: Vec<String> = Vec::new();
        for _ in 0..1500 {
            if let Ok((topic, payload)) = rx.recv_timeout(std::time::Duration::from_millis(10)) {
                match topic.as_str() {
                    "command.run.started" => started = true,
                    "command.run.output" => {
                        output = true;
                        lines.push(payload["line"].as_str().unwrap_or("").to_string());
                    }
                    "command.run.finished" => finished = true,
                    _ => {}
                }
            }
            if started && finished && output {
                break;
            }
        }
        assert!(started && finished && output, "run event flow incomplete");
        // 不只是"有 output 事件"：stdout 的内容必须真的到过事件流里
        assert!(
            !lines.is_empty() && lines.iter().any(|l| !l.trim().is_empty()),
            "输出内容为空，实际收到：{lines:?}"
        );

        let list = registry.call(&db, DomainId::Command, "list", serde_json::json!({})).unwrap();
        let runs = list["runs"].as_array().unwrap();
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0]["exit_code"].as_i64(), Some(0));
        assert_eq!(runs[0]["name"], "echo");
    }

    /// 管道输出：中文/非 UTF-8 字节不能截断输出；已产生的输出可被 run_output 补拉
    #[test]
    fn pipe_output_buffers_utf8_and_supports_late_fetch() {
        let (db, bus, registry) = setup();
        let (tx, rx) = mpsc::channel::<(String, serde_json::Value)>();
        bus.subscribe_all(Box::new(move |topic, payload| {
            let _ = tx.send((topic.to_string(), payload.clone()));
        }));
        let id = create(&registry, &db, "中文输出", None);
        #[cfg(windows)]
        let body = "Write-Output '你好，命令模块'";
        #[cfg(not(windows))]
        let body = "printf '你好，命令模块\\n'";
        registry
            .call(
                &db,
                DomainId::Command,
                "upsert",
                serde_json::json!({ "id": id, "name": "中文输出", "body": body }),
            )
            .unwrap();
        let r = registry
            .call(&db, DomainId::Command, "run", serde_json::json!({ "id": id, "pty": false }))
            .unwrap();
        let run_id = r["runId"].as_i64().unwrap();
        let mut lines: Vec<String> = Vec::new();
        let mut finished = false;
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while std::time::Instant::now() < deadline {
            if let Ok((topic, payload)) = rx.recv_timeout(std::time::Duration::from_millis(50)) {
                if topic == "command.run.output" && payload["runId"].as_i64() == Some(run_id) {
                    lines.push(payload["line"].as_str().unwrap_or("").to_string());
                }
                if topic == "command.run.finished" && payload["runId"].as_i64() == Some(run_id) {
                    finished = true;
                    break;
                }
            }
        }
        assert!(finished, "pipe run did not finish");
        assert!(
            lines.iter().any(|l| l.contains("你好，命令模块")),
            "中文输出不能丢：{lines:?}"
        );
        let buffered = registry
            .call(&db, DomainId::Command, "run_output", serde_json::json!({ "runId": run_id }))
            .unwrap();
        let got: Vec<String> = buffered["lines"]
            .as_array()
            .unwrap()
            .iter()
            .map(|l| l["line"].as_str().unwrap_or("").to_string())
            .collect();
        assert!(got.iter().any(|l| l.contains("你好，命令模块")), "补拉输出缺失：{got:?}");
    }

    /// M1.5 批量执行：传递依赖自动并入 + 拓扑序（依赖先行）
    #[test]
    fn batch_runs_in_topo_order() {
        let (db, bus, registry) = setup();
        let (tx, rx) = mpsc::channel::<serde_json::Value>();
        bus.subscribe_all(Box::new(move |topic, payload| {
            if topic == "command.run.finished" {
                tx.send(payload.clone()).unwrap();
            }
        }));

        let a = create(&registry, &db, "step-a", None);
        let b = create(&registry, &db, "step-b", Some(a)); // b 依赖 a
        let c = create(&registry, &db, "step-c", Some(b)); // c 依赖 b

        let r = registry
            .call(
                &db,
                DomainId::Command,
                "batch",
                serde_json::json!({ "ids": [c], "failFast": true }),
            )
            .unwrap();
        assert_eq!(r["order"].as_array().unwrap().len(), 3, "transitive deps merged");

        let mut finished_count = 0;
        for _ in 0..1500 {
            if let Ok(p) = rx.recv_timeout(std::time::Duration::from_millis(10)) {
                if p.get("exitCode").is_some() {
                    finished_count += 1;
                }
            }
            if finished_count == 3 {
                break;
            }
        }
        assert_eq!(finished_count, 3, "all chain steps must finish");

        let list = registry.call(&db, DomainId::Command, "list", serde_json::json!({})).unwrap();
        let runs = list["runs"].as_array().unwrap();
        assert_eq!(runs.len(), 3);
        // run id 递增即执行顺序：a → b → c
        let names: Vec<&str> = runs.iter().rev().map(|r| r["name"].as_str().unwrap()).collect();
        assert_eq!(names, vec!["step-a", "step-b", "step-c"]);
    }

    /// M1.5 成环 → 明确报错，不启动
    #[test]
    fn cycle_is_rejected() {
        let (db, _bus, registry) = setup();
        let x = create(&registry, &db, "x", None);
        let y = create(&registry, &db, "y", Some(x));
        registry
            .call(
                &db,
                DomainId::Command,
                "upsert",
                serde_json::json!({ "id": x, "name": "x", "body": "echo x", "dependsOn": y }),
            )
            .unwrap();
        let r = registry.call(&db, DomainId::Command, "batch", serde_json::json!({ "ids": [x, y] }));
        assert!(r.is_err(), "cycle must be rejected");
    }
    /// PTY 运行：ConPTY 会先发 DSR（CSI 6 n）询问光标位置，不回它 PowerShell 一个字节都不输出。
    /// 该用例锁定：应答 DSR 后能立刻看到输出；输出进事件流并落缓冲供晚订阅/重进补拉。
    #[test]
    fn pty_run_streams_output_and_buffers_for_late_subscribers() {
        let (db, bus, registry) = setup();
        let (tx, rx) = mpsc::channel::<(String, serde_json::Value)>();
        bus.subscribe_all(Box::new(move |topic, payload| {
            let _ = tx.send((topic.to_string(), payload.clone()));
        }));
        let id = create(&registry, &db, "pty-echo", None);
        #[cfg(windows)]
        let body = "Write-Host -ForegroundColor Red 'PTY-HELLO'";
        #[cfg(not(windows))]
        let body = "printf '\\033[31mPTY-HELLO\\033[0m\\n'";
        registry
            .call(
                &db,
                DomainId::Command,
                "upsert",
                serde_json::json!({ "id": id, "name": "pty-echo", "body": body }),
            )
            .unwrap();
        let r = registry
            .call(&db, DomainId::Command, "run", serde_json::json!({ "id": id, "pty": true }))
            .unwrap();
        let run_id = r["runId"].as_i64().unwrap();
        let mut lines: Vec<String> = Vec::new();
        let mut raw_live: Vec<u8> = Vec::new();
        let mut saw_hello = false;
        let mut finished = false;
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
        while std::time::Instant::now() < deadline {
            if let Ok((topic, payload)) = rx.recv_timeout(std::time::Duration::from_millis(50)) {
                if topic == "command.run.pty" && payload["runId"].as_i64() == Some(run_id) {
                    use base64::Engine as _;
                    if let Ok(b) = base64::engine::general_purpose::STANDARD
                        .decode(payload["data"].as_str().unwrap_or(""))
                    {
                        raw_live.extend_from_slice(&b);
                    }
                }
                if topic == "command.run.output" && payload["runId"].as_i64() == Some(run_id) {
                    let text = payload["line"].as_str().unwrap_or("").to_string();
                    if payload["replace"].as_bool() == Some(true) && !lines.is_empty() {
                        *lines.last_mut().unwrap() = text;
                    } else {
                        lines.push(text);
                    }
                    if lines.iter().any(|l| l.contains("PTY-HELLO")) {
                        saw_hello = true;
                        break;
                    }
                }
                if topic == "command.run.finished" && payload["runId"].as_i64() == Some(run_id) {
                    finished = true;
                    break;
                }
            }
        }
        assert!(saw_hello, "pty output missing: {lines:?}");
        assert!(
            String::from_utf8_lossy(&raw_live).contains("PTY-HELLO"),
            "实时 command.run.pty 事件缺少输出：{:?}",
            String::from_utf8_lossy(&raw_live)
        );
        // 交互会话默认 -NoExit 常驻：验证完主动 stop 收尾
        if !finished {
            let _ = registry.call(&db, DomainId::Command, "stop", serde_json::json!({ "runId": run_id }));
            let deadline2 = std::time::Instant::now() + std::time::Duration::from_secs(8);
            while std::time::Instant::now() < deadline2 {
                if let Ok((topic, payload)) = rx.recv_timeout(std::time::Duration::from_millis(50)) {
                    if topic == "command.run.finished" && payload["runId"].as_i64() == Some(run_id) {
                        finished = true;
                        break;
                    }
                }
            }
        }
        assert!(finished, "pty run did not finish after stop");

        // 晚订阅也能通过 run_output 补拉已产生的输出，并带出该次运行的模式
        let buffered = registry
            .call(&db, DomainId::Command, "run_output", serde_json::json!({ "runId": run_id }))
            .unwrap();
        assert_eq!(buffered["mode"], "pty", "重进会话时前端要靠 mode 恢复 xterm 视图");
        let got: Vec<String> = buffered["lines"]
            .as_array()
            .unwrap()
            .iter()
            .map(|l| l["line"].as_str().unwrap_or("").to_string())
            .collect();
        assert!(got.iter().any(|l| l.contains("PTY-HELLO")), "buffered output missing: {got:?}");

        // xterm 完整终端仿真依赖的原始字节流：pty_raw 快照必须保留 ANSI 彩色序列与未换行内容
        let raw = registry
            .call(&db, DomainId::Command, "pty_raw", serde_json::json!({ "runId": run_id }))
            .unwrap();
        use base64::Engine as _;
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(raw["data"].as_str().unwrap_or(""))
            .unwrap_or_default();
        let raw_text = String::from_utf8_lossy(&bytes);
        assert!(raw_text.contains("PTY-HELLO"), "pty_raw snapshot missing output: {raw_text:?}");
        assert!(
            raw_text.contains("\u{1b}["),
            "pty_raw 应保留 ANSI 控制序列（颜色/光标），不能被 strip：{raw_text:?}"
        );
        let end_seq = raw["endSeq"].as_u64().unwrap_or(0);
        assert!(end_seq > 0, "pty_raw snapshot seq 应从 1 递增：{}", raw);
    }

    /// PTY 交互：启动后的会话能接收输入，输入命令产生的输出要实时回到事件流
    /// （Windows ConPTY 专项：-NoExit 交互会话常驻，脚本语法也按 PowerShell 写）
    #[test]
    #[cfg(windows)]
    fn pty_input_reaches_shell_and_output_returns() {
        let (db, bus, registry) = setup();
        let (tx, rx) = mpsc::channel::<(String, serde_json::Value)>();
        bus.subscribe_all(Box::new(move |topic, payload| {
            let _ = tx.send((topic.to_string(), payload.clone()));
        }));
        let id = create(&registry, &db, "pty-input", None);
        registry
            .call(
                &db,
                DomainId::Command,
                "upsert",
                serde_json::json!({ "id": id, "name": "pty-input", "body": "Write-Output PTY-READY" }),
            )
            .unwrap();
        let r = registry
            .call(&db, DomainId::Command, "run", serde_json::json!({ "id": id, "pty": true }))
            .unwrap();
        let run_id = r["runId"].as_i64().unwrap();
        let mut seen: Vec<String> = Vec::new();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
        while std::time::Instant::now() < deadline {
            if let Ok((topic, payload)) = rx.recv_timeout(std::time::Duration::from_millis(50)) {
                if topic == "command.run.output" && payload["runId"].as_i64() == Some(run_id) {
                    seen.push(payload["line"].as_str().unwrap_or("").to_string());
                    if seen.iter().any(|l| l.contains("PTY-READY")) {
                        break;
                    }
                }
            }
        }
        assert!(seen.iter().any(|l| l.contains("PTY-READY")), "pty shell not ready: {seen:?}");
        let w = registry
            .call(
                &db,
                DomainId::Command,
                "pty_input",
                serde_json::json!({ "runId": run_id, "data": "Write-Output FROM-INPUT\r" }),
            )
            .unwrap();
        assert_eq!(w["written"], true, "pty_input not written: {w}");
        let mut got = false;
        let deadline2 = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while std::time::Instant::now() < deadline2 {
            if let Ok((topic, payload)) = rx.recv_timeout(std::time::Duration::from_millis(50)) {
                if topic == "command.run.output"
                    && payload["runId"].as_i64() == Some(run_id)
                    && payload["line"].as_str().unwrap_or("").contains("FROM-INPUT")
                {
                    got = true;
                    break;
                }
            }
        }
        let _ = registry.call(&db, DomainId::Command, "stop", serde_json::json!({ "runId": run_id }));
        assert!(got, "pty input produced no output");
    }

    /// 同一条命令允许并发多实例（如多个 claude）；停止只杀对应实例，全部停止互不影响
    #[test]
    fn multi_instance_and_stop_kills_cleanly() {
        let (db, bus, registry) = setup();
        let (tx, rx) = mpsc::channel::<(String, serde_json::Value)>();
        bus.subscribe_all(Box::new(move |topic, payload| {
            let _ = tx.send((topic.to_string(), payload.clone()));
        }));
        let id = create(&registry, &db, "sleeper", None);
        #[cfg(windows)]
        let body = "Start-Sleep -Seconds 30";
        #[cfg(not(windows))]
        let body = "sleep 30";
        registry
            .call(
                &db,
                DomainId::Command,
                "upsert",
                serde_json::json!({ "id": id, "name": "sleeper", "body": body }),
            )
            .unwrap();

        let r1 = registry
            .call(&db, DomainId::Command, "run", serde_json::json!({ "id": id, "pty": false }))
            .unwrap();
        let run1 = r1["runId"].as_i64().unwrap();
        let r2 = registry
            .call(&db, DomainId::Command, "run", serde_json::json!({ "id": id, "pty": false }))
            .unwrap();
        let run2 = r2["runId"].as_i64().unwrap();
        assert_ne!(run1, run2, "两次运行应得到独立 runId");

        let mut started_ids = HashSet::new();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while std::time::Instant::now() < deadline && started_ids.len() < 2 {
            if let Ok((topic, payload)) = rx.recv_timeout(std::time::Duration::from_millis(50)) {
                if topic == "command.run.started" {
                    if let Some(rid) = payload["runId"].as_i64() {
                        started_ids.insert(rid);
                    }
                }
            }
        }
        assert!(started_ids.contains(&run1) && started_ids.contains(&run2), "两个实例都应启动：{started_ids:?}");

        // 只停第一个，第二个仍在跑
        let stop = registry
            .call(&db, DomainId::Command, "stop", serde_json::json!({ "runId": run1 }))
            .unwrap();
        assert_eq!(stop["stopped"], true, "{stop}");
        let mut finished1 = false;
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(8);
        while std::time::Instant::now() < deadline {
            if let Ok((topic, payload)) = rx.recv_timeout(std::time::Duration::from_millis(50)) {
                if topic == "command.run.finished" && payload["runId"].as_i64() == Some(run1) {
                    finished1 = true;
                    break;
                }
            }
        }
        assert!(finished1, "stop 后 wait 线程没有收尾（可能死锁或进程未退出）");
        let second_stop = registry
            .call(&db, DomainId::Command, "stop", serde_json::json!({ "runId": run2 }))
            .unwrap();
        assert_eq!(second_stop["stopped"], true, "第二个实例不应被第一个的 stop 误杀：{second_stop}");

        // stop_all 能一次清空剩余实例
        let r3 = registry
            .call(&db, DomainId::Command, "run", serde_json::json!({ "id": id, "pty": false }))
            .unwrap();
        let run3 = r3["runId"].as_i64().unwrap();
        let stopped = registry.call(&db, DomainId::Command, "stop_all", serde_json::json!({})).unwrap();
        assert!(stopped["stopped"].as_u64().unwrap() >= 1, "stop_all 应停止至少一个实例：{stopped}");
        let _ = run3;
    }

    /// 上次退出遗留的运行（有 pid、未收尾、非本会话活跃）能被列出并手动停止
    #[test]
    fn orphan_runs_can_be_listed_and_stopped() {
        let (db, _bus, registry) = setup();
        let id = create(&registry, &db, "claude", None);
        db.with_conn(|conn| {
            conn.execute(
                "INSERT INTO cmd_runs (item_id, started_at, finished_at, exit_code, pid, mode)
                 VALUES (?1, 1000, NULL, NULL, 424242, 'pty')",
                rusqlite::params![id],
            )
            .map_err(|e| KernelError::Db(e.to_string()))
        })
        .unwrap();
        let run_row = db
            .with_conn(|conn| {
                conn.query_row("SELECT id FROM cmd_runs WHERE item_id=?1", [id], |r| r.get::<_, i64>(0))
                    .map_err(|e| KernelError::Db(e.to_string()))
            })
            .unwrap();

        let list = registry.call(&db, DomainId::Command, "orphan_runs", serde_json::json!({})).unwrap();
        let items = list["items"].as_array().unwrap();
        assert_eq!(items.len(), 1, "应列出遗留运行：{list}");
        assert_eq!(items[0]["id"].as_i64(), Some(run_row));
        assert_eq!(items[0]["name"], "claude");
        assert_eq!(items[0]["mode"], "pty");

        let stopped = registry
            .call(&db, DomainId::Command, "stop_orphan", serde_json::json!({ "runId": run_row }))
            .unwrap();
        assert_eq!(stopped["stopped"], true, "{stopped}");
        let after = registry.call(&db, DomainId::Command, "orphan_runs", serde_json::json!({})).unwrap();
        assert!(after["items"].as_array().unwrap().is_empty(), "停止后不应再列出：{after}");
    }
}
