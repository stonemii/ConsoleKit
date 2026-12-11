/**
 * 壳级命令通道（G-01 设置 / 数据目录）：不走 domain_call，
 * 是 shell 自有的四个 tauri 命令；模块不得使用（R2 边界的壳侧对应物）。
 */
import { invoke } from '@tauri-apps/api/core'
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

/**
 * 文件拖入窗口（Tauri 桌面端）。返回取消订阅函数。
 *
 * 浏览器里预览界面时拿不到这个能力，所以失败就静默降级成 no-op——
 * 调用方不用关心自己在不在 Tauri 里。
 */
export async function onFileDrop(
  onDrop: (paths: string[]) => void,
  onHover?: (over: boolean) => void
): Promise<() => void> {
  try {
    const { getCurrentWebview } = await import('@tauri-apps/api/webview')
    const un = await getCurrentWebview().onDragDropEvent((e) => {
      const p = e.payload as { type: string; paths?: string[] }
      if (p.type === 'enter' || p.type === 'over') onHover?.(true)
      else if (p.type === 'drop') {
        onHover?.(false)
        if (p.paths?.length) onDrop(p.paths)
      } else onHover?.(false)
    })
    return () => {
      void un()
    }
  } catch {
    return () => {}
  }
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

/** 目录选择器（技能来源管理 / 命令工作目录） */
export function shellPickDir(title: string): Promise<string | null> {
  return shellCall<string | null>('shell_pick_dir', { title })
}
