/**
 * 平台分支（brief §6 双端矩阵的唯一实现点；docs/18-dual-platform-ui.md 扩展）。
 * 模块需要分平台时只能用这里，不允许自己判 userAgent。
 *
 * 同步 UA 判定保证首帧无闪烁；initPlatform() 在 Tauri 内用 os.platform() 二次校正
 * 并写入 document.documentElement.dataset.platform，供 CSS 令牌层分化。
 */
import { computed } from 'vue'
import { shellInfo } from './shell'

export type Platform = 'windows' | 'macos' | 'linux'
export type ShortcutKind =
  | 'palette' | 'capture' | 'save' | 'undo' | 'redo' | 'selectAll'
  | 'back' | 'help'

const ua = typeof navigator !== 'undefined' ? navigator.userAgent : ''
let detected: Platform = /Mac|iPhone|iPad/i.test(ua)
  ? 'macos'
  : /Windows/i.test(ua)
    ? 'windows'
    : 'linux'

export function currentPlatform(): Platform {
  return detected
}

/** 在 Tauri 启动时校正真实平台并注入 CSS 平台标记 */
export async function initPlatform(): Promise<Platform> {
  try {
    // Tauri 2 的 os 已拆为可选插件；这里复用 shell_info 的编译目标平台，零新依赖
    const info = await shellInfo()
    if (info.platform === 'macos' || info.platform === 'windows' || info.platform === 'linux') {
      detected = info.platform
    }
  } catch {
    /* 浏览器预览环境沿用 UA 判定 */
  }
  if (typeof document !== 'undefined') {
    document.documentElement.dataset.platform = detected
  }
  return detected
}

/** 把平台无关组合渲染为当前平台的修饰键文案（macOS ⌘K / Windows Ctrl K） */
export function formatKeys(keys: string[], platform: Platform = detected): string {
  const mac = platform === 'macos'
  return keys
    .map((k) => {
      const upper = k.trim().toUpperCase()
      if (upper === 'MOD' || upper === 'CMD') return mac ? '⌘' : 'Ctrl'
      if (upper === 'ALT' || upper === 'OPTION') return mac ? '⌥' : 'Alt'
      if (upper === 'SHIFT') return mac ? '⇧' : 'Shift'
      return k.trim()
    })
    .join(mac ? '' : ' ')
}

export function shortcut(kind: ShortcutKind, platform: Platform = detected): string {
  const table: Record<ShortcutKind, string[]> = {
    palette: ['Mod', 'K'],
    capture: platform === 'macos' ? ['⌥', 'S'] : ['Ctrl', 'Alt', 'S'],
    save: ['Mod', 'S'],
    undo: ['Mod', 'Z'],
    redo: ['Mod', 'Shift', 'Z'],
    selectAll: ['Mod', 'A'],
    back: ['Mod', '['],
    help: ['?'],
  }
  return formatKeys(table[kind], platform)
}

export function usePlatform() {
  const platform = currentPlatform()
  const isMac = platform === 'macos'
  const isWin = platform === 'windows'

  /** 标题栏高度：macOS HIG 44px / Windows Fluent 2 32px */
  const chromeHeight = computed(() => (isMac ? 44 : 32))
  /** 主修饰键：macOS ⌘ / Windows Ctrl（brief §6） */
  const modKey = computed(() => (isMac ? '⌘' : 'Ctrl'))
  const paletteHotkey = computed(() => (isMac ? '⌥Space' : 'Ctrl+Alt+Space'))
  const captureHotkey = computed(() => shortcut('capture', platform))

  return {
    isMac, isWin, platform, chromeHeight, modKey, paletteHotkey, captureHotkey,
    shortcut: (kind: ShortcutKind) => shortcut(kind, platform),
    formatKeys: (keys: string[]) => formatKeys(keys, platform),
  }
}
