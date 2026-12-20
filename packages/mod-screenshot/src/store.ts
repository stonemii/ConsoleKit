/**
 * 截图域状态切片：按日期归档的本地 PNG 库。
 * 图片本体由 Rust 写在 data_dir/screenshots/YYYY-MM-DD/<id>.png，
 * 这里只拿元数据与 dataUrl，筛选/分组在前端做。
 */
import { defineStore } from 'pinia'
import { ipc, type OverlayGeometry } from '@ck/kernel'

export interface ShotItem {
  id: string
  name: string
  day: string
  width: number
  height: number
  bytes: number
  relPath: string
  path: string
  createdAt: number
  updatedAt: number
  pinned: boolean
  source: string
}

export interface DayGroup {
  day: string
  count: number
  bytes: number
}

interface ListPayload {
  items: ShotItem[]
  days: DayGroup[]
  total: number
  bytes: number
}

interface CapturePayload {
  item: ShotItem
  dataUrl: string
}

export interface ShotDetailPayload extends CapturePayload {
  baseDataUrl?: string
  annotations?: unknown[] | null
  crop?: { x: number; y: number; w: number; h: number } | null
}

export interface DetectedWindow {
  title: string
  appName: string
  x: number
  y: number
  width: number
  height: number
  z: number
  focused: boolean
}

export interface CaptureSession {
  sessionId: string
  dataUrl: string
  width: number
  height: number
  monitor: { x: number; y: number; width: number; height: number; scaleX: number; scaleY: number }
  desktop: { x: number; y: number; width: number; height: number }
  geometry: OverlayGeometry
  windows: DetectedWindow[]
}

export const useScreenshotStore = defineStore('screenshot', {
  state: () => ({
    items: [] as ShotItem[],
    days: [] as DayGroup[],
    total: 0,
    bytes: 0,
    loading: false,
    notice: '' as string,
    noticeTone: 'info' as 'info' | 'error',
  }),

  getters: {
    pinnedCount(): number {
      return this.items.filter((i) => i.pinned).length
    },
  },

  actions: {
    async load() {
      this.loading = true
      try {
        const data = await ipc<ListPayload>('screenshot', 'list', {})
        this.items = data.items
        this.days = data.days
        this.total = data.total
        this.bytes = data.bytes
      } catch (e) {
        this.flash('error', errText(e))
      } finally {
        this.loading = false
      }
    },

    /** 调 Rust xcap 抓屏；前端已先隐藏主窗口，避免把自身截进去 */
    async capture(display = 0): Promise<CapturePayload> {
      const res = await ipc<CapturePayload>('screenshot', 'capture', { display })
      await this.load()
      return res
    },

    /** 交互式截图第一步：抓冻结帧 + 自动识别窗口，暂不入库 */
    async prepare(display = 0): Promise<CaptureSession> {
      return await ipc<CaptureSession>('screenshot', 'prepare', { display })
    },

    /** 交互式截图第二步：按全屏覆盖层选定的矩形裁剪并入库 */
    async commit(sessionId: string, rect: { x: number; y: number; width: number; height: number }): Promise<CapturePayload> {
      const res = await ipc<CapturePayload>('screenshot', 'commit', { sessionId, rect })
      await this.load()
      return res
    },

    /** 取消选区，释放会话 */
    async cancel(sessionId: string): Promise<void> {
      await ipc('screenshot', 'cancel', { sessionId })
    },

    /** 从编辑器另存为 / 剪贴板导入图片 */
    async importDataUrl(dataUrl: string, name?: string): Promise<CapturePayload> {
      const res = await ipc<CapturePayload>('screenshot', 'import', { dataUrl, name })
      await this.load()
      return res
    },

    /** 从本机图片路径导入 */
    async importFile(path: string): Promise<CapturePayload> {
      const res = await ipc<CapturePayload>('screenshot', 'import_file', { path })
      await this.load()
      return res
    },

    async get(id: string): Promise<ShotDetailPayload> {
      return await ipc<ShotDetailPayload>('screenshot', 'get', { id })
    },

    /** 保存标注结果（覆盖同一条记录，同时持久化矢量标注底稿以支持二次编辑） */
    async saveEdit(
      id: string,
      dataUrl: string,
      name?: string,
      annotations?: unknown[],
      crop?: { x: number; y: number; w: number; h: number }
    ): Promise<ShotItem> {
      const res = await ipc<{ item: ShotItem }>('screenshot', 'save', { id, dataUrl, name, annotations, crop })
      await this.load()
      return res.item
    },

    async rename(id: string, name: string): Promise<ShotItem> {
      const res = await ipc<{ item: ShotItem }>('screenshot', 'rename', { id, name })
      await this.load()
      return res.item
    },

    async setPinned(id: string, pinned: boolean): Promise<ShotItem> {
      const res = await ipc<{ item: ShotItem }>('screenshot', 'pin_state', { id, pinned })
      await this.load()
      return res.item
    },

    async remove(id: string): Promise<void> {
      await ipc('screenshot', 'delete', { id })
      await this.load()
    },

    async dataDir(): Promise<string> {
      const res = await ipc<{ dir: string }>('screenshot', 'dir', {})
      return res.dir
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
