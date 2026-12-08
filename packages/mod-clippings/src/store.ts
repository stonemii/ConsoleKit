/**
 * 剪藏域状态切片：远端（Gitee / GitHub）的只读镜像。
 *
 * 数据由 ClippingsAPP 单向推送，这里只负责「拉 + 看」：
 * - refresh() 走 Contents API 拉 `clippings/backup.json`
 * - 筛选（关键词 / 标签 / 类型）在前端做，数据量是几百条量级，够快也不必多打一次 IPC
 */
import { defineStore } from 'pinia'
import { ipc } from '@ck/kernel'

export type ClipKind = 'link' | 'text' | 'image' | string

export interface ClipRow {
  id: string
  kind: ClipKind
  title: string
  summary: string
  source: string
  url: string
  domain: string
  tags: string[]
  createdAt: string
  imageFileName: string | null
  readCount: number
}

export interface TagRow {
  name: string
  color: number
  sort: number
}

export interface RepoConfig {
  platform: 'gitee' | 'github' | string
  owner: string
  repo: string
  branch: string
  path: string
  hasToken: boolean
  /** 只回尾号，完整 token 永不出现在前端 */
  tokenTail: string
}

export interface SyncLog {
  at: number
  status: string
  detail: string
  added: number
  updated: number
  total: number
}

interface ListPayload {
  items: ClipRow[]
  tags: TagRow[]
  total: number
  shown: number
  config: RepoConfig
  repoLabel: string
  lastSync: SyncLog | null
}

export interface RefreshResult {
  added: number
  updated: number
  removed: number
  total: number
  exportedAt: string
  repo: string
}

export const useClippingsStore = defineStore('clippings', {
  state: () => ({
    items: [] as ClipRow[],
    tags: [] as TagRow[],
    total: 0,
    config: null as RepoConfig | null,
    repoLabel: '',
    lastSync: null as SyncLog | null,
    loading: false,
    refreshing: false,
    /** 最近一次操作的结果 / 错误，页面顶部条显示 */
    notice: '' as string,
    noticeTone: 'info' as 'info' | 'error',
  }),

  getters: {
    byKind(): Record<string, number> {
      const out: Record<string, number> = {}
      for (const it of this.items) out[it.kind] = (out[it.kind] ?? 0) + 1
      return out
    },
    /** 标签出现次数（远端 tags 表可能含没有条目的标签，用条目里的实际统计） */
    tagCounts(): Record<string, number> {
      const out: Record<string, number> = {}
      for (const it of this.items) {
        for (const t of it.tags) out[t] = (out[t] ?? 0) + 1
      }
      return out
    },
  },

  actions: {
    async load() {
      this.loading = true
      try {
        const data = await ipc<ListPayload>('clippings', 'list', {})
        this.items = data.items
        this.tags = data.tags
        this.total = data.total
        this.config = data.config
        this.repoLabel = data.repoLabel
        this.lastSync = data.lastSync
      } catch (e) {
        this.flash('error', errText(e))
      } finally {
        this.loading = false
      }
    },

    /** 拉远端。返回结果给页面做提示（也写进 notice） */
    async refresh(): Promise<RefreshResult | null> {
      this.refreshing = true
      try {
        const r = await ipc<RefreshResult>('clippings', 'refresh', {})
        await this.load()
        this.flash(
          'info',
          r.removed > 0
            ? `已同步 · 新增 ${r.added} · 更新 ${r.updated} · 远端删除 ${r.removed} · 共 ${r.total}`
            : `已同步 · 新增 ${r.added} · 更新 ${r.updated} · 共 ${r.total}`
        )
        return r
      } catch (e) {
        const msg = errText(e)
        // 「远端还没有数据」是首次使用的正常状态，不该用红色报错吓人
        this.flash(msg.includes('还没有') ? 'info' : 'error', msg)
        await this.load()
        return null
      } finally {
        this.refreshing = false
      }
    },

    async saveConfig(patch: Partial<RepoConfig> & { token?: string; clearToken?: boolean }) {
      const cfg = await ipc<RepoConfig>('clippings', 'settings_set', patch)
      this.config = cfg
      this.repoLabel = `${cfg.platform === 'github' ? 'GitHub' : 'Gitee'} · ${cfg.owner}/${cfg.repo}@${cfg.branch}`
      await this.load()
      return cfg
    },

    flash(tone: 'info' | 'error', msg: string) {
      this.noticeTone = tone
      this.notice = msg
    },

    clearNotice() {
      this.notice = ''
    },
  },
})

function errText(e: unknown): string {
  if (typeof e === 'string') return e
  if (e && typeof e === 'object' && 'message' in e) return String((e as { message: unknown }).message)
  return String(e)
}
