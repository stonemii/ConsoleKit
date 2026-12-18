/**
 * 截图域模块：屏幕捕获 + 画布标注 + 按日期归档 + 桌面钉图。
 * 与其它域一样只实现 DomainModule 契约，壳按 registry 装配路由与首页卡。
 */
import { defineComponent, h } from 'vue'
import { ipc } from '@ck/kernel'
import type { DomainModule, DomainRoute, DomainStats, PaletteItem } from '@ck/kernel'
import { ScreenshotsPage, PinPage, OverlayPage } from './pages/loader'
import { useScreenshotStore, type ShotItem } from './store'

const HubCard = defineComponent({
  name: 'ScreenshotHubCard',
  props: { count: { type: Number, required: true } },
  setup(props) {
    return () =>
      h('div', { class: 'hub-card' }, [
        h('div', { class: 'hub-card-title' }, '截图'),
        h('div', { class: 'hub-card-count' }, String(props.count)),
      ])
  },
})

let cachedItems: ShotItem[] = []
export function syncPaletteCache(items: ShotItem[]): void {
  cachedItems = items
}

const routes: DomainRoute[] = [
  { name: 'screenshot-library', path: '', component: ScreenshotsPage },
  { name: 'screenshot-pin', path: 'pin', component: PinPage },
  { name: 'screenshot-overlay', path: 'overlay', component: OverlayPage },
]

export const screenshotModule: DomainModule = {
  id: 'screenshot',
  title: '截图',
  routes,
  hubCard: HubCard,
  commands: [{ cmd: '/screenshot', label: '打开截图库', to: '/screenshot' }],

  palette: {
    search(query: string): PaletteItem[] {
      const q = query.trim().toLowerCase()
      if (q === '截图' || q === 'screenshot') {
        return [
          {
            id: 'screenshot:new',
            kind: 'action',
            title: '新建截图',
            subtitle: '冻结画面遮罩选区并原地标注',
            domain: 'screenshot',
          },
        ]
      }
      if (!q) return []
      return cachedItems
        .filter((it) => it.name.toLowerCase().includes(q) || it.day.includes(q))
        .slice(0, 5)
        .map<PaletteItem>((it) => ({
          id: `screenshot:${it.id}`,
          kind: 'entity',
          title: it.name,
          subtitle: it.day,
          domain: 'screenshot',
        }))
    },
  },

  installStore({ pinia }) {
    const store = useScreenshotStore(pinia)
    void store.load().then(() => syncPaletteCache(store.items))
  },

  async stats(): Promise<DomainStats> {
    try {
      return await ipc<DomainStats>('screenshot', 'stats')
    } catch {
      return { count: 0, status: 'idle' }
    }
  },
}

export { useScreenshotStore }
export type { ShotItem, DayGroup } from './store'
