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
  /** 运行模式：'pipe' 管道只读 / 'pty' 交互式伪终端（可输入） */
  runMode?: string | null
  envProfileId: number | null
}

export interface OrphanRun {
  id: number
  itemId: number
  name: string
  startedAt: number | null
  pid: number | null
  mode: string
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
  /** PTY 未换行的当前行刷新：替换上一条输出而不是追加 */
  replace?: boolean
}

export interface OutputLine {
  runId: number
  stream: 'out' | 'err' | 'pty'
  line: string
}

/** PTY 原始字节块（base64）：xterm 完整终端仿真用，保留 ANSI/光标控制序列 */
export interface PtyRawPayload {
  runId: number
  seq: number
  data: string
}

/** 进入终端页时的后端原始流快照（seq 用于与实时事件去重） */
export interface PtyRawSnapshot {
  runId: number
  startSeq: number
  endSeq: number
  data: string
}

/**
 * PTY 原始流的中转站（不放进 Pinia state：全屏 TUI 每秒几十块，放进响应式会拖垮性能）。
 * rawPending 缓存尚未被终端页消费的块（重进页面/拉取快照期间到达的事件），避免丢块。
 */
const rawPending = new Map<number, PtyRawPayload[]>()
const rawListeners = new Map<number, Set<(p: PtyRawPayload) => void>>()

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
    /** itemId → 运行中 runId 列表（同一命令可并发多个实例） */
    running: {} as Record<number, number[]>,
    /** 上次退出遗留、尚未收尾的运行（可按 pid 手动停止） */
    orphans: [] as OrphanRun[],
    /** 批量执行选择集 + 链进度（C-01 底部操作条） */
    batch: {
      selected: [] as number[],
      chain: null as ChainProgress | null,
    },
    loading: false,
  }),

  getters: {
    runningList(state): Array<{ itemId: number; runId: number }> {
      const out: Array<{ itemId: number; runId: number }> = []
      for (const [itemId, ids] of Object.entries(state.running)) {
        for (const runId of ids ?? []) out.push({ itemId: Number(itemId), runId })
      }
      return out
    },
    runIdsOf(state) {
      return (itemId: number): number[] => state.running[itemId] ?? []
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
      return (itemId: number): boolean => (state.running[itemId]?.length ?? 0) > 0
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
      runMode?: string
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

    async run(item: CommandRow, params?: Record<string, string>, pty?: boolean) {
      // 允许同一命令并发多实例（如多个 claude 会话）；模式未指定时跟随命令配置
      const usePty = pty ?? item.runMode === 'pty'
      // 先确保输出事件订阅完成，再启动进程：否则首几行输出会在订阅前发掉
      await this.ensureEvents()
      const r = await ipc<{ runId: number }>('command', 'run', {
        id: item.id,
        params: params ?? {},
        pty: usePty,
      })
      const list = (this.running[item.id] ??= [])
      if (!list.includes(r.runId)) list.push(r.runId)
      // ??= 不能写成 = []：进程可能在 ipc 往返期间就吐了几行，
      // 直接覆盖会把先到的输出抹掉（表现就是「运行了但没有任何输出」）。
      this.outputs[r.runId] ??= []
      this.runModes[r.runId] = usePty ? 'pty' : 'pipe'
      return r.runId
    },

    /** 补拉某次运行的后端输出缓冲（事件流之外兜底：晚订阅 / 重进终端页不丢输出） */
    async syncRunOutput(runId: number) {
      if (!runId) return
      try {
        const r = await ipc<{ runId: number; mode?: string; lines: OutputLine[] }>(
          'command',
          'run_output',
          { runId }
        )
        const fetched = (r.lines ?? []).map((l) =>
          l.stream === 'pty' ? stripAnsi(l.line) : l.line
        )
        const cur = this.outputs[runId] ?? []
        // 事件流已经收到更新（或等长）就保留现状；否则用后端完整缓冲覆盖
        if (fetched.length >= cur.length) this.outputs[runId] = fetched
        // 重进已结束的会话：runModes 里没有记录时从运行记录恢复，PTY 会话仍用 xterm 回放
        if (!this.runModes[runId] && r.mode) this.runModes[runId] = r.mode
      } catch {
        // 补拉失败不打断终端页；事件流仍会继续更新
      }
    },

    /** 订阅某次 PTY 运行的原始字节流（xterm 实时写入）；返回取消订阅函数 */
    attachPtyRaw(runId: number, fn: (p: PtyRawPayload) => void): () => void {
      let set = rawListeners.get(runId)
      if (!set) {
        set = new Set()
        rawListeners.set(runId, set)
      }
      set.add(fn)
      return () => {
        set!.delete(fn)
        if (set!.size === 0) rawListeners.delete(runId)
      }
    },

    /** 取出并清空某次运行缓存的原始块（只保留 seq > afterSeq 的，按序返回） */
    takePtyRawPending(runId: number, afterSeq: number): PtyRawPayload[] {
      const arr = rawPending.get(runId) ?? []
      rawPending.delete(runId)
      return arr.filter((p) => p.seq > afterSeq).sort((a, b) => a.seq - b.seq)
    },

    /** 拉取后端保存的 PTY 原始输出快照（重进/切换会话时回放历史） */
    async syncPtyRaw(runId: number): Promise<PtyRawSnapshot> {
      try {
        return await ipc<PtyRawSnapshot>('command', 'pty_raw', { runId })
      } catch {
        return { runId, startSeq: 0, endSeq: 0, data: '' }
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
      if (r.stopped) this.dropRun(runId)
      return !!r.stopped
    },

    /** 从本地运行态移除某个实例（后端 finished 事件与主动 stop 双保险） */
    dropRun(runId: number) {
      for (const [k, ids] of Object.entries(this.running)) {
        const i = ids.indexOf(runId)
        if (i >= 0) {
          ids.splice(i, 1)
          if (ids.length === 0) delete this.running[Number(k)]
        }
      }
    },

    /** 停止该命令的全部运行实例（列表行 ■ 按钮） */
    async stop(itemId: number): Promise<boolean> {
      const ids = [...(this.running[itemId] ?? [])]
      if (ids.length === 0) return false
      let any = false
      for (const id of ids) {
        try {
          if (await this.stopRun(id)) any = true
        } catch {
          // 单个实例已退出不影响继续停其余实例
        }
      }
      return any
    },

    /** 停止所有正在运行的本会话实例（退出确认 / 运行中心清空） */
    async stopAll(): Promise<number> {
      const r = await ipc<{ stopped: number }>('command', 'stop_all', {})
      this.running = {}
      return r.stopped ?? 0
    },

    /** 拉取上次退出遗留的运行记录 */
    async loadOrphans() {
      try {
        const r = await ipc<{ items: OrphanRun[] }>('command', 'orphan_runs', {})
        this.orphans = r.items ?? []
      } catch {
        this.orphans = []
      }
      return this.orphans
    },

    /** 手动停止一条遗留运行（按持久化 pid 杀进程树） */
    async stopOrphan(runId: number): Promise<boolean> {
      const r = await ipc<{ stopped: boolean }>('command', 'stop_orphan', { runId })
      this.orphans = this.orphans.filter((o) => o.id !== runId)
      return !!r.stopped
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
        const list = (this.running[p.itemId] ??= [])
        if (!list.includes(p.runId)) list.push(p.runId)
        this.outputs[p.runId] = this.outputs[p.runId] ?? []
        if (p.mode) this.runModes[p.runId] = p.mode
      })
      await listenTopic<OutputPayload>('command.run.output', (p) => {
        const lines = (this.outputs[p.runId] ??= [])
        const text = p.stream === 'pty' ? stripAnsi(p.line) : p.line
        if (p.replace && lines.length) lines[lines.length - 1] = text
        else lines.push(text)
        if (lines.length > 2000) lines.splice(0, lines.length - 2000)
      })
      await listenTopic<PtyRawPayload>('command.run.pty', (p) => {
        // 缓存在中转站（终端页可能正在切会话/拉快照），只保留最近 800 块避免长时间占内存
        const arr = rawPending.get(p.runId) ?? []
        arr.push(p)
        if (arr.length > 800) arr.splice(0, arr.length - 800)
        rawPending.set(p.runId, arr)
        const set = rawListeners.get(p.runId)
        if (set) {
          for (const fn of set) {
            try {
              fn(p)
            } catch {
              /* 单个订阅者异常不影响其他订阅者 */
            }
          }
        }
      })
      await listenTopic<FinishedPayload>('command.run.finished', (p) => {
        this.dropRun(p.runId)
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
