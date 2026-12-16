/**
 * 壳设置切片（G-01）：强调色等外观偏好，经 kernel config（shell 键空间）持久化。
 * accent 应用为 CSS 变量，全壳即时生效。
 */
import { defineStore } from 'pinia'
import { configGet, configSet, shellInfo, type ShellInfo } from '@ck/kernel'

/** 强调色候选 = AppMgr 的 6 套主题主色（靛蓝 / 翡翠 / 海蓝 / 琥珀 / 玫红 / 紫罗兰） */
export const ACCENTS = ['#4A5BD4', '#1E6B52', '#00639B', '#7D5700', '#984061', '#6A4FA8'] as const

/** 历史默认（青绿 / 早期蓝紫）：命中说明用户从未主动改色，迁移到 AppMgr 的靛蓝 */
const LEGACY_ACCENTS = ['#22867C', '#4C5BD4']
const DEFAULT_ACCENT = '#4A5BD4'

export type ThemeMode = 'light' | 'dark' | 'auto'

/** 云端仓库配置：两个模块共用，存在 config.json 的 shell.remote */
export interface RemoteConfig {
  platform: 'gitee' | 'github' | string
  owner: string
  repo: string
  branch: string
  token: string
  /** 书签快照备份的路径 */
  bookmarksPath: string
  /** 剪藏 JSON 的路径 */
  clippingsPath: string
  /** 自建实例的 API 根（留空用官方） */
  apiBase: string
}

export const useSettingsStore = defineStore('settings', {
  state: () => ({
    accent: DEFAULT_ACCENT as string,
    /** G-01 外观主题：亮 / 暗 / 跟随系统（brief：tokens 已备暗色令牌组） */
    theme: 'light' as ThemeMode,
    systemDark: false,
    /** 上次停留页面（W-01 问候头「上次停在」） */
    lastPath: '' as string,
    lastPathAt: 0,
    /** 云端仓库：书签备份与剪藏镜像共用这一份（Gitee / GitHub 通用） */
    remote: {
      platform: 'gitee',
      owner: '',
      repo: '',
      branch: 'master',
      token: '',
      bookmarksPath: 'consolekit/bookmarks.json',
      // 新存储：目录下按日期放 YYYY-MM-DD.json；旧值 clippings/backup.json 自动兼容（取所在目录）
      clippingsPath: 'clippings',
      apiBase: '',
    } as RemoteConfig,
    info: null as ShellInfo | null,
    ready: false,
  }),

  actions: {
    /** accent → CSS 变量（全壳即时生效） */
    applyAccent(color: string) {
      document.documentElement.style.setProperty('--ck-accent', color)
    },

    /** 主题 → data-theme；auto 跟随系统并监听变化 */
    applyTheme() {
      const dark = this.theme === 'dark' || (this.theme === 'auto' && this.systemDark)
      if (dark) document.documentElement.dataset.theme = 'dark'
      else delete document.documentElement.dataset.theme
    },

    async setTheme(theme: ThemeMode) {
      this.theme = theme
      this.applyTheme()
      await this.persist()
    },

    /** 云端仓库：独立键 shell.remote（模块只读它） */
    async loadRemote() {
      try {
        const saved = await configGet<Partial<RemoteConfig>>('remote')
        if (saved) this.remote = { ...this.remote, ...saved }
      } catch {
        /* 首次运行没有这个键 */
      }
    },

    async saveRemote(patch?: Partial<RemoteConfig>) {
      if (patch) this.remote = { ...this.remote, ...patch }
      await configSet('remote', { ...this.remote })
    },

    async persist() {
      await configSet('settings', {
        accent: this.accent,
        theme: this.theme,
        lastPath: this.lastPath,
        lastPathAt: this.lastPathAt,
      })
    },

    async init() {
      try {
        const saved = await configGet<{
          accent?: string
          theme?: ThemeMode
          lastPath?: string
          lastPathAt?: number
        }>('settings')
        // 主题色迁移：旧默认青绿视为「从未改过」，跟随新默认蓝紫
        if (saved?.accent && !LEGACY_ACCENTS.includes(saved.accent.toUpperCase())) {
          this.accent = saved.accent
        }
        if (saved?.theme) this.theme = saved.theme
        this.lastPath = saved?.lastPath ?? ''
        this.lastPathAt = saved?.lastPathAt ?? 0
        this.info = await shellInfo()
        this.systemDark =
          typeof window !== 'undefined' &&
          window.matchMedia('(prefers-color-scheme: dark)').matches
        // 系统主题变化时 auto 模式跟随
        window
          .matchMedia('(prefers-color-scheme: dark)')
          .addEventListener('change', (e) => {
            this.systemDark = e.matches
            if (this.theme === 'auto') this.applyTheme()
          })
      } catch {
        // 非 tauri 运行时用默认
      }
      this.applyAccent(this.accent)
      this.applyTheme()
      this.ready = true
    },

    async setAccent(color: string) {
      this.accent = color
      this.applyAccent(color)
      await this.persist()
    },

    /** 记录当前页面（离开页面时调用，W-01 问候头用） */
    async touchLastPath(path: string) {
      this.lastPath = path
      this.lastPathAt = Date.now()
      await this.persist()
    },
  },
})
