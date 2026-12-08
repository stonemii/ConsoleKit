/**
 * 技能域模块（M3）：SkillHub 语义的 TS 重写完成——选举聚合 / installStatus / ?demo=。
 * 依赖红线（eslint 强制）：只准 import @ck/kernel 与 @ck/ui。
 */
import { defineComponent, h } from 'vue'
import { ipc } from '@ck/kernel'
import type { DomainModule, DomainRoute, DomainStats, PaletteItem } from '@ck/kernel'
import { SkillLibraryPage, SkillEditorPage } from './pages/loader'
import { useSkillStore, type IndexRow } from './store'

const HubCard = defineComponent({
  name: 'SkillHubCard',
  props: { count: { type: Number, required: true } },
  setup(props) {
    return () =>
      h('div', { class: 'hub-card' }, [
        h('div', { class: 'hub-card-title' }, '技能'),
        h('div', { class: 'hub-card-count' }, String(props.count)),
      ])
  },
})

let cachedSkills: IndexRow[] = []
export function syncPaletteCache(items: IndexRow[]): void {
  cachedSkills = items
}

const routes: DomainRoute[] = [
  { name: 'skill-library', path: '', component: SkillLibraryPage },
  { name: 'skill-editor', path: 'editor', component: SkillEditorPage },
]

export const skillModule: DomainModule = {
  id: 'skill',
  title: '技能',
  routes,
  hubCard: HubCard,
  commands: [{ cmd: '/skill', label: '打开技能库', to: '/skill' }],

  palette: {
    search(query: string): PaletteItem[] {
      const q = query.trim().toLowerCase()
      if (!q) return []
      return cachedSkills
        .filter((s) => s.name.toLowerCase().includes(q))
        .slice(0, 5)
        .map<PaletteItem>((s) => ({
          id: `skill:${s.id}`,
          kind: 'entity',
          title: s.name,
          subtitle: s.description || s.dir,
          domain: 'skill',
        }))
    },
  },

  installStore({ pinia }) {
    const store = useSkillStore(pinia)
    void store.load().then(() => syncPaletteCache(store.installPoints))
  },

  async stats(): Promise<DomainStats> {
    try {
      return await ipc<DomainStats>('skill', 'stats')
    } catch {
      return { count: 0, status: 'idle' }
    }
  },
}

export { useSkillStore }
