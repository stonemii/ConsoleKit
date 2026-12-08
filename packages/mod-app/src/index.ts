/**
 * 应用域模块（M2 骨架）：A-01 图标网格 + A-02 编辑抽屉接真数据。
 * 依赖红线（eslint 强制）：只准 import @ck/kernel 与 @ck/ui。
 */
import { defineComponent, h } from 'vue'
import { ipc } from '@ck/kernel'
import type { DomainModule, DomainRoute, DomainStats, PaletteItem } from '@ck/kernel'
import { AppLibraryPage } from './pages/loader'
import HubQuickStart from './components/HubQuickStart.vue'
import { useAppStore, type AppRow } from './store'

const HubCard = defineComponent({
  name: 'AppHubCard',
  props: { count: { type: Number, required: true } },
  setup(props) {
    return () =>
      h('div', { class: 'hub-card' }, [
        h('div', { class: 'hub-card-title' }, '应用'),
        h('div', { class: 'hub-card-count' }, String(props.count)),
      ])
  },
})

/** 模块级检索缓存：store.load 时同步 */
let cachedItems: AppRow[] = []
export function syncPaletteCache(items: AppRow[]): void {
  cachedItems = items
}

const routes: DomainRoute[] = [{ name: 'app-library', path: '', component: AppLibraryPage }]

export const appModule: DomainModule = {
  id: 'app',
  title: '应用',
  routes,
  hubCard: HubCard,
  // 首页「快速启动」由本模块自己渲染：壳不需要知道应用域有收藏与启动
  hubSections: [HubQuickStart],
  commands: [{ cmd: '/app', label: '打开应用库', to: '/app' }],

  palette: {
    search(query: string): PaletteItem[] {
      const q = query.trim().toLowerCase()
      if (!q) return []
      return cachedItems
        .filter((it) => it.name.toLowerCase().includes(q))
        .slice(0, 5)
        .map<PaletteItem>((it) => ({
          id: `app:${it.id}`,
          kind: 'entity',
          title: it.name,
          subtitle: it.path,
          domain: 'app',
        }))
    },
  },

  installStore({ pinia }) {
    const store = useAppStore(pinia)
    void store.load().then(() => syncPaletteCache(store.items))
  },

  async stats(): Promise<DomainStats> {
    try {
      return await ipc<DomainStats>('app', 'stats')
    } catch {
      return { count: 0, status: 'idle' }
    }
  },
}

export { useAppStore }
export type { AppRow }
