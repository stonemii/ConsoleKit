/**
 * MOD 域状态切片。
 *
 * M1 只有「分类 / 顺序 / 空占位 / 设置」四件事，装文件与部署在 M2。
 * 优先级约定：**数字越小越靠前越优先**（贴合 CP2077 的「先加载者胜」）。
 */
import { defineStore } from 'pinia'
import { ipc } from '@ck/kernel'

export type InstallKind = 'hardlink' | 'copy'

export interface ModRow {
  id: string
  name: string
  version: string
  author: string
  sourceUrl: string
  notes: string
  enabled: boolean
  /** 1 = 最优先 */
  priority: number
  categoryId: string | null
  empty: boolean
  installKind: InstallKind
  fileCount: number
  bytes: number
  overwrites: number
  overwrittenBy: number
}

export interface CategoryRow {
  id: string
  name: string
  sort: number
  color: number
  count: number
}

export interface ModsSettings {
  gameDir: string
  modsDir: string
  installKind: InstallKind
  gameDirExists: boolean
  manifestDir: string
  backupDir: string
}

export interface ModsStatus {
  settings: ModsSettings
  counts: { mods: number; enabled: number; categories: number; empty: number }
  /** 游戏目录与 MOD 库是否同卷：false 时硬链接会降级为复制 */
  sameVolume: boolean
}

export const useModsStore = defineStore('mods', {
  state: () => ({
    items: [] as ModRow[],
    categories: [] as CategoryRow[],
    settings: null as ModsSettings | null,
    counts: { mods: 0, enabled: 0, categories: 0, empty: 0 },
    sameVolume: true,
    loading: false,
    error: '',
    notice: '',
    noticeTone: 'info' as 'info' | 'error',
  }),

  getters: {
    /** 按分类计数，未分类归到 null 键 */
    byCategory(state): Record<string, number> {
      const out: Record<string, number> = {}
      for (const it of state.items) {
        const k = it.categoryId ?? ''
        out[k] = (out[k] ?? 0) + 1
      }
      return out
    },
    enabledCount: (state) => state.items.filter((i) => i.enabled).length,
    /** 未分类条数（左栏单独列出） */
    uncategorized(): number {
      return this.byCategory[''] ?? 0
    },
  },

  actions: {
    flash(tone: 'info' | 'error', msg: string) {
      this.noticeTone = tone
      this.notice = msg
    },
    clearNotice() {
      this.notice = ''
    },

    async load() {
      this.loading = true
      this.error = ''
      try {
        const [status, mods, cats] = await Promise.all([
          ipc<ModsStatus>('mods', 'status'),
          ipc<{ items: ModRow[] }>('mods', 'mod_list'),
          ipc<{ items: CategoryRow[] }>('mods', 'category_list'),
        ])
        this.settings = status.settings
        this.counts = status.counts
        this.sameVolume = status.sameVolume
        this.items = mods.items ?? []
        this.categories = cats.items ?? []
      } catch (e) {
        this.error = String(e)
      } finally {
        this.loading = false
      }
    },

    async saveSettings(patch: Partial<Pick<ModsSettings, 'gameDir' | 'modsDir' | 'installKind'>>) {
      this.settings = await ipc<ModsSettings>('mods', 'settings_set', patch as Record<string, unknown>)
      await this.load()
    },

    async saveCategory(payload: { id?: string; name: string; color?: number }) {
      await ipc('mods', 'category_save', payload as Record<string, unknown>)
      await this.load()
    },

    async removeCategory(id: string) {
      const r = await ipc<{ movedToUncategorized: number }>('mods', 'category_remove', { id })
      await this.load()
      return r
    },

    /** 空 MOD 占位：给手改文件留容器，或占住优先级挡位 */
    async createEmpty(name: string, categoryId?: string | null) {
      const r = await ipc<{ id: string }>('mods', 'mod_create_empty', {
        name,
        categoryId: categoryId ?? undefined,
      })
      await this.load()
      return r
    },

    async setEnabled(id: string, enabled: boolean) {
      await ipc('mods', 'mod_set_enabled', { id, enabled })
      const it = this.items.find((x) => x.id === id)
      if (it) it.enabled = enabled
      this.counts.enabled = this.items.filter((i) => i.enabled).length
    },

    /** 拖拽结束调一次，整份顺序写回 */
    async reorder(ids: string[]) {
      await ipc('mods', 'mod_reorder', { ids })
      await this.load()
    },

    async remove(id: string) {
      await ipc('mods', 'mod_remove', { id })
      await this.load()
    },
  },
})
