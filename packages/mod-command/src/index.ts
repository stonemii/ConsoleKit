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

/** installStore 时缓存的 store：退出守卫在壳的窗口事件里调用 */
let boundStore: ReturnType<typeof useCommandStore> | null = null

export const commandModule: DomainModule = {
  id: 'command',
  title: '命令',
  routes,
  hubCard: HubCard,
  // 首页「运行中 / 最近失败」是命令域的自我表达，壳只负责摆放
  hubSections: [HubRuns],
  commands: [{ cmd: '/run', label: '打开运行中心', to: '/command/runs' }],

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
    boundStore = store
    void store.load().then(() => syncPaletteCache(store.items))
  },

  quitGuard: () => ({
    prompt: () => {
      const n = boundStore?.runningList.length ?? 0
      if (!n) return null
      const names = [
        ...new Set(
          (boundStore?.runningList ?? []).map(
            (r) => boundStore?.items.find((it) => it.id === r.itemId)?.name ?? `#${r.itemId}`
          )
        ),
      ]
      return {
        title: `有 ${n} 个命令正在运行`,
        message:
          '退出 ConsoleKit 时可以同时停止它们；若选择仅退出，下次打开仍可在「运行中心」手动停止遗留进程。',
        detail: `运行中：${names.slice(0, 4).join('、')}${names.length > 4 ? ` 等 ${names.length} 条` : ''}`,
        stopLabel: '停止并退出',
      }
    },
    stopAll: async () => {
      await boundStore?.stopAll()
    },
  }),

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
