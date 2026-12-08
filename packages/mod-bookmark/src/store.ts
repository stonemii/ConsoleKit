/**
 * 书签域状态切片。
 *
 * 数据流：浏览器扩展（chrome.bookmarks）→ 本地桥 → 这里；反向操作走操作队列，
 * 由扩展轮询执行后用 chrome.bookmarks API 落盘（浏览器会把它当本地修改，不会被云同步回滚）。
 */
import { defineStore } from 'pinia'
import { ipc } from '@ck/kernel'

export interface BookmarkNode {
  id: string
  name: string
  type: 'url' | 'folder' | string
  url?: string
  date_added?: string
  children?: BookmarkNode[]
}

export interface BridgeStatus {
  port: number
  pairToken: string
  snapshotAt: number
  hasSnapshot: boolean
  pendingOps: number
  lastSeenAt: number
  connected: boolean
  /** 当前绑定的浏览器（Edge / Chrome …）：一次只允许一个，避免两个扩展互相覆盖 */
  boundClientName: string
  boundClientId: string
}

/** 云端备份现状：仓库配置在「设置 → 云端仓库」，这里只是只读摘要 */
export interface RemoteInfo {
  configured: boolean
  platform: string
  repoLabel: string
  path: string
  branch: string
  hasToken: boolean
  lastBackupAt?: string | null
}

/** 树里扁平化出来的文件夹行 */
export interface FolderRow {
  id: string
  name: string
  path: string
  depth: number
  parentId: string | null
  count: number
}

/** 扁平化出来的书签行 */
export interface ItemRow {
  id: string
  title: string
  url: string
  domain: string
  parentId: string
  folderPath: string
  dateAdded: number
}

export interface PendingOp {
  id: number
  kind: string
  payload: Record<string, unknown>
}

function domainOf(url: string): string {
  try {
    return new URL(url).hostname.replace(/^www\./, '')
  } catch {
    return url.replace(/^https?:\/\//, '').split('/')[0] || url
  }
}

/**
 * 根文件夹顺序：Chrome 是 书签栏/其他/移动设备；Firefox 多一个「书签菜单」。
 * 未知键按出现顺序追加，避免某个浏览器的扩展根被静默丢掉。
 */
const ROOT_ORDER = ['bookmark_bar', 'menu', 'other', 'synced']

function orderedRoots(roots: Record<string, BookmarkNode> | null): BookmarkNode[] {
  if (!roots) return []
  const out: BookmarkNode[] = []
  const seen = new Set<string>()
  for (const key of ROOT_ORDER) {
    const n = roots[key]
    if (n) {
      out.push(n)
      seen.add(key)
    }
  }
  for (const [key, n] of Object.entries(roots)) {
    if (!seen.has(key)) out.push(n)
  }
  return out
}

function nodeName(n: BookmarkNode): string {
  return (n.name || '').trim() || '未命名'
}

export const useBookmarkStore = defineStore('bookmark', {
  state: () => ({
    roots: null as Record<string, BookmarkNode> | null,
    snapshotAt: 0,
    status: null as BridgeStatus | null,
    remote: {
      configured: false,
      platform: 'gitee',
      repoLabel: '',
      path: 'consolekit/bookmarks.json',
      branch: '',
      hasToken: false,
      lastBackupAt: null,
    } as RemoteInfo,
    ops: [] as PendingOp[],
    loading: false,
    error: '',
  }),

  getters: {
    /** 文件夹树（含三个永久根，depth 0 起） */
    folders(state): FolderRow[] {
      const out: FolderRow[] = []
      const walk = (node: BookmarkNode, depth: number, parentId: string | null, prefix: string) => {
        if (node.type !== 'folder') return
        const name = nodeName(node)
        const path = prefix ? `${prefix}/${name}` : name
        out.push({
          id: node.id,
          name,
          path,
          depth,
          parentId,
          count: countUrls(node),
        })
        for (const child of node.children ?? []) {
          if (child.type === 'folder') walk(child, depth + 1, node.id, path)
        }
      }
      for (const root of orderedRoots(state.roots)) walk(root, 0, null, '')
      return out
    },

    /** 全部书签（扁平） */
    items(state): ItemRow[] {
      const out: ItemRow[] = []
      const pushUrl = (node: BookmarkNode, parentId: string, folderPath: string) => {
        if (!node.url) return
        out.push({
          id: node.id,
          title: nodeName(node),
          url: node.url,
          domain: domainOf(node.url),
          parentId,
          folderPath,
          dateAdded: Number(node.date_added ?? 0) / 1000,
        })
      }
      const walk = (node: BookmarkNode, folderPath: string) => {
        const path = folderPath ? `${folderPath}/${nodeName(node)}` : nodeName(node)
        for (const child of node.children ?? []) {
          if (child.type === 'url') pushUrl(child, node.id, path)
          else if (child.type === 'folder') walk(child, path)
        }
      }
      for (const root of orderedRoots(state.roots)) walk(root, '')
      return out
    },

    itemCount(): number {
      return this.items.length
    },
  },

  actions: {
    async load() {
      this.loading = true
      this.error = ''
      try {
        const [status, snap, remote, ops] = await Promise.all([
          ipc<BridgeStatus>('bookmark', 'status'),
          ipc<{ at: number; tree: { roots?: Record<string, BookmarkNode> } | null }>('bookmark', 'snapshot'),
          ipc<RemoteInfo>('bookmark', 'remote_info'),
          ipc<{ ops: PendingOp[] }>('bookmark', 'op_list'),
        ])
        this.status = status
        this.snapshotAt = snap.at
        this.roots = snap.tree?.roots ?? null
        this.remote = remote
        this.ops = ops.ops ?? []
      } catch (e) {
        this.error = String(e)
      } finally {
        this.loading = false
      }
    },

    /** 排队一条浏览器操作；扩展会在下一次轮询里执行 */
    async enqueue(kind: 'create' | 'update' | 'remove' | 'move', payload: Record<string, unknown>) {
      await ipc('bookmark', 'op_enqueue', { kind, payload })
      this.ops = (await ipc<{ ops: PendingOp[] }>('bookmark', 'op_list')).ops ?? []
      if (this.status) this.status.pendingOps = this.ops.length
    },

    async exportHtml() {
      return await ipc<{ content: string; suggestedName: string }>('bookmark', 'export_html')
    },

    async exportJson() {
      return await ipc<{ content: string; suggestedName: string }>('bookmark', 'export_json')
    },

    /** 导入浏览器导出的书签文件（HTML/JSON），重复 URL 自动跳过 */
    async importFile(path: string, parentId: string) {
      return await ipc<{
        found: number
        added: number
        skipped: number
        folders: number
        queued: boolean
        /** 有没有浏览器快照：没有的话操作要等扩展连上才会执行 */
        hasSnapshot: boolean
      }>('bookmark', 'import_file', { path, parentId })
    },

    /** 把内置扩展写到用户选的目录，方便手动加载 */
    async exportExtension(dir: string) {
      return await ipc<{ dir: string; files: number }>('bookmark', 'export_extension', { dir })
    },

    /** 推一份快照到云端仓库（Gitee / GitHub 同一套，配置在设置页） */
    async backupRemote() {
      return await ipc<{
        target: string
        branch: string
        platform: string
        sha?: string | null
        bytes: number
      }>('bookmark', 'backup_remote')
    },

    /** 断开当前浏览器绑定，换另一个浏览器用 */
    async unbindClient() {
      await ipc('bookmark', 'unbind_client')
      if (this.status) {
        this.status.boundClientName = ''
        this.status.boundClientId = ''
        this.status.connected = false
      }
    },

    async resetPair() {
      const r = await ipc<{ pairToken: string }>('bookmark', 'reset_pair')
      if (this.status) this.status.pairToken = r.pairToken
      return r.pairToken
    },
  },
})

function countUrls(node: BookmarkNode): number {
  if (node.type === 'url') return 1
  let n = 0
  for (const child of node.children ?? []) n += countUrls(child)
  return n
}
