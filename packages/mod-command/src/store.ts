/**
 * 命令域状态切片（Pinia）。
 * 运行状态全部由事件流驱动（command.run.* / command.chain.*），不轮询。
 */
import { defineStore } from 'pinia'
import { ipc, isTauri, listenTopic } from '@ck/kernel'

export interface CommandRow {
  id: number
  name: string
  body: string
  category: string | null
  workdir: string | null
  dependsOn: number | null
  /** 运行 shell：'' 默认（win powershell / unix zsh）、cmd、powershell、zsh */
  shell: string | null
  /** 系统终端用哪个程序：'' 默认 / wt / cmd */
  terminal: string | null
  envProfileId: number | null
}

export interface CmdCategory {
  id: number
  name: string
  count: number
}

export interface EnvProfile {
  id: number
  name: string
  /** JSON 字符串：{"KEY":"VALUE"} */
  vars: string
}

export interface RunRow {
  id: number
  itemId: number
  name: string
  exitCode: number | null
  startedAt: number | null
  finishedAt: number | null
}

export interface ChainProgress {
  chainRun: number
  done: number
  total: number
  currentName: string
  running: boolean
  aborted?: boolean
}

interface ListPayload {
  items: CommandRow[]
  runs: RunRow[]
  envProfiles?: EnvProfile[]
}

interface RunPayload {
  runId: number
  itemId: number
  /** 'pty' 交互会话 / 'pipe' 管道执行 */
  mode?: string
}

interface OutputPayload {
  runId: number
  stream: 'out' | 'err' | 'pty'
  line: string
}

export interface OutputLine {
  runId: number
  stream: 'out' | 'err' | 'pty'
  line: string
}

interface FinishedPayload extends RunPayload {
  exitCode: number | null
}

/** ANSI 转义序列清洗（PTY 原始输出的最小处理；完整 xterm 渲染留给后续里程碑） */
export function stripAnsi(line: string): string {
  return line
    .replace(/\x1b\[[0-9;?]*[A-Za-z]/g, '')
    .replace(/\x1b\][^\x07]*(\x07|\x1b\\)/g, '')
    .replace(/\x1b[()][012AB]/g, '')
}

/** 事件订阅只注册一次；run()/init() 都会等它完成后再启动进程，避免首批输出事件丢在订阅前 */
let eventsPromise: Promise<void> | null = null

export const useCommandStore = defineStore('command', {
  state: () => ({
    items: [] as CommandRow[],
    envProfiles: [] as EnvProfile[],
    categories: [] as CmdCategory[],
    runs: [] as RunRow[],
    /** runId → 输出行（事件流累积，PTY 行已清洗 ANSI） */
    outputs: {} as Record<number, string[]>,
    /** runId → 'pty' | 'pipe'：终端页据此决定是否显示输入行 */
    runModes: {} as Record<number, string>,
    /** itemId → 运行中 runId */
    running: {} as Record<number, number>,
    /** 批量执行选择集 + 链进度（C-01 底部操作条） */
    batch: {
      selected: [] as number[],
      chain: null as ChainProgress | null,
    },
    loading: false,
  }),

  getters: {
    runningList(state): Array<{ itemId: number; runId: number }> {
      return Object.entries(state.running).map(([itemId, runId]) => ({
        itemId: Number(itemId),
        runId,
      }))
    },
    todayFailures(state): number {
      const today = new Date().setHours(0, 0, 0, 0)
      return state.runs.filter(
        (r) =>
          r.exitCode !== null &&
          r.exitCode !== 0 &&
          r.finishedAt !== null &&
          r.finishedAt * 1000 >= today
      ).length
    },
    /** 失败记录（最近在前）：命令库的「最近失败」入口与运行中心的失败视图共用 */
    failedList(state): RunRow[] {
      return state.runs.filter((r) => r.exitCode !== null && r.exitCode !== 0)
    },
    lastRunOf(state) {
      return (itemId: number): RunRow | undefined =>
        state.runs.find((r) => r.itemId === itemId)
    },
    isRunning(state) {
      return (itemId: number): boolean => itemId in state.running
    },
  },

  actions: {
    /** 确保事件订阅已注册（幂等；所有启动运行前也要先 await 它） */
    async ensureEvents() {
      if (!isTauri()) return
      if (!eventsPromise) eventsPromise = this.subscribeEvents()
      await eventsPromise
    },

    /** 页面 onMounted 调用；幂等 */
    async init() {
      await this.ensureEvents()
      await this.load()
    },

    async load() {
      this.loading = true
      try {
        const data = await ipc<ListPayload>('command', 'list')
      this.envProfiles = data.envProfiles ?? []
      await this.loadCategories()
        this.items = data.items
        this.runs = data.runs
      } catch {
        // 非 tauri 运行时静默（空态由 F-04 承接）
      } finally {
        this.loading = false
      }
    },

    async upsert(payload: {
      id?: number
      name: string
      body: string
      category?: string
      workdir?: string
      dependsOn?: number
      shell?: string
      terminal?: string
      envProfileId?: number
    }) {
      await ipc('command', 'upsert', payload as unknown as Record<string, unknown>)
      await this.load()
    },

    async remove(id: number) {
      await ipc('command', 'delete', { id })
      await this.load()
    },

    /** 无参数命令由列表行直接跑（brief C-01）；pty=true 开伪终端会话（R-02） */
    /** 环境配置保存（id 有则更新），vars 传对象 */
    async loadCategories() {
      const r = await ipc<{ categories: CmdCategory[] }>('command', 'cat_list')
      this.categories = r.categories ?? []
    },

    /** 分类新增 / 改名（改名会批量改写命令上的 category） */
    async catSave(payload: { id?: number; name: string; from?: string }) {
      await ipc('command', 'cat_save', payload as unknown as Record<string, unknown>)
      await this.load()
    },

    async catDelete(name: string) {
      await ipc('command', 'cat_delete', { name })
      await this.load()
    },

    /** 用系统终端打开该命令（用户可选） */
    async runExternal(id: number, params?: Record<string, string>) {
      await ipc('command', 'run_external', { id, params })
    },

    async envSave(payload: { id?: number; name: string; vars: Record<string, string> }) {
      await ipc('command', 'env_save', payload as unknown as Record<string, unknown>)
      await this.load()
    },

    async envDelete(id: number) {
      await ipc('command', 'env_delete', { id })
      await this.load()
    },

    /** 分类改名（to 为空 = 清空分类） */
    async categoryRename(from: string, to: string | null) {
      await ipc('command', 'category_rename', { from, to })
      await this.load()
    },

    async run(item: CommandRow, params?: Record<string, string>, pty = false) {
      const existing = this.running[item.id]
      if (existing != null) {
        throw new Error(`命令「${item.name}」已在运行中（#${existing}）`)
      }
      // 先确保输出事件订阅完成，再启动进程：否则首几行输出会在订阅前发掉
      await this.ensureEvents()
      const r = await ipc<{ runId: number }>('command', 'run', {
        id: item.id,
        params: params ?? {},
        pty,
      })
      this.running[item.id] = r.runId
      // ??= 不能写成 = []：进程可能在 ipc 往返期间就吐了几行，
      // 直接覆盖会把先到的输出抹掉（表现就是「运行了但没有任何输出」）。
      this.outputs[r.runId] ??= []
      this.runModes[r.runId] = pty ? 'pty' : 'pipe'
      return r.runId
    },

    /** 补拉某次运行的后端输出缓冲（事件流之外兜底：晚订阅 / 重进终端页不丢输出） */
    async syncRunOutput(runId: number) {
      if (!runId) return
      try {
        const r = await ipc<{ runId: number; lines: OutputLine[] }>('command', 'run_output', {
          runId,
        })
        const fetched = (r.lines ?? []).map((l) =>
          l.stream === 'pty' ? stripAnsi(l.line) : l.line
        )
        const cur = this.outputs[runId] ?? []
        // 事件流已经收到更新（或等长）就保留现状；否则用后端完整缓冲覆盖
        if (fetched.length >= cur.length) this.outputs[runId] = fetched
      } catch {
        // 补拉失败不打断终端页；事件流仍会继续更新
      }
    },

    async batchRun(failFast: boolean) {
      const ids = [...this.batch.selected]
      if (ids.length === 0) return
      await ipc('command', 'batch', { ids, failFast })
    },

    toggleSelect(id: number) {
      const i = this.batch.selected.indexOf(id)
      if (i >= 0) this.batch.selected.splice(i, 1)
      else this.batch.selected.push(id)
    },

    async stopRun(runId: number): Promise<boolean> {
      const r = await ipc<{ stopped: boolean }>('command', 'stop', { runId })
      return !!r.stopped
    },

    async stop(itemId: number): Promise<boolean> {
      const runId = this.running[itemId]
      if (runId == null) return false
      return await this.stopRun(runId)
    },

    async ptyInput(runId: number, data: string) {
      await ipc('command', 'pty_input', { runId, data })
    },

    async ptyResize(runId: number, rows: number, cols: number) {
      await ipc('command', 'pty_resize', { runId, rows, cols })
    },

    /** 解析 body 里的 ${var} 占位 → C-02 参数行 */
    paramsOf(item: CommandRow): string[] {
      const found = new Set<string>()
      for (const m of item.body.matchAll(/\$\{(\w+)\}/g)) found.add(m[1])
      return [...found]
    },

    /** C-02 预览：将要运行的完整命令（brief：写盘前让用户看清真实命令） */
    preview(item: CommandRow, params: Record<string, string>): string {
      let out = item.body
      for (const [k, v] of Object.entries(params)) {
        out = out.replaceAll(`\${${k}}`, v)
      }
      return out
    },

    async subscribeEvents() {
      await listenTopic<RunPayload>('command.run.started', (p) => {
        this.running[p.itemId] = p.runId
        this.outputs[p.runId] = this.outputs[p.runId] ?? []
        if (p.mode) this.runModes[p.runId] = p.mode
      })
      await listenTopic<OutputPayload>('command.run.output', (p) => {
        const lines = (this.outputs[p.runId] ??= [])
        lines.push(p.stream === 'pty' ? stripAnsi(p.line) : p.line)
        if (lines.length > 2000) lines.splice(0, lines.length - 2000)
      })
      await listenTopic<FinishedPayload>('command.run.finished', (p) => {
        delete this.running[p.itemId]
        const lines = (this.outputs[p.runId] ??= [])
        lines.push(p.exitCode === 0 ? '[退出 0]' : `[退出 ${p.exitCode}]`)
        void this.load()
      })
      await listenTopic<Omit<ChainProgress, 'running'>>('command.chain.progress', (p) => {
        this.batch.chain = { ...p, running: true }
      })
      await listenTopic<{ chainRun: number; aborted: boolean }>('command.chain.finished', (p) => {
        this.batch.chain = {
          chainRun: p.chainRun,
          done: this.batch.chain?.total ?? 0,
          total: this.batch.chain?.total ?? 0,
          currentName: this.batch.chain?.currentName ?? '',
          running: false,
          aborted: p.aborted,
        }
        this.batch.selected = []
        void this.load()
      })
    },
  },
})
