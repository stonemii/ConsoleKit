//! ConsoleKit 桌面壳 —— Rust 侧组合根（方案 §2 / R3）。
//! 全仓库唯一同时知道三个模块存在的地方；模块以 feature 开关装配，
//! `--no-default-features` 即"拔掉全部模块"，壳仍应编译并启动（R8）。

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;

use tauri::WebviewUrl;
use tauri_plugin_global_shortcut::GlobalShortcutExt;

use ck_kernel::{
    ConfigStore, DomainId, DomainModule, DomainStats, EventBus, KernelDb, ModuleRegistry,
    PaletteItem,
};
use parking_lot::RwLock;
use tauri::{Emitter, Manager};

/// 壳的全局状态：kernel 句柄 + 注册表。模块共享的就是这些句柄，互不持有彼此。
pub struct AppState {
    pub db: Arc<KernelDb>,
    pub bus: Arc<EventBus>,
    pub config: Arc<ConfigStore>,
    pub registry: Arc<RwLock<ModuleRegistry>>,
}

/// nxm:// 深链待处理队列。
///
/// Windows/Linux 上点网页「Mod Manager Download」会由系统启动新实例并把链接当参数传进来：
/// 单实例插件会把参数转给已运行实例的 deep-link 插件，但前端可能还没挂监听（冷启动）、
/// 或者当前不在 MOD 页面。链接先存这里，前端挂载后调 `shell_deep_link_take` 取走。
#[derive(Default)]
struct NxmPending(parking_lot::Mutex<Vec<String>>);

/// 钉图窗口承载的图片数据：窗口 label → PNG dataUrl。
/// 不把几 MB 的 dataUrl 塞进 URL query，钉图页按自身窗口 label 取图。
#[derive(Default)]
struct PinImages(parking_lot::Mutex<HashMap<String, String>>);

/// 全屏选区覆盖层承载的小元数据（窗口边界、几何、临时冻结帧路径），不含图片本体
#[derive(Default)]
struct OverlayImages(parking_lot::Mutex<HashMap<String, serde_json::Value>>);

// 冻结帧不再经 IPC 回传：几 MB base64 的 invoke 响应要靠 eval 注入，Windows 上大 payload
// 不可靠且会卡住覆盖层。改为写临时 PNG → Tauri asset 协议流式读取（canvas 带 CORS 头不污染）。

/// 覆盖层是否已正常结束；异常关闭时由窗口销毁事件补发取消通知，防主窗卡住
#[derive(Default)]
struct OverlayFinished(parking_lot::Mutex<HashMap<String, bool>>);

/// 覆盖层页面是否已加载完冻结帧并请求显示；未就绪超时会兜底关闭
#[derive(Default)]
struct OverlayReady(parking_lot::Mutex<HashMap<String, bool>>);

/// 冻结帧临时目录（每个会话一张 `<sessionId>.png`，覆盖层关闭即删）
fn shots_dir() -> std::path::PathBuf {
    let dir = std::env::temp_dir().join("consolekit-shots");
    let _ = std::fs::create_dir_all(&dir);
    dir
}

/// 截图链路轻量诊断日志（%TEMP%/consolekit-shots/debug.log）。
/// Windows 发布版是 windows 子系统没有控制台，出问题时这份日志是唯一现场。
fn shot_log(msg: &str) {
    use std::io::Write;
    let path = shots_dir().join("debug.log");
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
        let ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0);
        let _ = writeln!(f, "[{ms}] {msg}");
    }
}

/// 清理某个覆盖层的壳层状态及临时冻结帧文件
fn purge_overlay_state(app: &tauri::AppHandle, label: &str) {
    if let Some(images) = app.try_state::<OverlayImages>() {
        if let Some(v) = images.0.lock().remove(label) {
            if let Some(p) = v.get("imagePath").and_then(serde_json::Value::as_str) {
                let _ = std::fs::remove_file(p);
            }
        }
    }
    if let Some(finished) = app.try_state::<OverlayFinished>() {
        finished.0.lock().remove(label);
    }
    if let Some(ready) = app.try_state::<OverlayReady>() {
        ready.0.lock().remove(label);
    }
}

/// 关闭现存覆盖层窗口（`except` 用于跳过调用方自己）；绝不触碰主窗
fn close_overlay_windows(app: &tauri::AppHandle, except: Option<&str>) {
    let labels: Vec<String> = app
        .webview_windows()
        .keys()
        .filter(|l| l.starts_with("shot_overlay_"))
        .filter(|l| Some(l.as_str()) != except)
        .cloned()
        .collect();
    for label in labels {
        if let Some(finished) = app.try_state::<OverlayFinished>() {
            finished.0.lock().insert(label.clone(), true);
        }
        if let Some(win) = app.get_webview_window(&label) {
            let _ = win.close();
        }
    }
}

/// 记录一条 nxm 链接并通知前端「来活了」；真正读取走 `shell_deep_link_take`（原子取走，防重复）
fn queue_nxm(app: &tauri::AppHandle, url: &str) {
    if !url.starts_with("nxm://") {
        return;
    }
    if let Some(st) = app.try_state::<NxmPending>() {
        let mut q = st.0.lock();
        if !q.iter().any(|u| u == url) {
            q.push(url.to_string());
        }
    }
    let _ = app.emit("nxm:open", url.to_string());
}

/// 组合根：模块在 db/bus 就绪后构造（命令域需要句柄做真实 IO）。
fn build_registry(
    db: Arc<KernelDb>,
    bus: Arc<EventBus>,
    config: Arc<ConfigStore>,
    data_dir: &Path,
) -> ModuleRegistry {
    let mut registry = ModuleRegistry::new();

    // ---- 拔掉任一 register，其余域完整可用（测试见 ck-kernel/tests）----
    #[cfg(feature = "mod-app")]
    {
        let icons_dir = data_dir.join("icons");
        registry.register(Arc::new(ck_mod_app::AppModule::new(
            db.clone(),
            bus.clone(),
            icons_dir,
        )) as Arc<dyn DomainModule>);
    }
    #[cfg(feature = "mod-skill")]
    {
        let skill_data = data_dir.join("skill");
        registry.register(Arc::new(ck_mod_skill::SkillModule::new(
            db.clone(),
            bus.clone(),
            skill_data,
        )) as Arc<dyn DomainModule>);
    }
    #[cfg(feature = "mod-command")]
    registry.register(Arc::new(ck_mod_command::CommandModule::new(
        db.clone(),
        bus.clone(),
    )) as Arc<dyn DomainModule>);
    #[cfg(feature = "mod-clippings")]
    {
        registry.register(Arc::new(ck_mod_clippings::ClippingsModule::new(
            db.clone(),
            bus.clone(),
            config.clone(),
            data_dir.to_path_buf(),
        )) as Arc<dyn DomainModule>);
    }
    #[cfg(feature = "mods")]
    {
        registry.register(Arc::new(ck_mod_mods::ModsModule::new(
            db.clone(),
            bus.clone(),
            data_dir.join("modmanager"),
        )) as Arc<dyn DomainModule>);
    }
    #[cfg(feature = "notes")]
    {
        registry.register(Arc::new(ck_mod_notes::NotesModule::new(
            db.clone(),
            bus.clone(),
        )) as Arc<dyn DomainModule>);
    }
    #[cfg(feature = "mod-bookmark")]
    {
        let bm_data = data_dir.join("bookmark");
        registry.register(Arc::new(ck_mod_bookmark::BookmarkModule::new(
            db.clone(),
            bus.clone(),
            config.clone(),
            bm_data,
        )) as Arc<dyn DomainModule>);
    }
    #[cfg(feature = "mod-screenshot")]
    {
        registry.register(Arc::new(ck_mod_screenshot::ScreenshotModule::new(
            db.clone(),
            bus.clone(),
            data_dir.join("screenshots"),
        )) as Arc<dyn DomainModule>);
    }

    registry
}

/// 壳级 domain 字符串解析：与 DomainId::ALL 同源，新增域时不会漏掉调度入口。
fn parse_domain(domain: &str) -> Result<DomainId, String> {
    DomainId::ALL
        .iter()
        .find(|d| d.as_str() == domain)
        .copied()
        .ok_or_else(|| format!("unknown domain: {domain}"))
}

/// 统一调度入口（R4）：前端永远调这一个命令，壳按 domain + command 路由到对应模块。
/// 模块命令不可能被别的命名空间触达——调度作用域被 registry 限定。
///
/// 在阻塞线程池里执行：域命令里有网络下载（NXM / GitHub 前置框架 / 剪藏同步）、
/// 解压、部署等长耗时操作，如果留在主线程会冻结窗口事件循环（下载时窗口未响应，
/// 进度事件也无法流到前端）。
#[tauri::command]
async fn domain_call(
    state: tauri::State<'_, AppState>,
    domain: String,
    command: String,
    args: serde_json::Value,
) -> Result<serde_json::Value, String> {
    let id = parse_domain(&domain)?;
    let db = state.db.clone();
    let registry = state.registry.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let registry = registry.read();
        registry
            .call(&db, id, &command, args)
            .map_err(|e| format!("{}__{} failed: {e}", domain, command))
    })
    .await
    .map_err(|e| format!("domain_call task failed: {e}"))?
}

#[tauri::command]
fn domain_stats(state: tauri::State<AppState>, domain: String) -> Result<DomainStats, String> {
    let registry = state.registry.read();
    let id = parse_domain(&domain)?;
    let found = registry
        .ids()
        .into_iter()
        .zip(registry.stats_all(&state.db))
        .find(|(i, _)| *i == id)
        .map(|(_, s)| s.1);
    found.ok_or_else(|| format!("domain \"{domain}\" not registered"))
}

#[tauri::command]
fn domain_palette(
    state: tauri::State<AppState>,
    query: String,
) -> Vec<(String, Vec<PaletteItem>)> {
    let registry = state.registry.read();
    registry
        .palette_all(&query)
        .into_iter()
        .map(|(id, items)| (id.as_str().to_string(), items))
        .collect()
}

/// 壳级设置读写（G-01：壳拥有自己的配置键空间，R6）
#[tauri::command]
fn shell_config_get(
    state: tauri::State<AppState>,
    key: String,
) -> Result<Option<serde_json::Value>, String> {
    Ok(state.config.get_shell(&key))
}

#[tauri::command]
fn shell_config_set(
    state: tauri::State<AppState>,
    key: String,
    value: serde_json::Value,
) -> Result<(), String> {
    state
        .config
        .set_for_shell(&key, value)
        .map_err(|e| e.to_string())?;
    state.config.save().map_err(|e| e.to_string())
}

/// 数据目录定位（设置页 / 数据与备份）
#[tauri::command]
fn shell_info(state: tauri::State<AppState>) -> Result<serde_json::Value, String> {
    let dir = state
        .config
        .path()
        .parent()
        .map(|p| p.to_string_lossy().to_string())
        .unwrap_or_default();
    Ok(serde_json::json!({
        "dataDir": dir,
        "version": env!("CARGO_PKG_VERSION"),
        "platform": std::env::consts::OS,
        "bootMs": BOOT_T0.get().map(|t| t.elapsed().as_millis() as u64),
    }))
}

/// 系统文件选择器（技能导入向导用；Rust 侧调用，无需前端 capability）
#[tauri::command]
fn shell_pick_file(
    app: tauri::AppHandle,
    title: String,
    ext: String,
) -> Result<Option<String>, String> {
    use tauri_plugin_dialog::DialogExt;
    let exts: Vec<&str> = ext.split(',').map(|e| e.trim()).filter(|e| !e.is_empty()).collect();
    let picked = app
        .dialog()
        .file()
        .add_filter(&title, &exts)
        .blocking_pick_file();
    Ok(picked.map(|f| f.to_string()))
}

/// 多选文件（批量安装 MOD 用）：一次挑多个压缩包
#[tauri::command]
fn shell_pick_files(
    app: tauri::AppHandle,
    title: String,
    ext: String,
) -> Result<Vec<String>, String> {
    use tauri_plugin_dialog::DialogExt;
    let exts: Vec<&str> = ext.split(',').map(|e| e.trim()).filter(|e| !e.is_empty()).collect();
    let picked = app
        .dialog()
        .file()
        .add_filter(&title, &exts)
        .blocking_pick_files();
    Ok(picked
        .unwrap_or_default()
        .into_iter()
        .map(|f| f.to_string())
        .collect())
}

/// 用系统默认程序打开链接（书签卡片点击；只放行 http/https）
#[tauri::command]
fn shell_open_url(url: String) -> Result<(), String> {
    if !(url.starts_with("http://") || url.starts_with("https://")) {
        return Err("只允许 http/https 链接".into());
    }
    // 各平台分支用 #[cfg] 区分而不是 cfg!()：Windows 的 std::os::windows / windows crate
    // 在 macOS 上不存在，写在运行期 if 里仍会被编译，会让 macOS 构建失败。
    #[cfg(target_os = "macos")]
    {
        std::process::Command::new("open").arg(&url).spawn().map_err(|e| e.to_string())?;
    }
    #[cfg(windows)]
    {
        // 走 ShellExecuteW 直接交给默认浏览器：不经过命令解释器，避免先闪出一个
        // 命令行窗口（书签 / 剪藏点击链接弹命令窗口的根因），也少一次进程启动。
        use std::ffi::OsStr;
        use std::os::windows::ffi::OsStrExt;
        use windows::core::PCWSTR;
        use windows::Win32::UI::Shell::ShellExecuteW;
        use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
        fn to_wide(s: &str) -> Vec<u16> {
            OsStr::new(s).encode_wide().chain(std::iter::once(0)).collect()
        }
        let op = to_wide("open");
        let file = to_wide(&url);
        let res = unsafe {
            ShellExecuteW(
                None,
                PCWSTR::from_raw(op.as_ptr()),
                PCWSTR::from_raw(file.as_ptr()),
                PCWSTR::null(),
                PCWSTR::null(),
                SW_SHOWNORMAL,
            )
        };
        if (res.0 as usize) <= 32 {
            return Err(format!("打开链接失败（ShellExecuteW {}）", res.0 as usize));
        }
    }
    #[cfg(all(not(windows), not(target_os = "macos")))]
    {
        std::process::Command::new("xdg-open").arg(&url).spawn().map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// 取走待处理的 nxm 深链（前端挂载后调用一次；事件只是「来活了」的信号）
#[tauri::command]
fn shell_deep_link_take(state: tauri::State<NxmPending>) -> Vec<String> {
    let mut q = state.0.lock();
    std::mem::take(&mut *q)
}

/// 归一化可执行文件路径用于和注册表命令比对（去引号、斜杠统一、忽略大小写）
#[cfg(any(windows, target_os = "linux"))]
fn norm_exe_path(s: &str) -> String {
    s.replace('"', "").replace('/', "\\").to_lowercase()
}

/// 检查 nxm:// 协议是否指向当前 ConsoleKit。
/// Windows 读 HKCU/Software/Classes/nxm/shell/open/command（deep-link 插件的 register_all 写这里）；
/// macOS 只能靠 .app 的 Info.plist 声明且装在 /Applications；Linux 查 xdg-mime。
fn nxm_handler_status() -> serde_json::Value {
    let exe = std::env::current_exe()
        .map(|p| p.to_string_lossy().to_string())
        .unwrap_or_default();

    #[cfg(windows)]
    let (platform, handler, registered, matches) = {
        use winreg::enums::HKEY_CURRENT_USER;
        use winreg::RegKey;
        let hkcu = RegKey::predef(HKEY_CURRENT_USER);
        let handler = hkcu
            .open_subkey(r"Software\Classes\nxm\shell\open\command")
            .and_then(|k| k.get_value::<String, _>(""))
            .unwrap_or_default();
        let registered = !handler.is_empty();
        let matches = registered
            && !exe.is_empty()
            && norm_exe_path(&handler).contains(&norm_exe_path(&exe));
        ("windows", handler, registered, matches)
    };

    #[cfg(target_os = "macos")]
    let (platform, handler, registered, matches) = {
        let app = std::env::current_exe()
            .ok()
            .and_then(|p| {
                p.to_string_lossy()
                    .rsplit_once(".app/")
                    .map(|(a, _)| format!("{a}.app"))
            })
            .unwrap_or_default();
        let plist = std::path::Path::new(&app)
            .join("Contents/Info.plist");
        let declared = std::fs::read_to_string(plist)
            .map(|s| s.contains("<string>nxm</string>"))
            .unwrap_or(false);
        let in_apps = app.starts_with("/Applications/");
        ("macos", app, declared, declared && in_apps)
    };

    #[cfg(target_os = "linux")]
    let (platform, handler, registered, matches) = {
        let handler = std::process::Command::new("xdg-mime")
            .args(["query", "default", "x-scheme-handler/nxm"])
            .output()
            .ok()
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
            .unwrap_or_default();
        let registered = !handler.is_empty();
        let exe_stem = std::path::Path::new(&exe)
            .file_stem()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_default();
        let matches = registered
            && !exe_stem.is_empty()
            && norm_exe_path(&handler).contains(&norm_exe_path(&exe_stem));
        ("linux", handler, registered, matches)
    };

    let advice = if matches {
        "nxm:// 已指向当前 ConsoleKit。若点「Mod Manager Download」仍无反应，请重启浏览器（Edge/Chrome 会缓存协议选择）；Firefox 需在「设置 → 文件和应用」单独确认 nxm。"
    } else if platform == "macos" {
        "macOS 不支持运行时注册协议：请用 Release 的 universal.dmg 把 ConsoleKit 装进 /Applications，再重启浏览器。"
    } else {
        "nxm:// 尚未指向当前 ConsoleKit。点「重新注册 nxm://」后重启浏览器；Firefox 还需在「设置 → 文件和应用」把 nxm 设为 ConsoleKit。"
    };
    serde_json::json!({
        "platform": platform,
        "registered": registered,
        "matches": matches,
        "handler": handler,
        "currentExe": exe,
        "advice": advice,
    })
}

/// 前端「MOD 设置 → N 网下载协议」自检
#[tauri::command]
fn shell_deep_link_status() -> serde_json::Value {
    nxm_handler_status()
}

/// 一键把当前 exe 重新注册为 nxm:// 处理器（便携版换目录后也靠它刷新）
#[tauri::command]
fn shell_deep_link_register(app: tauri::AppHandle) -> serde_json::Value {
    #[cfg(any(windows, target_os = "linux"))]
    {
        use tauri_plugin_deep_link::DeepLinkExt;
        if let Err(e) = app.deep_link().register_all() {
            let mut v = nxm_handler_status();
            if let Some(o) = v.as_object_mut() {
                o.insert("ok".into(), serde_json::json!(false));
                o.insert("error".into(), serde_json::json!(format!("注册失败：{e}")));
            }
            return v;
        }
        let mut v = nxm_handler_status();
        let ok = v.get("matches").and_then(|x| x.as_bool()).unwrap_or(false);
        if let Some(o) = v.as_object_mut() {
            o.insert("ok".into(), serde_json::json!(ok));
        }
        v
    }
    #[cfg(target_os = "macos")]
    {
        let _ = app;
        let mut v = nxm_handler_status();
        if let Some(o) = v.as_object_mut() {
            o.insert("ok".into(), serde_json::json!(false));
            o.insert(
                "error".into(),
                serde_json::json!("macOS 不支持运行时注册协议"),
            );
        }
        v
    }
}

/// 保存 PNG 到用户选定路径（截图标注导出用）
#[tauri::command]
fn shell_save_png(
    app: tauri::AppHandle,
    title: String,
    ext: String,
    default_name: String,
    data_url: String,
) -> Result<Option<String>, String> {
    use base64::Engine;
    use tauri_plugin_dialog::DialogExt;
    let b64 = match data_url.split_once(',') {
        Some((head, rest)) if head.starts_with("data:image/") => rest,
        _ => data_url.as_str(),
    };
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(b64.trim())
        .map_err(|e| format!("PNG 解码失败: {e}"))?;
    let exts: Vec<&str> = ext.split(',').map(|e| e.trim()).filter(|e| !e.is_empty()).collect();
    let picked = app
        .dialog()
        .file()
        .set_title(&title)
        .set_file_name(&default_name)
        .add_filter(&title, &exts)
        .blocking_save_file();
    match picked {
        Some(path) => {
            let p = path.to_string();
            std::fs::write(&p, bytes).map_err(|e| e.to_string())?;
            Ok(Some(p))
        }
        None => Ok(None),
    }
}

/// 钉图：弹出置顶无边框浮窗显示一张 PNG，可同时钉多张。
/// 图片按窗口 label 存在 PinImages 里，URL 不带大体积 dataUrl。
///
/// 必须是 async：同步命令跑在 WebView2 的 IPC 回调栈里，在回调中创建新的 WebView2 窗口
/// 在 Windows 上会重入，导致新窗口黑屏/不渲染。async 让 build() 落到工作线程再投递主线程。
#[tauri::command]
async fn shell_pin_show(
    app: tauri::AppHandle,
    title: String,
    data_url: String,
    width: Option<u32>,
    height: Option<u32>,
) -> Result<String, String> {
    let label = format!("pin_{:x}", std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos() as u64);
    if let Some(pins) = app.try_state::<PinImages>() {
        pins.0.lock().insert(label.clone(), data_url);
    }
    let w = width.unwrap_or(520).clamp(160, 1600);
    let h = height.unwrap_or(420).clamp(120, 1200);
    tauri::WebviewWindowBuilder::new(
        &app,
        &label,
        WebviewUrl::App("index.html#/screenshot/pin".into()),
    )
    .title(if title.trim().is_empty() { "钉图".into() } else { title })
    .inner_size(w as f64, h as f64)
    .min_inner_size(160.0, 120.0)
    .decorations(false)
    .transparent(true)
    .always_on_top(true)
    .skip_taskbar(true)
    .resizable(true)
    .center()
    .build()
    .map_err(|e| {
        if let Some(pins) = app.try_state::<PinImages>() {
            pins.0.lock().remove(&label);
        }
        format!("创建钉图窗口失败: {e}")
    })?;
    Ok(label)
}

/// 钉图页按当前窗口 label 取自己的图片
#[tauri::command]
fn shell_pin_get(window: tauri::Window, pins: tauri::State<PinImages>) -> Option<String> {
    pins.0.lock().get(window.label()).cloned()
}

/// 钉图窗口关闭时释放内存里的图片
#[tauri::command]
fn shell_pin_release(window: tauri::Window, pins: tauri::State<PinImages>) {
    pins.0.lock().remove(window.label());
}

/// macOS：把覆盖层窗口抬到菜单栏(24)/Dock(20) 之上，并固定到当前空间
#[cfg(target_os = "macos")]
unsafe fn macos_raise_overlay_level(window: &tauri::WebviewWindow) {
    use objc2::msg_send;
    use objc2::runtime::AnyObject;
    if let Ok(ptr) = window.ns_window() {
        let ns_window = ptr as *mut AnyObject;
        // NSScreenSaverWindowLevel = 1000
        let _: () = msg_send![ns_window, setLevel: 1000isize];
        // CanJoinAllSpaces(1) | Stationary(16) | FullScreenAuxiliary(256)
        let _: () = msg_send![ns_window, setCollectionBehavior: 1usize | 16usize | 256usize];
    }
}

/// macOS：激活本应用并让覆盖层成为 key window，否则全局热键唤起时收不到 Esc 等键盘事件
#[cfg(target_os = "macos")]
unsafe fn macos_activate_overlay(window: &tauri::WebviewWindow) {
    use objc2::msg_send;
    use objc2::runtime::AnyObject;
    let app: *mut AnyObject = msg_send![objc2::class!(NSApplication), sharedApplication];
    let _: () = msg_send![app, activateIgnoringOtherApps: true];
    if let Ok(ptr) = window.ns_window() {
        let ns_window = ptr as *mut AnyObject;
        let _: () = msg_send![ns_window, makeKeyAndOrderFront: std::ptr::null::<AnyObject>()];
    }
}

/// 一次性启动截图：后台线程抓冻结帧 → 写临时 PNG（asset 协议给覆盖层）→ 建全屏覆盖层。
///
/// 两个 Windows 关键点：
/// 1. 本命令必须是 async（跑在 tokio 工作线程），绝不能把 `WebviewWindowBuilder::build()`
///    执行在 WebView2 的 IPC 回调栈里——在 WebMessageReceived 回调中同步创建新的 WebView2
///    控制器会重入，窗口能建出来但 WebView2 不初始化，表现为整屏黑屏且 Esc 无响应；
/// 2. 冻结帧不经 IPC 回传（几 MB base64 的 invoke 响应靠 eval 注入，Windows 上不可靠），
///    落临时文件后由覆盖层通过 Tauri asset 协议流式读取，同时给 canvas 留 CORS 头。
#[tauri::command]
async fn shell_capture_start(app: tauri::AppHandle) -> Result<serde_json::Value, String> {
    let t0 = std::time::Instant::now();
    shot_log("capture_start: begin");
    let session_id = format!(
        "{:x}{:x}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos() as u64,
        std::process::id()
    );
    // 壳层直接抓帧写临时 PNG，避免几 MB base64 经 IPC/eval 回传拖慢启动
    let prepared = {
        let state = app.state::<AppState>();
        let reg = state.registry.read();
        reg.call(
            &state.db,
            DomainId::Screenshot,
            "prepare_frame",
            serde_json::json!({
                "outDir": shots_dir().to_string_lossy(),
                "sessionId": session_id,
            }),
        )
        .map_err(|e| format!("抓取冻结帧失败: {e}"))?
    };
    let t_grab = t0.elapsed().as_millis();
    let image_path_str = prepared
        .get("imagePath")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| "截图准备结果缺少 imagePath".to_string())?
        .to_string();
    // asset 协议配置里 scope 为空，只放行本会话这一张临时文件（最小权限）
    if let Err(e) = app.asset_protocol_scope().allow_file(Path::new(&image_path_str)) {
        shot_log(&format!("capture_start: allow_file failed: {e}"));
    }
    let geometry = prepared.get("geometry").cloned().unwrap_or(serde_json::json!({}));
    let windows = prepared.get("windows").cloned().unwrap_or(serde_json::json!([]));
    let timings = prepared.get("timings").cloned().unwrap_or(serde_json::json!({}));

    let label = format!("shot_overlay_{:x}", std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos() as u64);
    app.state::<OverlayImages>().0.lock().insert(
        label.clone(),
        serde_json::json!({
            "sessionId": session_id,
            "imagePath": image_path_str,
            "windows": windows,
            "geometry": geometry,
        }),
    );
    app.state::<OverlayFinished>().0.lock().insert(label.clone(), false);
    app.state::<OverlayReady>().0.lock().insert(label.clone(), false);

    if let Err(e) = create_overlay_window(&app, &label, &session_id, &geometry) {
        purge_overlay_state(&app, &label);
        restore_main_window(&app);
        shot_log(&format!("capture_start: create overlay failed: {e}"));
        return Err(e);
    }
    shot_log(&format!(
        "capture_start: overlay created label={label} in {}ms (grab_total {}ms, timings {})",
        t0.elapsed().as_millis(),
        t_grab,
        timings
    ));
    Ok(serde_json::json!({ "sessionId": session_id, "label": label }))
}

/// Snipaste 式冻结画面覆盖层：在目标显示器上创建铺满整屏的不透明置顶无边框窗。
///
/// 覆盖层内直接铺「冻结帧截图」，暗化遮罩画在冻结帧之上，因此不依赖 OS 窗口透明合成。
/// Windows：可见创建 + 物理几何精确对齐 + 强制前台激活；
/// macOS：隐藏创建，等页面铺好冻结帧后由 `shell_overlay_ready` 显示。
fn create_overlay_window(
    app: &tauri::AppHandle,
    label: &str,
    session_id: &str,
    geometry: &serde_json::Value,
) -> Result<(), String> {
    let g = |key: &str| geometry.get(key).and_then(serde_json::Value::as_f64).unwrap_or(0.0);
    let frame_w = g("frameWidth").max(1.0);
    let frame_h = g("frameHeight").max(1.0);
    let mon_x = g("monitorX");
    let mon_y = g("monitorY");
    let mon_w = if g("monitorWidth") > 0.0 { g("monitorWidth") } else { frame_w };
    let mon_h = if g("monitorHeight") > 0.0 { g("monitorHeight") } else { frame_h };
    let display_w = if g("displayWidth") > 0.0 { g("displayWidth") } else { mon_w };
    let display_h = if g("displayHeight") > 0.0 { g("displayHeight") } else { mon_h };
    shot_log(&format!(
        "create_overlay_window: {label} frame={frame_w:.0}x{frame_h:.0} at ({mon_x:.0},{mon_y:.0}) display={display_w:.0}x{display_h:.0}"
    ));

    // Windows 直接可见创建；macOS 隐藏创建等 ready，避免黑屏闪帧。
    #[cfg(windows)]
    let visible = true;
    #[cfg(not(windows))]
    let visible = false;

    #[allow(unused_mut)] // 仅 Windows 分支需要再设 background_color 与物理几何
    let mut builder = tauri::WebviewWindowBuilder::new(
        app,
        label,
        WebviewUrl::App(format!("index.html#/screenshot/overlay?session={session_id}").into()),
    )
    .title("截图")
    .inner_size(display_w, display_h)
    .position(0.0, 0.0)
    .min_inner_size(1.0, 1.0)
    .decorations(false)
    .shadow(false)
    .always_on_top(true)
    .skip_taskbar(true)
    .resizable(false)
    .focused(true)
    .visible(visible);
    #[cfg(windows)]
    {
        // builder 的 position/inner_size 只接受逻辑 f64；先按 xcap 的 DPI 缩放给近似落位，
        // build 后再用 PhysicalPosition/PhysicalSize 精确对齐物理像素。
        let scale = g("scaleX").max(0.1);
        builder = builder
            .background_color(tauri::window::Color(24, 24, 28, 255))
            .inner_size(display_w, display_h)
            .position(mon_x / scale, mon_y / scale);
    }
    let win = builder
        .build()
        .map_err(|e| format!("创建截图覆盖层窗口失败: {e}"))?;

    // 按虚拟桌面联合几何精确铺满所有显示器：Windows 用物理像素，macOS 用逻辑点。
    // 多屏时窗口可能跨越不同 DPI 的显示器：先落位再设尺寸，避免移动过程中触发
    // WM_DPICHANGED 建议矩形把刚刚设好的联合尺寸改回单屏大小。
    #[cfg(windows)]
    {
        use tauri::{PhysicalPosition, PhysicalSize};
        let _ = (mon_w, mon_h);
        win.set_position(PhysicalPosition::new(mon_x.round() as i32, mon_y.round() as i32))
            .map_err(|e| format!("设置覆盖层位置失败: {e}"))?;
        win.set_size(PhysicalSize::new(frame_w.round() as u32, frame_h.round() as u32))
            .map_err(|e| format!("设置覆盖层尺寸失败: {e}"))?;
    }
    #[cfg(not(windows))]
    {
        use tauri::{LogicalPosition, LogicalSize};
        let _ = (frame_w, frame_h, display_w, display_h);
        win.set_size(LogicalSize::new(mon_w, mon_h))
            .map_err(|e| format!("设置覆盖层尺寸失败: {e}"))?;
        win.set_position(LogicalPosition::new(mon_x, mon_y))
            .map_err(|e| format!("设置覆盖层位置失败: {e}"))?;
    }

    #[cfg(target_os = "macos")]
    unsafe {
        macos_raise_overlay_level(&win);
    }

    // Windows：显式显示 + 绕过前台锁强制激活，确保 WebView2 渲染首帧并接收键盘。
    #[cfg(windows)]
    {
        let _ = win.show();
        let _ = win.as_ref().show();
        force_foreground_window(&win);
        let _ = win.set_focus();
        focus_overlay_webview(app, label);
    }

    // macOS 覆盖层存在期间注册全局 Esc 兜底；Windows 走低级键盘钩子（见 install_escape_hook），
    // 不依赖 WebView2 焦点，也不怕 RegisterHotKey 被占用。
    #[cfg(not(windows))]
    let _ = app.global_shortcut().register("Escape");

    // 兜底分两级：3 秒未 ready 时强制显示并聚焦（IPC 丢失也能看到界面）；
    // 再 5 秒仍无 ready（页面脚本彻底崩溃）才关闭覆盖层并恢复主窗。
    let timeout_handle = app.clone();
    let timeout_label = label.to_string();
    std::thread::spawn(move || {
        let flag = |st: &tauri::State<OverlayReady>| st.0.lock().get(&timeout_label).copied().unwrap_or(false);
        std::thread::sleep(std::time::Duration::from_secs(3));
        let Some(w) = timeout_handle.get_webview_window(&timeout_label) else { return };
        let ready_now = timeout_handle.try_state::<OverlayReady>().map(|st| flag(&st)).unwrap_or(false);
        if !ready_now {
            shot_log("overlay watchdog: not ready after 3s, force show/focus");
            let _ = w.show();
            let _ = w.as_ref().show();
            #[cfg(windows)]
            force_foreground_window(&w);
            let _ = w.set_focus();
            focus_overlay_webview(&timeout_handle, &timeout_label);
        }
        std::thread::sleep(std::time::Duration::from_secs(5));
        let Some(w) = timeout_handle.get_webview_window(&timeout_label) else { return };
        let still_not_ready = timeout_handle.try_state::<OverlayReady>().map(|st| flag(&st)).unwrap_or(false);
        if !still_not_ready {
            shot_log("overlay watchdog: not ready after 8s, close overlay and restore main");
            let _ = w.close();
            restore_main_window(&timeout_handle);
        }
    });
    Ok(())
}

/// 截图结束/异常时由壳层直接恢复主窗，不依赖隐藏主窗里的 JS Promise
fn restore_main_window(app: &tauri::AppHandle) {
    if let Some(win) = app.get_webview_window("main") {
        let _ = win.show();
        let _ = win.unminimize();
        let _ = win.set_focus();
    }
}

/// 把键盘焦点真正下发到 webview 内容本身。
///
/// 关键坑：Tauri 的 `WebviewWindow::set_focus` 只聚焦顶层窗口；wry 对创建时 `visible(false)`
/// 的窗口不会执行 `makeFirstResponder(WKWebView)`（macOS）/ `MoveFocus`（Windows），结果窗口
/// 虽然显示在最前面，页面却收不到 Esc/Enter 等键盘事件。必须单独聚焦 webview。
fn focus_overlay_webview(app: &tauri::AppHandle, label: &str) {
    if let Some(win) = app.get_webview_window(label) {
        // WebviewWindow 实现 AsRef<Webview>，调的是 Webview::set_focus（不是窗口的 set_focus）
        let _ = win.as_ref().set_focus();
    }
}

/// Windows：绕过前台锁把覆盖层真正置为前台活动窗口。
///
/// 主窗刚被隐藏时，Windows 会施加前台锁，普通 `SetForegroundWindow` 静默失败；
/// 覆盖层虽因 always_on_top 显示在最上方，却不是活动窗口，WebView2 可能不渲染首帧、
/// 也不接收键盘。先 AttachThreadInput 到当前前台线程再切前台，可稳定激活。
#[cfg(windows)]
fn force_foreground_window(win: &tauri::WebviewWindow) {
    use raw_window_handle::HasWindowHandle;
    use windows_sys::Win32::Foundation::HWND;
    use windows_sys::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        BringWindowToTop, GetForegroundWindow, GetWindowThreadProcessId, SetForegroundWindow,
        ShowWindow, SW_SHOW,
    };

    let Ok(handle) = win.window_handle() else { return };
    let raw_window_handle::RawWindowHandle::Win32(win32) = handle.as_raw() else { return };
    let hwnd = win32.hwnd.get() as HWND;
    unsafe {
        let fg = GetForegroundWindow();
        let fg_tid = if !fg.is_null() {
            let mut pid = 0u32;
            GetWindowThreadProcessId(fg, &mut pid)
        } else {
            0
        };
        let cur_tid = GetCurrentThreadId();
        let attached =
            fg_tid != 0 && fg_tid != cur_tid && AttachThreadInput(cur_tid, fg_tid, 1) != 0;
        ShowWindow(hwnd, SW_SHOW);
        BringWindowToTop(hwnd);
        SetForegroundWindow(hwnd);
        if attached {
            AttachThreadInput(cur_tid, fg_tid, 0);
        }
    }
}

/// 覆盖层内文本框 / 尺寸输入是否处于编辑态：此时 Esc 只取消输入，不退出整个截图
static TEXT_EDITING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

#[cfg(windows)]
static ESCAPE_APP: std::sync::OnceLock<tauri::AppHandle> = std::sync::OnceLock::new();

/// Windows 低级键盘钩子回调：覆盖层存在时按 Esc 直接取消截图。
/// 不依赖 WebView2 焦点，也不依赖 RegisterHotKey("Escape")（可能被占用或静默失败）。
#[cfg(windows)]
unsafe extern "system" fn escape_hook_proc(code: i32, wparam: usize, lparam: isize) -> isize {
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::VK_ESCAPE;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CallNextHookEx, KBDLLHOOKSTRUCT, WM_KEYDOWN, WM_SYSKEYDOWN,
    };
    if code >= 0 {
        let w = wparam as u32;
        if w == WM_KEYDOWN || w == WM_SYSKEYDOWN {
            let kb = &*(lparam as *const KBDLLHOOKSTRUCT);
            if kb.vkCode == VK_ESCAPE as u32 {
                // 正在输入文字/尺寸：放行 Esc 给前端取消输入，不直接退出截图
                if TEXT_EDITING.load(std::sync::atomic::Ordering::Relaxed) {
                    return CallNextHookEx(std::ptr::null_mut(), code, wparam, lparam);
                }
                if let Some(app) = ESCAPE_APP.get() {
                    let has_overlay = app
                        .webview_windows()
                        .keys()
                        .any(|l| l.starts_with("shot_overlay_"));
                    if has_overlay {
                        // 钩子回调必须尽快返回：真正的关窗/事件通知放后台线程
                        let app2 = app.clone();
                        std::thread::spawn(move || cancel_active_overlay(&app2));
                        return 1;
                    }
                }
            }
        }
    }
    CallNextHookEx(std::ptr::null_mut(), code, wparam, lparam)
}

/// 安装全局低级键盘钩子（整个进程生命周期常驻；仅当覆盖层存在时拦截 Esc）。
/// 低级钩子需要安装线程自己泵消息，才能在按键时收到回调。
#[cfg(windows)]
fn install_escape_hook(app: tauri::AppHandle) {
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GetMessageW, SetWindowsHookExW, MSG, WH_KEYBOARD_LL,
    };
    if ESCAPE_APP.set(app).is_err() {
        return;
    }
    std::thread::spawn(|| unsafe {
        let hmod = GetModuleHandleW(std::ptr::null());
        let hook = SetWindowsHookExW(WH_KEYBOARD_LL, Some(escape_hook_proc), hmod, 0);
        if hook.is_null() {
            shot_log("escape_hook: SetWindowsHookExW failed");
            return;
        }
        shot_log("escape_hook: installed");
        let mut msg: MSG = std::mem::zeroed();
        while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {}
    });
}

/// 覆盖层页面把冻结帧铺好并完成首帧渲染后调用：显示窗口、激活应用并聚焦，开始接收鼠标/键盘
#[tauri::command]
fn shell_overlay_ready(
    window: tauri::WebviewWindow,
    ready: tauri::State<OverlayReady>,
) -> Result<(), String> {
    let label = window.label().to_string();
    ready.0.lock().insert(label.clone(), true);
    shot_log(&format!("overlay_ready: {label}"));
    window.show().map_err(|e| format!("显示覆盖层失败: {e}"))?;
    // Windows：显式把 WebView2 controller 设为可见，避免隐藏创建时停在 IsVisible=false
    let _ = window.as_ref().show();
    #[cfg(target_os = "macos")]
    unsafe {
        macos_activate_overlay(&window);
    }
    #[cfg(windows)]
    {
        // 页面渲染后再次强制前台，确保键盘/鼠标焦点在覆盖层上
        force_foreground_window(&window);
    }
    // 前台锁可能让 set_focus 暂时失败，不视为致命错误；Focused(true) 事件会再次同步焦点
    let _ = window.set_focus();
    // 窗口聚焦 ≠ webview 拿到第一响应者，必须再显式聚焦 webview（否则 Esc 无效）
    focus_overlay_webview(window.app_handle(), window.label());
    Ok(())
}

/// 覆盖层页按自身窗口 label 取冻结帧和窗口边界
#[tauri::command]
fn shell_overlay_get(
    window: tauri::Window,
    images: tauri::State<OverlayImages>,
) -> Option<serde_json::Value> {
    images.0.lock().get(window.label()).cloned()
}

/// 覆盖层内文本框编辑状态：编辑期间 Esc 只取消输入，不关闭截图
#[tauri::command]
fn shell_text_editing(editing: bool) {
    TEXT_EDITING.store(editing, std::sync::atomic::Ordering::Relaxed);
}

/// 覆盖层选完/取消后通知主窗恢复；事件广播给所有窗口，主窗据此刷新历史。
/// 主窗兜底调用本命令时只关闭覆盖层，绝不关闭主窗自身（曾把主窗关掉导致应用退出）。
#[tauri::command]
fn shell_overlay_finish(
    app: tauri::AppHandle,
    window: tauri::Window,
    finished: tauri::State<OverlayFinished>,
    payload: serde_json::Value,
) -> Result<(), String> {
    TEXT_EDITING.store(false, std::sync::atomic::Ordering::Relaxed);
    let caller = window.label().to_string();
    let is_overlay = caller.starts_with("shot_overlay_");
    if is_overlay {
        finished.0.lock().insert(caller.clone(), true);
    }
    shot_log(&format!("overlay_finish: caller={caller} overlay={is_overlay}"));
    let res = app
        .emit("ck:screenshot:done", payload)
        .map_err(|e| format!("通知截图结果失败: {e}"));
    if is_overlay {
        // 兜底关闭覆盖层：即使页面侧 windowClose 失败，Esc 取消 / 完成截图也一定能退出
        let _ = window.close();
        close_overlay_windows(&app, Some(&caller));
    } else {
        close_overlay_windows(&app, None);
    }
    // 截图结束，立刻释放全局 Esc 快捷键，避免影响其他应用（Windows 走低级钩子，无需释放）
    #[cfg(not(windows))]
    let _ = app.global_shortcut().unregister("Escape");
    // 壳层直接恢复主窗，不依赖隐藏主窗里可能被引擎节流的 JS Promise
    restore_main_window(&app);
    res
}

/// Rust 级 Esc 兜底：不依赖 WebView2 焦点，直接取消当前截图覆盖层并恢复主窗。
/// 覆盖层页面黑屏 / 脚本未挂载 / 焦点丢失时，这条路径仍能退出截图模式。
fn cancel_active_overlay(app: &tauri::AppHandle) {
    TEXT_EDITING.store(false, std::sync::atomic::Ordering::Relaxed);
    let Some(label) = app
        .webview_windows()
        .keys()
        .find(|l| l.starts_with("shot_overlay_"))
        .cloned()
    else {
        return;
    };
    let Some(win) = app.get_webview_window(&label) else { return };
    if let Some(finished) = app.try_state::<OverlayFinished>() {
        finished.0.lock().insert(label.clone(), true);
    }
    shot_log(&format!("cancel_active_overlay: {label}"));
    let _ = app.emit("ck:screenshot:done", serde_json::json!({ "cancelled": true }));
    let _ = win.close();
    #[cfg(not(windows))]
    let _ = app.global_shortcut().unregister("Escape");
    close_overlay_windows(app, Some(&label));
    restore_main_window(app);
}

/// 保存文本到用户选定路径（书签导出用；模块拿不到 AppHandle，所以放壳层）
#[tauri::command]
fn shell_save_file(
    app: tauri::AppHandle,
    title: String,
    ext: String,
    default_name: String,
    content: String,
) -> Result<Option<String>, String> {
    use tauri_plugin_dialog::DialogExt;
    let exts: Vec<&str> = ext.split(',').map(|e| e.trim()).filter(|e| !e.is_empty()).collect();
    let picked = app
        .dialog()
        .file()
        .set_title(&title)
        .set_file_name(&default_name)
        .add_filter(&title, &exts)
        .blocking_save_file();
    match picked {
        Some(path) => {
            let p = path.to_string();
            std::fs::write(&p, content).map_err(|e| e.to_string())?;
            Ok(Some(p))
        }
        None => Ok(None),
    }
}

/// 目录选择器（技能来源管理「添加目录」用）
#[tauri::command]
fn shell_pick_dir(app: tauri::AppHandle, title: String) -> Result<Option<String>, String> {
    use tauri_plugin_dialog::DialogExt;
    let picked = app.dialog().file().set_title(&title).blocking_pick_folder();
    Ok(picked.map(|p| p.to_string()))
}

/// 在资源管理器中打开目录（Windows 优先；跨平台走 explorer/open/xdg-open）
#[tauri::command]
fn shell_reveal(path: String) -> Result<(), String> {
    if cfg!(target_os = "macos") {
        // macOS 的「在 Finder 中显示」是 `open -R`（reveal）。
        // 只写 `open` 会直接把目标打开——点「打开所在位置」变成启动那个应用。
        // 失败原因只在 stderr 里（退出码非 0），必须捞出来，否则前端只能显示"没反应"。
        let out = std::process::Command::new("open")
            .args(["-R", &path])
            .output()
            .map_err(|e| e.to_string())?;
        if !out.status.success() {
            let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
            return Err(if err.is_empty() { "open -R 失败".into() } else { err });
        }
    } else if cfg!(windows) {
        // 传目录 → 打开目录；传文件 → 在资源管理器里定位并选中它（/select）。
        // 以前直接把文件路径交给 explorer，.zip 会被当成「压缩文件夹」挂载打开，
        // 遇到占用/权限问题就弹「拒绝访问压缩文件夹」；按钮本意只是打开所在目录。
        let raw = std::path::Path::new(&path);
        if raw.is_file() {
            // explorer /select 要求反斜杠路径，且 /select, 与路径必须在同一个参数里
            let win_path = path.replace('/', "\\");
            let mut cmd = std::process::Command::new("explorer");
            #[cfg(windows)]
            {
                use std::os::windows::process::CommandExt;
                cmd.raw_arg(format!("/select,\"{win_path}\""));
            }
            #[cfg(not(windows))]
            {
                let _ = &mut cmd;
                cmd.arg(&win_path);
            }
            cmd.spawn().map_err(|e| e.to_string())?;
        } else {
            std::process::Command::new("explorer")
                .arg(&path)
                .spawn()
                .map_err(|e| e.to_string())?;
        }
    } else {
        std::process::Command::new("xdg-open").arg(&path).spawn().map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// 启动指标打点（方案 M5「指标 2s」）：进程起点 → shell_info 被 hub 调用时差值即冷启动耗时
static BOOT_T0: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();

fn main() {
    let _ = BOOT_T0.set(std::time::Instant::now());
    tauri::Builder::default()
        // 必须是第一个插件：浏览器把 nxm:// 交给已运行的 ConsoleKit 时会启动第二个进程，
        // 由它把参数转发给第一个进程（Cargo feature = "deep-link" 会喂给 deep-link 插件），
        // 并把主窗口叫出来。没有它，点网页下载只会多开一个进程，原窗口毫无反应。
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            if let Some(w) = app.get_webview_window("main") {
                let _ = w.show();
                let _ = w.unminimize();
                let _ = w.set_focus();
            }
        }))
        .on_window_event(|window, event| {
            // X-01「关闭行为」：mac 关窗 = 隐藏（应用常驻，⌘Tab 可回）；
            // Windows 关窗 = 退出进程（decorations=false 时 win-btn close 走同一事件）。
            // 钉图浮窗是临时窗口，mac 上也必须真关，不能隐藏。
            if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                if cfg!(target_os = "macos") && window.label() == "main" {
                    api.prevent_close();
                    let _ = window.hide();
                }
            }
            let label = window.label().to_string();
            // 覆盖层窗口每次获得系统焦点时都把键盘焦点同步到 webview（切换应用回来、延迟激活等场景）
            if let tauri::WindowEvent::Focused(true) = event {
                if label.starts_with("shot_overlay_") {
                    focus_overlay_webview(window.app_handle(), &label);
                }
            }
            if matches!(event, tauri::WindowEvent::Destroyed) {
                if label.starts_with("pin_") {
                    if let Some(pins) = window.try_state::<PinImages>() {
                        pins.0.lock().remove(&label);
                    }
                } else if label.starts_with("shot_overlay_") {
                    let was_finished = window
                        .try_state::<OverlayFinished>()
                        .and_then(|st| st.0.lock().remove(&label))
                        .unwrap_or(false);
                    // 清理壳层状态 + 删除临时冻结帧（含 OverlayFinished 条目）
                    TEXT_EDITING.store(false, std::sync::atomic::Ordering::Relaxed);
                    purge_overlay_state(window.app_handle(), &label);
                    // 覆盖层被系统关掉 / 崩溃时补发取消，避免主窗一直隐藏
                    if !was_finished {
                        shot_log(&format!("overlay destroyed unexpectedly: {label}"));
                        let _ = window.app_handle().emit(
                            "ck:screenshot:done",
                            serde_json::json!({ "cancelled": true }),
                        );
                    }
                    #[cfg(not(windows))]
                    let _ = window.app_handle().global_shortcut().unregister("Escape");
                    restore_main_window(window.app_handle());
                }
            }
        })
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_deep_link::init())
        .plugin(
            tauri_plugin_global_shortcut::Builder::new()
                .with_handler(|app, shortcut, event| {
                    // 真·全局热键（窗口未聚焦也生效）：
                    // - 面板：Windows Ctrl+Alt+Space / macOS ⌥Space
                    // - 快速截图：Windows Ctrl+Alt+S / macOS ⌥S
                    if event.state() == tauri_plugin_global_shortcut::ShortcutState::Pressed {
                        let key = shortcut.to_string().to_lowercase();
                        // Esc 只在截图覆盖层存在期间注册，直接由壳层取消，不依赖 WebView2 焦点
                        if key == "escape" {
                            if TEXT_EDITING.load(std::sync::atomic::Ordering::Relaxed) {
                                return;
                            }
                            cancel_active_overlay(app);
                            return;
                        }
                        let is_shot = key == "alt+s" || key == "ctrl+alt+s";
                        // 截图覆盖层仍在时忽略重复触发，避免主窗收到新 capture 请求把当前会话冲掉
                        if is_shot && app.webview_windows().keys().any(|l| l.starts_with("shot_overlay_")) {
                            return;
                        }
                        let topic = if is_shot { "ck.screenshot" } else { "ck.palette" };
                        let _ = app.emit(topic, ());
                    }
                })
                .build(),
        )
        .setup(|app| {
            let handle = app.handle().clone();

            // nxm:// 深链：浏览器点「Mod Manager Download」后把链接交给本应用。
            // 这里只做转发——真正的下载走 ck-mod-mods 的 nxm_download，前端负责展示与入队。
            {
                use tauri_plugin_deep_link::DeepLinkExt;
                app.manage(NxmPending::default());
                let h = handle.clone();
                app.deep_link().on_open_url(move |event| {
                    for url in event.urls() {
                        queue_nxm(&h, url.as_str());
                    }
                });
                // 冷启动时链接在启动参数里，不会触发上面的回调：先存进队列（前端加载后会主动取）
                if let Ok(Some(urls)) = app.deep_link().get_current() {
                    for url in urls {
                        queue_nxm(&handle, url.as_str());
                    }
                }
                // Windows 便携版没有安装器写注册表：每次启动都把当前 exe 注册成 nxm 处理器
                // （NSIS/MSI 安装版也会写；这里相当于刷新 HKCU 指向，换目录后依旧有效）
                #[cfg(windows)]
                {
                    let _ = app.deep_link().register_all();
                }
            }

            // kernel 三件套先于模块存在（模块构造需要句柄）
            //
            // Windows 走便携版语义（Lei 定稿）：数据目录跟随 exe（exe_dir/data），
            // 整个文件夹拷走 = 设置、索引、备份、回收站全部跟着走。
            //
            // macOS 必须走系统数据目录，理由三条（都实测过）：
            //   ① 写在 .app 里（Contents/MacOS/data）会往已签名的 bundle 里加文件，
            //      codesign 直接报 "a sealed resource is missing or invalid: file added"，
            //      签名一破，Gatekeeper 的态度就从「未验证开发者」变成「已损坏」；
            //   ② /Applications 对普通用户不一定可写，首次启动直接失败；
            //   ③ 拖新版覆盖安装时，旧数据跟着旧 bundle 一起消失。
            let data_dir = if cfg!(target_os = "macos") {
                let d = handle.path().app_data_dir()?;
                std::fs::create_dir_all(&d)?;
                d
            } else {
                match std::env::current_exe()
                    .ok()
                    .and_then(|p| p.parent().map(|d| d.to_path_buf()))
                {
                    Some(exe_dir) => {
                        let d = exe_dir.join("data");
                        std::fs::create_dir_all(&d)?;
                        d
                    }
                    None => handle.path().app_data_dir()?,
                }
            };
            std::fs::create_dir_all(&data_dir)?;
            let db = Arc::new(KernelDb::open(&data_dir.join("consolekit.db"))?);
            let config = Arc::new(ConfigStore::open(&data_dir.join("config.json"))?);
            let bus = Arc::new(EventBus::new());

            // 事件桥：Rust 侧一切 EventBus 事件转发给前端（壳是唯一旁听者，R7）
            let bridge_handle = handle.clone();
            bus.subscribe_all(Box::new(move |topic, payload| {
                // ⚠ Tauri 2 事件名只允许 alphanumeric 与 - / : _ —— EventBus 的点分 topic
                // （app.scan.progress）必须在此换成冒号，否则前端 listen 直接报
                // "Event name must include only alphanumeric characters, '-', '/', ':' and '_'"
                let safe = topic.replace('.', ":");
                let _ = bridge_handle.emit(&safe, payload);
            }));

            let registry = Arc::new(RwLock::new(build_registry(
                db.clone(),
                bus.clone(),
                config.clone(),
                &data_dir,
            )));

            // 启动期迁移：fail-fast（方案 §3.3）
            registry.read().migrate_all(&db)?;

            // 兜底显示：窗口默认 visible:false，正常路径由前端首帧后调用 show()。
            // 万一前端脚本挂了 / 资源加载失败，这里 4s 后强制显示，
            // 否则窗口永远隐藏，用户会以为应用根本没启动。
            {
                let h = app.handle().clone();
                std::thread::spawn(move || {
                    std::thread::sleep(std::time::Duration::from_secs(4));
                    if let Some(w) = h.get_webview_window("main") {
                        if !w.is_visible().unwrap_or(true) {
                            let _ = w.show();
                            let _ = w.set_focus();
                        }
                    }
                });
            }

            app.manage(AppState {
                db,
                bus,
                config,
                registry,
            });
            app.manage(PinImages::default());
            app.manage(OverlayImages::default());
            app.manage(OverlayFinished::default());
            app.manage(OverlayReady::default());
            // Windows：低级键盘钩子兜底 Esc（不依赖 WebView2 焦点 / RegisterHotKey）
            #[cfg(windows)]
            install_escape_hook(app.handle().clone());
            // 托盘（M5 补课）：左键显示主窗口，右键菜单 显示 / 退出
            {
                use tauri::menu::{MenuBuilder, MenuItemBuilder};
                use tauri::tray::TrayIconBuilder;
                let show = MenuItemBuilder::with_id("show", "显示主窗口").build(app)?;
                let quit = MenuItemBuilder::with_id("quit", "退出").build(app)?;
                let menu = MenuBuilder::new(app).item(&show).separator().item(&quit).build()?;
                let mut tray = TrayIconBuilder::with_id("main")
                    .menu(&menu)
                    .show_menu_on_left_click(false)
                    .on_menu_event(|app, event| match event.id().as_ref() {
                        "show" => {
                            if let Some(win) = app.get_webview_window("main") {
                                let _ = win.show();
                                let _ = win.set_focus();
                            }
                        }
                        "quit" => {
                            app.exit(0);
                        }
                        _ => {}
                    })
                    .on_tray_icon_event(|tray, event| {
                        // 左键单击：唤起主窗口（mac 隐藏后 / Windows 最小化后）
                        if let tauri::tray::TrayIconEvent::Click { button: tauri::tray::MouseButton::Left, button_state: tauri::tray::MouseButtonState::Up, .. } = event {
                            if let Some(win) = tray.app_handle().get_webview_window("main") {
                                let _ = win.show();
                                let _ = win.set_focus();
                            }
                        }
                    });
                if let Some(icon) = app.default_window_icon().cloned() {
                    tray = tray.icon(icon);
                }
                tray.build(app)?;
            }

            // X-01「应用菜单」：mac 应用菜单栏（Windows 无系统菜单语义，跳过）
            //
            // 这段只在 cfg(macos) 下编译，Windows CI 永远跑不到它 —— 之前写成
            // `.about(None)?` 一直没被发现（Tauri v2 的 submenu builder 这些方法返回 Self，
            // 加 `?` 会被当成 Try 而推到 `!`，报错是"method not found on !"很误导）。
            // 另外必须给「编辑」菜单，否则 mac 上输入框里的 ⌘C/⌘V/⌘Z 不在菜单项里，
            // WebView 拿不到这些快捷键（Windows 走系统消息，没有这个问题）。
            #[cfg(target_os = "macos")]
            {
                use tauri::menu::{MenuBuilder, SubmenuBuilder};
                let app_menu = SubmenuBuilder::new(app, "ConsoleKit")
                    .about(None)
                    .separator()
                    .services()
                    .separator()
                    .hide()
                    .hide_others()
                    .show_all()
                    .separator()
                    .quit()
                    .build()?;
                let edit_menu = SubmenuBuilder::new(app, "编辑")
                    .undo()
                    .redo()
                    .separator()
                    .cut()
                    .copy()
                    .paste()
                    .select_all()
                    .build()?;
                let window_menu = SubmenuBuilder::new(app, "窗口")
                    .minimize()
                    .fullscreen()
                    .separator()
                    .close_window()
                    .build()?;
                let menu = MenuBuilder::new(app)
                    .items(&[&app_menu, &edit_menu, &window_menu])
                    .build()?;
                app.set_menu(menu)?;
            }

            // 注册系统级快捷键（Rust 侧注册，无需前端 capability）
            let _ = if cfg!(target_os = "macos") {
                app.global_shortcut().register("alt+space")
            } else {
                app.global_shortcut().register("ctrl+alt+space")
            };
            let _ = if cfg!(target_os = "macos") {
                app.global_shortcut().register("alt+s")
            } else {
                app.global_shortcut().register("ctrl+alt+s")
            };
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            domain_call,
            domain_stats,
            domain_palette,
            shell_config_get,
            shell_config_set,
            shell_info,
            shell_reveal,
            shell_pick_file,
            shell_pick_files,
            shell_pick_dir,
            shell_save_file,
            shell_open_url,
            shell_deep_link_take,
            shell_deep_link_status,
            shell_deep_link_register,
            shell_save_png,
            shell_pin_show,
            shell_pin_get,
            shell_pin_release,
            shell_capture_start,
            shell_overlay_ready,
            shell_overlay_get,
            shell_overlay_finish,
            shell_text_editing
        ])
        .run(tauri::generate_context!())
        .expect("error while running consolekit");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_domain_covers_all_domain_ids() {
        for id in DomainId::ALL {
            assert_eq!(parse_domain(id.as_str()).ok(), Some(*id));
        }
        assert_eq!(parse_domain("notes").ok(), Some(DomainId::Notes));
        assert!(parse_domain("bogus").is_err());
    }
}
