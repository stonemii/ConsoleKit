/**
 * 命令域模块（M1）：C-01/C-02 + R-01 三屏接真数据。
 * 依赖红线（eslint 强制）：只准 import @ck/kernel 与 @ck/ui。
 */
import { defineComponent, h } from 'vue'
import { ipc } from '@ck/kernel'
import type { DomainModule, DomainRoute, DomainStats, PaletteItem } from '@ck/kernel'
import { CommandLibraryPage, RunCenterPage, TerminalPage } from './pages/loader'
import { useCommandStore, type CommandRow } from './store'
import HubRuns from './components/HubRuns.vue'

const HubCard = defineComponent({
  name: 'CommandHubCard',
  props: { count: { type: Number, required: true } },
  setup(props) {
    return () =>
      h('div', { class: 'hub-card' }, [
        h('div', { class: 'hub-card-title' }, '命令'),
        h('div', { class: 'hub-card-count' }, String(props.count)),
      ])
  },
})

/** 模块级检索缓存：store.load 时同步，palette 不直接依赖 Pinia 活跃实例 */
let cachedItems: CommandRow[] = []
export function syncPaletteCache(items: CommandRow[]): void {
  cachedItems = items
}

const routes: DomainRoute[] = [
  { name: 'command-library', path: '', component: CommandLibraryPage },
  { name: 'command-runs', path: 'runs', component: RunCenterPage },
  { name: 'command-terminal', path: 'terminal', component: TerminalPage },
]

export const commandModule: DomainModule = {
  id: 'command',
  title: '命令',
  routes,
  hubCard: HubCard,
  // 首页「运行中 / 最近失败」是命令域的自我表达，壳只负责摆放
  hubSections: [HubRuns],
  commands: [
    { cmd: '/run', label: '打开运行中心', to: '/command/runs' },
    { cmd: '/failed', label: '运行中心 · 最近失败', to: { path: '/command/runs', query: { tab: 'failed' } } },
  ],

  palette: {
    search(query: string): PaletteItem[] {
      const q = query.trim().toLowerCase()
      if (!q) return []
      return cachedItems
        .filter((it) => it.name.toLowerCase().includes(q))
        .slice(0, 5)
        .map<PaletteItem>((it) => ({
          id: `command:${it.id}`,
          kind: 'entity',
          title: it.name,
          subtitle: it.workdir ?? undefined,
          domain: 'command',
        }))
    },
  },

  installStore({ pinia }) {
    // 提前实例化切片并预热数据（palette 缓存随之同步）
    const store = useCommandStore(pinia)
    void store.load().then(() => syncPaletteCache(store.items))
  },

  async stats(): Promise<DomainStats> {
    try {
      return await ipc<DomainStats>('command', 'stats')
    } catch {
      return { count: 0, status: 'idle' }
    }
  },
}

export { useCommandStore }
export type { CommandRow }
