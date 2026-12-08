/**
 * 剪藏域模块：把 ClippingsAPP 推到 Gitee / GitHub 的剪藏镜像读进 ConsoleKit。
 * 只读视图——回写会和手机端的整文件覆盖打架。
 */
import { defineComponent, h } from 'vue'
import { ipc } from '@ck/kernel'
import type { DomainModule, DomainRoute, DomainStats, PaletteItem } from '@ck/kernel'
import { ClippingsPage } from './pages/loader'
import { useClippingsStore, type ClipRow } from './store'

const HubCard = defineComponent({
  name: 'ClippingsHubCard',
  props: { count: { type: Number, required: true } },
  setup(props) {
    return () =>
      h('div', { class: 'hub-card' }, [
        h('div', { class: 'hub-card-title' }, '剪藏'),
        h('div', { class: 'hub-card-count' }, String(props.count)),
      ])
  },
})

let cachedItems: ClipRow[] = []
export function syncPaletteCache(items: ClipRow[]): void {
  cachedItems = items
}

const routes: DomainRoute[] = [{ name: 'clippings-library', path: '', component: ClippingsPage }]

export const clippingsModule: DomainModule = {
  id: 'clippings',
  title: '剪藏',
  routes,
  hubCard: HubCard,
  commands: [{ cmd: '/clippings', label: '打开剪藏库', to: '/clippings' }],

  palette: {
    search(query: string): PaletteItem[] {
      const q = query.trim().toLowerCase()
      if (!q) return []
      return cachedItems
        .filter(
          (it) =>
            it.title.toLowerCase().includes(q) ||
            it.domain.toLowerCase().includes(q) ||
            it.tags.some((t) => t.toLowerCase().includes(q))
        )
        .slice(0, 5)
        .map<PaletteItem>((it) => ({
          id: `clippings:${it.id}`,
          kind: 'entity',
          title: it.title || '(无标题)',
          subtitle: it.domain,
          domain: 'clippings',
        }))
    },
  },

  installStore({ pinia }) {
    const store = useClippingsStore(pinia)
    void store.load().then(() => syncPaletteCache(store.items))
  },

  async stats(): Promise<DomainStats> {
    try {
      return await ipc<DomainStats>('clippings', 'stats')
    } catch {
      return { count: 0, status: 'idle' }
    }
  },
}

export { useClippingsStore }
export type { ClipRow, TagRow, RepoConfig, SyncLog, RefreshResult } from './store'
