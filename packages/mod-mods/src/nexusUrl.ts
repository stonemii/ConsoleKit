/**
 * N 网网页链接 → 「管理器下载」入口。
 *
 * 背景：文件页上的「Mod Manager Download」按钮由站点按文件开关决定；
 * 作者关闭后页面不显示按钮，但服务端仍接受 `nmm=1` 参数（实测 `?tab=files&file_id=X&nmm=1` 能照常唤起 nxm://）。
 * 所以把用户粘贴的 MOD / 文件页链接规范化、补上 nmm=1，再交给系统浏览器打开即可。
 */

export interface NexusDownloadEntry {
  /** 交给浏览器打开的地址（始终是 nexusmods.com 规范链接） */
  url: string
  game: string
  modId: string
  /** 空串表示链接里没有 file_id，只能先打开 Files 页让用户挑文件 */
  fileId: string
}

const HOST_RE = /^(?:https?:\/\/)?(?:www\.|next\.)?nexusmods\.com\//i

/**
 * 只接受 nexusmods.com 的 MOD / 文件页链接（可省略协议），其余返回 null。
 * 识别片段：`/<game>/mods/<modId>`，可选 `file_id=<数字>`。
 */
export function toNmmDownloadEntry(raw: string): NexusDownloadEntry | null {
  const s = raw.trim()
  if (!s || s.startsWith('nxm://') || !HOST_RE.test(s)) return null
  let u: URL
  try {
    u = new URL(/^https?:\/\//i.test(s) ? s : `https://${s}`)
  } catch {
    return null
  }
  const m = /^\/([^/]+)\/mods\/(\d+)\/?$/.exec(u.pathname)
  if (!m) return null
  const game = m[1]
  const modId = m[2]
  const rawFileId = u.searchParams.get('file_id') ?? ''
  const fileId = /^\d+$/.test(rawFileId) ? rawFileId : ''
  const base = `https://www.nexusmods.com/${game}/mods/${modId}?tab=files`
  return {
    url: fileId ? `${base}&file_id=${fileId}&nmm=1` : base,
    game,
    modId,
    fileId,
  }
}

/** 剪贴板 / 输入框里是不是可以转成下载入口的 N 网链接 */
export function looksLikeNexusUrl(raw: string): boolean {
  return toNmmDownloadEntry(raw) !== null
}
