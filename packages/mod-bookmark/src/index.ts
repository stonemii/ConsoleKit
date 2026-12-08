/**
 * 书签域模块（M5）：浏览器书签的浏览、编辑、导出与 GitHub 备份。
 * 双向同步经 MV3 扩展（extensions/bookmark-bridge）调 chrome.bookmarks 完成。
 */
import { defineComponent, h } from 'vue'
import { ipc } from '@ck/kernel'
import type { DomainModule, DomainRoute, DomainStats, PaletteItem } from '@ck/kernel'
import { BookmarkPage } from './pages/loader'
import { useBookmarkStore, type ItemRow } from './store'

const HubCard = defineComponent({
  name: 'BookmarkHubCard',
  props: { count: { type: Number, required: true } },
  setup(props) {
    return () =>
      h('div', { class: 'hub-card' }, [
        h('div', { class: 'hub-card-title' }, '书签'),
        h('div', { class: 'hub-card-count' }, String(props.count)),
      ])
  },
})

let cachedItems: ItemRow[] = []
export function syncPaletteCache(items: ItemRow[]): void {
  cachedItems = items
}

const routes: DomainRoute[] = [{ name: 'bookmark-library', path: '', component: BookmarkPage }]

export const bookmarkModule: DomainModule = {
  id: 'bookmark',
  title: '书签',
  routes,
  hubCard: HubCard,
  commands: [{ cmd: '/bookmark', label: '打开书签库', to: '/bookmark' }],

  palette: {
    search(query: string): PaletteItem[] {
      const q = query.trim().toLowerCase()
      if (!q) return []
      return cachedItems
        .filter((it) => it.title.toLowerCase().includes(q) || it.url.toLowerCase().includes(q))
        .slice(0, 5)
        .map<PaletteItem>((it) => ({
          id: `bookmark:${it.id}`,
          kind: 'entity',
          title: it.title,
          subtitle: it.domain,
          domain: 'bookmark',
        }))
    },
  },

  installStore({ pinia }) {
    const store = useBookmarkStore(pinia)
    void store.load().then(() => syncPaletteCache(store.items))
  },

  async stats(): Promise<DomainStats> {
    try {
      return await ipc<DomainStats>('bookmark', 'stats')
    } catch {
      return { count: 0, status: 'idle' }
    }
  },
}

export { useBookmarkStore }
export type { ItemRow, FolderRow, BridgeStatus, RemoteInfo, BookmarkNode } from './store'
