/**
 * MOD 管理域（v1：赛博朋克 2077）。
 *
 * 优先级语义与引擎一致：**数字小 = 靠前 = 优先**（CP2077 先加载者胜）。
 * 规格：docs/15-mod-manager.md
 */
import { defineComponent, h } from 'vue'
import { ipc } from '@ck/kernel'
import type { DomainModule, DomainRoute, DomainStats, PaletteItem } from '@ck/kernel'
import { GalleryPage, ModsPage } from './pages/loader'
import { useModsStore, type ModRow } from './store'

const HubCard = defineComponent({
  name: 'ModsHubCard',
  props: { count: { type: Number, required: true } },
  setup(props) {
    return () =>
      h('div', { class: 'hub-card' }, [
        h('div', { class: 'hub-card-title' }, 'MOD'),
        h('div', { class: 'hub-card-count' }, String(props.count)),
      ])
  },
})

let cached: ModRow[] = []
function syncCache(items: ModRow[]): void {
  cached = items
}

const routes: DomainRoute[] = [
  // 进模块的第一屏是游戏画廊
  { name: 'mods-gallery', path: '', component: GalleryPage },
  { name: 'mods-game', path: 'games/:gameId', component: ModsPage },
]

export const modsModule: DomainModule = {
  id: 'mods',
  title: 'MOD',
  routes,
  hubCard: HubCard,
  commands: [{ cmd: '/mods', label: '打开 MOD 管理', to: '/mods' }],

  palette: {
    search(query: string): PaletteItem[] {
      const q = query.trim().toLowerCase()
      if (!q) return []
      return cached
        .filter((it) => it.name.toLowerCase().includes(q) || it.author.toLowerCase().includes(q))
        .slice(0, 5)
        .map<PaletteItem>((it) => ({
          id: `mods:${it.id}`,
          kind: 'entity',
          title: it.name,
          subtitle: it.empty ? '空占位' : it.version || 'MOD',
          domain: 'mods',
        }))
    },
  },

  installStore({ pinia }) {
    const store = useModsStore(pinia)
    void store.load().then(() => syncCache(store.items))
  },

  async stats(): Promise<DomainStats> {
    try {
      return await ipc<DomainStats>('mods', 'stats')
    } catch {
      return { count: 0, status: 'idle' }
    }
  },
}

export { useModsStore }
export type { ModRow, CategoryRow, ModsSettings, ModsStatus, InstallKind } from './store'
