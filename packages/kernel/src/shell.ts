/**
 * 壳级命令通道（G-01 设置 / 数据目录）：不走 domain_call，
 * 是 shell 自有的四个 tauri 命令；模块不得使用（R2 边界的壳侧对应物）。
 */
import { invoke } from '@tauri-apps/api/core'
import { convertFileSrc } from '@tauri-apps/api/core'
import { isTauri } from './ipc'

export interface ShellInfo {
  dataDir: string
  version: string
  /** 冷启动到本次调用的毫秒数（方案 M5「指标 2s」验收口径） */
  bootMs: number | null
}

async function shellCall<T>(cmd: string, args: Record<string, unknown> = {}): Promise<T> {
  if (!isTauri()) {
    throw new Error(`shell call "${cmd}" unavailable outside tauri runtime`)
  }
  return invoke<T>(cmd, args)
}

export function configGet<T = unknown>(key: string): Promise<T | null> {
  return shellCall<T | null>('shell_config_get', { key })
}

export function configSet(key: string, value: unknown): Promise<void> {
  return shellCall('shell_config_set', { key, value })
}

export function shellInfo(): Promise<ShellInfo> {
  return shellCall<ShellInfo>('shell_info')
}

export function revealPath(path: string): Promise<void> {
  return shellCall('shell_reveal', { path })
}

/** 系统文件选择器（G-01 导入向导第一步；filters 例 { '技能包': ['zip'] } 的 title/ext 二元） */
export function shellPickFile(title: string, ext: string): Promise<string | null> {
  return shellCall<string | null>('shell_pick_file', { title, ext })
}

/** 多选文件（批量安装 MOD 等场景） */
export function shellPickFiles(title: string, ext: string): Promise<string[]> {
  return shellCall<string[]>('shell_pick_files', { title, ext })
}

/** 保存文本到用户选定路径（书签导出用） */
export function shellSaveFile(
  title: string,
  ext: string,
  content: string,
  defaultName: string
): Promise<string | null> {
  return shellCall<string | null>('shell_save_file', {
    title,
    ext,
    content,
    defaultName,
  })
}

/** 用系统默认浏览器打开 http(s) 链接 */
export function openUrl(url: string): Promise<void> {
  return shellCall('shell_open_url', { url })
}

/**
 * 取走待处理的 nxm:// 深链。
 * Windows/Linux 点网页「Mod Manager Download」会启动新进程：单实例插件转发给已运行实例，
 * 但前端可能还没挂监听（冷启动）或不在 MOD 页——Rust 先存队列，壳启动后调用这里取走。
 */
export function deepLinkTake(): Promise<string[]> {
  return shellCall<string[]>('shell_deep_link_take')
}

/** nxm:// 协议处理器自检结果 */
export interface NxmHandlerStatus {
  platform: 'windows' | 'macos' | 'linux'
  registered: boolean
  /** 当前处理器是否指向正在运行的 ConsoleKit */
  matches: boolean
  handler: string
  currentExe: string
  advice: string
  ok?: boolean
  error?: string
}

/** 查询 nxm:// 当前关联的处理器是否指向本应用 */
export function deepLinkStatus(): Promise<NxmHandlerStatus> {
  return shellCall<NxmHandlerStatus>('shell_deep_link_status')
}

/** 把当前 exe 重新注册为 nxm:// 处理器；返回重新自检的结果 */
export function deepLinkRegister(): Promise<NxmHandlerStatus> {
  return shellCall<NxmHandlerStatus>('shell_deep_link_register')
}

/** 目录选择器（技能来源管理 / 命令工作目录） */
export function shellPickDir(title: string): Promise<string | null> {
  return shellCall<string | null>('shell_pick_dir', { title })
}

/** 保存 PNG 到用户选定路径（截图导出用；dataUrl 为 image/png;base64,...） */
export function shellSavePng(
  title: string,
  ext: string,
  defaultName: string,
  dataUrl: string
): Promise<string | null> {
  return shellCall<string | null>('shell_save_png', { title, ext, defaultName, dataUrl })
}

/** 钉图：创建置顶无边框浮窗，返回窗口 label */
export function shellPinShow(
  title: string,
  dataUrl: string,
  width?: number,
  height?: number
): Promise<string> {
  return shellCall<string>('shell_pin_show', { title, dataUrl, width, height })
}

/** 钉图窗口按自身 label 取 PNG dataUrl */
export function shellPinGet(): Promise<string | null> {
  return shellCall<string | null>('shell_pin_get', {})
}

/** 钉图窗口关闭时释放内存图片 */
export function shellPinRelease(): Promise<void> {
  return shellCall('shell_pin_release', {})
}

/**
 * 覆盖层几何：
 * - frameWidth/Height：冻结帧物理像素；
 * - displayWidth/Height：覆盖层 CSS 视口逻辑尺寸（= 物理像素 / DPI 缩放）；
 * - monitorX/Y/Width/Height：显示器原生几何（Windows 物理像素，macOS 逻辑点）；
 * - scaleX/scaleY：物理像素 / CSS 逻辑像素（Retina 2、Windows 125% 为 1.25）。
 */
export interface OverlayGeometry {
  frameWidth: number
  frameHeight: number
  displayWidth: number
  displayHeight: number
  monitorX: number
  monitorY: number
  monitorWidth: number
  monitorHeight: number
  scaleX: number
  scaleY: number
}

/** 一次启动截图：Rust 内部抓冻结帧并创建全屏覆盖层；图片字节不走 IPC，仅返回 sessionId */
export function shellCaptureStart(): Promise<{ sessionId: string; label: string }> {
  return shellCall<{ sessionId: string; label: string }>('shell_capture_start', {})
}

/** 覆盖层页面完成挂载与事件监听注册，允许壳层复用该窗口 */
export function shellOverlayMounted(): Promise<void> {
  return shellCall('shell_overlay_mounted', {})
}

/** 覆盖层页面冻结帧铺好并完成首帧渲染后调用：显示窗口、激活应用并聚焦（Esc 等键盘从此生效） */
export function shellOverlayReady(): Promise<void> {
  return shellCall('shell_overlay_ready', {})
}

/**
 * 把本地文件路径转成 asset 协议 URL（`http://asset.localhost/...`）。
 * 大体积图片（截图冻结帧等）走这条流式通道，避免经 IPC 回传几 MB base64。
 */
export function fileAssetUrl(path: string): string {
  try {
    return convertFileSrc(path)
  } catch {
    return path
  }
}

/** 覆盖层窗口按自身 label 一次性取冻结帧文件路径、窗口列表与几何 */
export function shellOverlayGet(): Promise<{
  sessionId?: string
  imagePath: string
  windows: unknown
  geometry: OverlayGeometry
} | null> {
  return shellCall<{
    sessionId?: string
    imagePath: string
    windows: unknown
    geometry: OverlayGeometry
  } | null>('shell_overlay_get', {})
}

/**
 * 通知壳层「覆盖层内有文本框正在输入」：
 * Windows 的 WH_KEYBOARD_LL Esc 钩子与 macOS 全局 Esc 在编辑期间放行，
 * 让 Esc 只取消文字输入/尺寸编辑，不直接退出整个截图模式。
 */
export function shellTextEditing(editing: boolean): Promise<void> {
  return shellCall('shell_text_editing', { editing })
}

/** 覆盖层通知主窗选区结果；事件名 ck.screenshot.done */
export function shellOverlayFinish(payload: Record<string, unknown>): Promise<void> {
  return shellCall('shell_overlay_finish', { payload })
}

/** 当前窗口显隐 / 关闭（截图时先隐藏主窗；钉图浮窗关闭） */
export async function windowHide(): Promise<void> {
  if (!isTauri()) return
  const { getCurrentWindow } = await import('@tauri-apps/api/window')
  await getCurrentWindow().hide()
}

export async function windowShow(): Promise<void> {
  if (!isTauri()) return
  const { getCurrentWindow } = await import('@tauri-apps/api/window')
  const w = getCurrentWindow()
  await w.show()
  await w.setFocus()
}

export async function windowClose(): Promise<void> {
  if (!isTauri()) return
  const { getCurrentWindow } = await import('@tauri-apps/api/window')
  await getCurrentWindow().close()
}
