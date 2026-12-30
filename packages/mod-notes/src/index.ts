/**
 * 记事本域模块：Markdown 笔记 + 多级分类 + 源码 / 实时预览 / 阅读三种视图。
 */
import { defineComponent, h } from 'vue'
import { ipc } from '@ck/kernel'
import type { DomainModule, DomainRoute, DomainStats, PaletteItem } from '@ck/kernel'
import { NotesPage } from './pages/loader'
import { useNotesStore, type NoteRow } from './store'

const HubCard = defineComponent({
  name: 'NotesHubCard',
  props: { count: { type: Number, required: true } },
  setup(props) {
    return () =>
      h('div', { class: 'hub-card' }, [
        h('div', { class: 'hub-card-title' }, '记事本'),
        h('div', { class: 'hub-card-count' }, String(props.count)),
      ])
  },
})

let cachedNotes: NoteRow[] = []
export function syncPaletteCache(items: NoteRow[]): void {
  cachedNotes = items
}

const routes: DomainRoute[] = [{ name: 'notes-library', path: '', component: NotesPage }]

export const notesModule: DomainModule = {
  id: 'notes',
  title: '记事本',
  routes,
  hubCard: HubCard,
  commands: [{ cmd: '/notes', label: '打开记事本', to: '/notes' }],

  palette: {
    search(query: string): PaletteItem[] {
      const q = query.trim().toLowerCase()
      if (!q) return []
      return cachedNotes
        .filter(
          (it) =>
            it.title.toLowerCase().includes(q) || it.content.toLowerCase().includes(q)
        )
        .slice(0, 6)
        .map<PaletteItem>((it) => ({
          id: `notes:${it.id}`,
          kind: 'entity',
          title: it.title || '(无标题笔记)',
          subtitle: it.content.replace(/\s+/g, ' ').slice(0, 48),
          domain: 'notes',
        }))
    },
  },

  installStore({ pinia }) {
    const store = useNotesStore(pinia)
    void store.load().then(() => syncPaletteCache(store.notes))
  },

  async stats(): Promise<DomainStats> {
    try {
      return await ipc<DomainStats>('notes', 'stats')
    } catch {
      return { count: 0, status: 'idle' }
    }
  },
}

export { useNotesStore }
export type { CategoryRow, NoteRow, ViewMode } from './store'
export { renderMarkdown, excerptOf } from './markdown'
