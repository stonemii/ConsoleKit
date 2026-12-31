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
  /** 本地改过标签的时间（0 = 未改）；回写云端后清零 */
  editedAt: number
  /** 本地审阅备注（ConsoleKit 里添加的说明，不随远端覆盖） */
  note?: string
}

export interface TagRow {
  name: string
  color: number
  sort: number
}

export interface RepoConfig {
  configured: boolean
  platform: 'gitee' | 'github' | string
  owner: string
  repo: string
  branch: string
  path: string
  hasToken: boolean
  /** 只回尾号，完整 token 永不出现在前端 */
  tokenTail: string
  /** `Gitee · owner/repo@branch` */
  repoLabel: string
  /** shared = 设置页的共享配置；legacy = 还停在模块旧设置；none = 未配置 */
  source: 'shared' | 'legacy' | 'none'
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
  pendingDeletes: number
  remoteConfig?: RemoteConfig
}

/** 远端 config.json 同步下来的配置（标签字典在 tags；这里主要是白名单设置） */
export interface RemoteConfig {
  /** 是否真的拿到了 config.json（false = 旧日期文件或还没推过） */
  hasConfig: boolean
  settings: Record<string, unknown>
  updatedAt: number
}

/** 本地 vs 远端的差异（后端 build_diff 的返回） */
export interface RemoteDiff {
  repo: string
  path: string
  remoteExportedAt: string
  lastExportedAt: string
  /** 远端版本指纹（日期文件按 name+sha 算；旧单文件用 exportedAt）与上次不同 → 手机端推过新版本 */
  remoteChanged: boolean
  /** 远端存储布局：daily（按日期拆分）/ legacy（旧的整份 backup.json） */
  remoteLayout?: 'daily' | 'legacy'
  remoteDayFiles?: number
  counts: {
    remoteOnly: number
    localOnly: number
    contentChanged: number
    tagConflict: number
    remoteTagChanged: number
    same: number
  }
  remoteOnly: Array<{ id: string; title: string; createdAt: string }>
  localOnly: Array<{ id: string; title: string }>
  contentChanged: Array<{ id: string; title: string; fields: string[] }>
  tagConflict: Array<{ id: string; title: string; localTags: string[]; remoteTags: string[] }>
  remoteTagChanged: Array<{ id: string; title: string; localTags: string[]; remoteTags: string[] }>
}

export interface MergeResult {
  added: number
  updated: number
  removed: number
  total: number
  keptLocalTags: number
  exportedAt: string
  repo: string
}

export interface RefreshResult {
  added: number
  updated: number
  removed: number
  total: number
  exportedAt: string
  repo: string
  layout?: 'daily' | 'legacy'
  dayFiles?: number
}

export const useClippingsStore = defineStore('clippings', {
  state: () => ({
    items: [] as ClipRow[],
    tags: [] as TagRow[],
    total: 0,
    config: null as RepoConfig | null,
    repoLabel: '',
    lastSync: null as SyncLog | null,
    /** 本地已删、还没回写的条数（墓碑） */
    pendingDeletes: 0,
    /** 远端 config.json 的只读镜像 */
    remoteConfig: { hasConfig: false, settings: {}, updatedAt: 0 } as RemoteConfig,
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
        this.pendingDeletes = data.pendingDeletes ?? 0
        this.remoteConfig = data.remoteConfig ?? { hasConfig: false, settings: {}, updatedAt: 0 }
      } catch (e) {
        this.flash('error', errText(e))
      } finally {
        this.loading = false
      }
    },

    /** 拉远端。返回结果给页面做提示（也写进 notice） */
    /**
     * 改标签（本地）。只影响本地库：远端是整份快照，得「回写云端」才带过去。
     * 改完重新 load 一次——新标签可能进字典，筛选栏要能看到。
     */
    async setTags(id: string, tags: string[]) {
      const res = await ipc<{ id: string; tags: string[]; editedAt: number }>(
        'clippings',
        'tag_set',
        { id, tags }
      )
      await this.load()
      return res
    },

    /**
     * 删除一条剪藏（本地移除 + 后端记墓碑）。
     * 刷新/合并不会把它拉回来；回写云端时对应日期文件会去掉它。
     */
    async deleteClip(id: string) {
      const res = await ipc<{ id: string; day: string; deletedAt: number }>(
        'clippings',
        'clip_delete',
        { id }
      )
      await this.load()
      return res
    },

    /** 保存本地审阅备注（不影响远端） */
    async setNote(id: string, note: string) {
      const res = await ipc<{ id: string; note: string }>('clippings', 'clip_note', { id, note })
      const it = this.items.find((x) => x.id === id)
      if (it) it.note = res.note
      return res
    },

    /** 只看差异，不改数据 */
    async diffRemote(): Promise<RemoteDiff> {
      return await ipc<RemoteDiff>('clippings', 'diff_remote')
    },

    /**
     * 智能合并：内容以远端为准 + 本地改过的标签保留。
     * 这是「既不想丢手机端新剪藏、也不想丢自己刚打的标签」时的默认选择。
     */
    async mergeRemote(): Promise<MergeResult> {
      const res = await ipc<MergeResult>('clippings', 'merge_remote')
      await this.load()
      return res
    },

    /** 本地 → 远端：整份写回，标签编辑才会出现在 ClippingsAPP 里 */
    async pushRemote() {
      const res = await ipc<{
        repo: string
        path: string
        branch: string
        clips: number
        days: number
        created: number
        updated: number
        skipped: number
        config?: 'created' | 'updated' | 'skipped'
        deleted: number
        bytes: number
      }>('clippings', 'push_remote')
      await this.load()
      return res
    },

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
