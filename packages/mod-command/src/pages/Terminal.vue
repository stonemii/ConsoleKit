<script setup lang="ts">
/**
 * R-02 终端（M1.5）：运行输出视图。
 * ⚠ brief 定稿：整屏写死深色、主题无关（暗色版与亮色版像素相同），唯一允许常驻深色的区域。
 * 路由 /command/terminal?runId=N；输出来自 command:run:output 事件流，进入/切会话时再用
 * command__run_output 补拉后端缓冲，避免晚订阅或切页丢输出。
 *
 * PTY 交互会话用 xterm.js 做完整终端仿真（颜色/光标定位/清屏重绘/TUI 如 claude）；
 * 管道模式仍是逐行只读输出。xterm 初始化失败时回退到旧的行式 + 输入栏兜底。
 */
import { computed, nextTick, onBeforeUnmount, onMounted, ref, watch } from 'vue'
import { useRoute, useRouter } from 'vue-router'
import { Terminal as XTerm } from '@xterm/xterm'
import { FitAddon } from '@xterm/addon-fit'
import '@xterm/xterm/css/xterm.css'
import { PageHeader, ToastStack } from '@ck/ui'
import { useCommandStore } from '../store'

const route = useRoute()
const router = useRouter()
const store = useCommandStore()

const queryRunId = computed(() => Number(route.query.runId ?? 0))
/**
 * 没带 runId 时接到最近一次运行。
 * 以前直接 `Number(... ?? 0)`：从菜单点进终端、或链接里 runId 丢了，
 * 页面就挂在一个永远拿不到输出的 runId=0 上，表现是「终端一片空白」。
 */
const runId = computed(() => (queryRunId.value > 0 ? queryRunId.value : (store.runs[0]?.id ?? 0)))
/** 会话名：优先从运行中映射找，已结束的从历史找 */
const item = computed(() => {
  const entry = store.runningList.find((e) => e.runId === runId.value)
  if (entry) return store.items.find((it) => it.id === entry.itemId) ?? null
  const run = store.runs.find((r) => r.id === runId.value)
  return run ? store.items.find((it) => it.id === run.itemId) ?? null : null
})
/**
 * 名称兜底：刚跑完那一瞬 runningList 已清、runs 还没刷回来，
 * 标题会从「启动开发服务器」闪成「会话 #42」。把最后解析到的名字留住。
 */
const lastName = ref('')
watch(
  item,
  (v) => {
    if (v?.name) lastName.value = v.name
  },
  { immediate: true }
)
const title = computed(() => item.value?.name ?? lastName.value ?? '')
const lines = computed(() => store.outputs[runId.value] ?? [])
/** PTY 会话走 xterm 完整终端仿真；管道模式是只读行输出 */
const isPty = computed(() => store.runModes[runId.value] === 'pty')

/** 当前所有活跃会话（用于多实例切换） */
const sessions = computed(() =>
  store.runningList.map((r) => ({
    ...r,
    name: store.items.find((it) => it.id === r.itemId)?.name ?? `#${r.itemId}`,
    mode: store.runModes[r.runId] ?? 'pipe',
  }))
)
const isActive = computed(() => sessions.value.some((s) => s.runId === runId.value))

// ---------------- xterm 完整终端仿真 ----------------
const termEl = ref<HTMLElement | null>(null)
/** xterm 初始化失败时退回行式视图 + 输入栏，不让页面完全空白 */
const xtermFailed = ref(false)
const xtermReady = ref(false)
let term: XTerm | null = null
let fitAddon: FitAddon | null = null
let unsubRaw: (() => void) | null = null
let resizeObs: ResizeObserver | null = null
let fitTimer: number | null = null
/** 已写入 xterm 的最后一个原始块 seq（与后端 buffer 快照去重） */
let lastSeq = 0
let mountedRunId = 0

function disposeXterm() {
  unsubRaw?.()
  unsubRaw = null
  resizeObs?.disconnect()
  resizeObs = null
  if (fitTimer !== null) {
    window.clearTimeout(fitTimer)
    fitTimer = null
  }
  term?.dispose()
  term = null
  fitAddon = null
  lastSeq = 0
  mountedRunId = 0
  xtermReady.value = false
}

/** base64 原始字节块 → xterm（传 Uint8Array，避免多字节 UTF-8 被截断损坏） */
function writeB64(b64: string) {
  if (!term || !b64) return
  try {
    const bin = atob(b64)
    const bytes = new Uint8Array(bin.length)
    for (let i = 0; i < bin.length; i++) bytes[i] = bin.charCodeAt(i)
    term.write(bytes)
  } catch {
    /* 单块解码异常不打断会话 */
  }
}

/** 按容器当前尺寸重排 xterm，并把新的 rows/cols 同步给后端 PTY（TUI 会收到窗口变化重绘） */
function fitAndResize(id: number) {
  if (!term || !fitAddon) return
  try {
    fitAddon.fit()
  } catch {
    /* 容器暂时不可见（切页/隐藏）时跳过 */
  }
  const rows = term.rows
  const cols = term.cols
  if (rows > 0 && cols > 0) void store.ptyResize(id, rows, cols).catch(() => {})
}

function scheduleFit(id: number) {
  if (fitTimer !== null) window.clearTimeout(fitTimer)
  fitTimer = window.setTimeout(() => {
    fitTimer = null
    fitAndResize(id)
  }, 80)
}

async function mountXterm(id: number) {
  if (!id) return
  if (term && mountedRunId === id) return
  disposeXterm()
  xtermFailed.value = false
  await store.ensureEvents()
  await nextTick()
  const host = termEl.value
  if (!host) return
  let t: XTerm
  let fit: FitAddon
  try {
    const mono = getComputedStyle(document.documentElement).getPropertyValue('--ck-mono').trim()
    t = new XTerm({
      cursorBlink: true,
      cursorStyle: 'bar',
      fontFamily: mono || "'Cascadia Mono', 'JetBrains Mono', Consolas, Menlo, monospace",
      fontSize: 13,
      lineHeight: 1.15,
      scrollback: 8000,
      convertEol: true,
      disableStdin: !isActive.value,
      theme: {
        background: '#0e1116',
        foreground: '#c9d1d9',
        cursor: '#c9d1d9',
        cursorAccent: '#0e1116',
        selectionBackground: '#2a3b55',
        black: '#484f58',
        red: '#ff7b72',
        green: '#7ee787',
        yellow: '#d29922',
        blue: '#79c0ff',
        magenta: '#d2a8ff',
        cyan: '#56d4dd',
        white: '#c9d1d9',
        brightBlack: '#6e7681',
        brightRed: '#ffa198',
        brightGreen: '#56d364',
        brightYellow: '#e3b341',
        brightBlue: '#a5d6ff',
        brightMagenta: '#e2c5ff',
        brightCyan: '#76e3ea',
        brightWhite: '#f0f6fc',
      },
    })
    fit = new FitAddon()
    t.loadAddon(fit)
    t.open(host)
    try {
      fit.fit()
    } catch {
      /* 首次尺寸等下一帧 ResizeObserver 再对齐 */
    }
  } catch (e) {
    console.warn('[terminal] xterm 初始化失败，回退行式视图：', e)
    xtermFailed.value = true
    return
  }
  term = t
  fitAddon = fit
  mountedRunId = id
  xtermReady.value = false

  // 后端已统一应答 ConPTY 的 DSR（CSI 6n / CSI ?6n），这里吞掉 xterm 的自动应答，
  // 否则 PTY 会收到两份光标位置报告，被 shell 当成输入显示成乱码。
  try {
    t.parser.registerCsiHandler({ final: 'n' }, () => true)
    t.parser.registerCsiHandler({ prefix: '?', final: 'n' }, () => true)
  } catch {
    /* 旧版本没有 parser API 时忽略：后端仍会应答，最多多一次无害的报告 */
  }

  // 键盘输入（含方向键/Tab/Ctrl+C/粘贴等转义序列）原样写入 PTY
  t.onData((data) => {
    if (!isActive.value) return
    void store.ptyInput(id, data).catch(() => {})
  })

  // Ctrl+Shift+C / V 复制粘贴；普通 Ctrl+C 照常作为中断信号发给会话
  t.attachCustomKeyEventHandler((ev) => {
    if (ev.type !== 'keydown') return true
    const k = ev.key.toLowerCase()
    if (ev.ctrlKey && ev.shiftKey && k === 'c') {
      const sel = t.getSelection()
      if (sel) void navigator.clipboard?.writeText(sel).catch(() => {})
      return false
    }
    if (ev.ctrlKey && ev.shiftKey && k === 'v') {
      void navigator.clipboard
        ?.readText()
        .then((txt) => {
          if (txt) t.paste(txt)
        })
        .catch(() => {})
      return false
    }
    return true
  })

  resizeObs = new ResizeObserver(() => scheduleFit(id))
  resizeObs.observe(host)

  // 先拉后端保存的原始流快照（重进/切回会话时回放历史），再挂实时流并用 seq 去重
  const snap = await store.syncPtyRaw(id)
  if (term !== t) return
  lastSeq = snap.endSeq
  if (snap.data) writeB64(snap.data)
  xtermReady.value = true
  unsubRaw = store.attachPtyRaw(id, (p) => {
    if (p.seq <= lastSeq) return
    lastSeq = p.seq
    writeB64(p.data)
  })
  // 快照拉取期间到达、已缓存在 store 的块补上
  for (const p of store.takePtyRawPending(id, lastSeq)) {
    if (p.seq <= lastSeq) continue
    lastSeq = p.seq
    writeB64(p.data)
  }
  fitAndResize(id)
  try {
    t.focus()
  } catch {
    /* 焦点被其他弹层抢走时不强求 */
  }
}

function syncTerminalView() {
  if (isPty.value && !xtermFailed.value) {
    void mountXterm(runId.value)
  } else {
    disposeXterm()
  }
}

watch([isPty, runId, termEl, xtermFailed], syncTerminalView, { flush: 'post' })
watch(isActive, (v) => {
  if (term) term.options.disableStdin = !v
})

/** 重排：xterm 按容器重新 fit 并对齐 PTY 尺寸 */
function refit() {
  if (isPty.value && term) {
    fitAndResize(runId.value)
  } else if (runId.value) {
    void store.ptyResize(runId.value, 24, 100)
  }
}

// ---------------- 行式视图（管道模式 / xterm 兜底） ----------------
const input = ref('')
const outEl = ref<HTMLElement | null>(null)
const autoScroll = ref(true)
const toasts = ref<InstanceType<typeof ToastStack> | null>(null)

/** 进入/切换会话时先从后端补拉已产生的输出，避免事件订阅前/切页期间的行丢失 */
async function syncOutput(id: number) {
  if (id) await store.syncRunOutput(id)
}

onMounted(async () => {
  await store.init()
  if (!queryRunId.value && runId.value) {
    void router.replace({ path: '/command/terminal', query: { runId: String(runId.value) } })
  }
  if (runId.value) {
    await syncOutput(runId.value)
  }
  syncTerminalView()
})

watch(runId, (id) => {
  if (id) void syncOutput(id)
})

onBeforeUnmount(() => {
  // 离开页面不杀会话：任务继续跑，可从运行中心回来
  disposeXterm()
})

watch(
  lines,
  async () => {
    if (isPty.value && !xtermFailed.value) return
    if (!autoScroll.value) return
    await nextTick()
    if (outEl.value) outEl.value.scrollTop = outEl.value.scrollHeight
  },
  { deep: true }
)

function onScroll() {
  if (!outEl.value) return
  const el = outEl.value
  autoScroll.value = el.scrollHeight - el.scrollTop - el.clientHeight < 40
}

async function send() {
  const data = input.value
  if (!data) return
  await store.ptyInput(runId.value, data + '\r')
  input.value = ''
}

/** 兜底输入栏的控制键（xterm 不可用时的降级路径） */
async function sendKey(seq: string) {
  if (!runId.value) return
  await store.ptyInput(runId.value, seq)
}

function switchSession(id: number) {
  void router.push({ path: '/command/terminal', query: { runId: String(id) } })
}

/** 关闭单个会话：终止对应进程树并从标签栏移除；关的是当前会话时自动切到下一个活跃会话 */
async function closeSession(id: number) {
  const name = sessions.value.find((s) => s.runId === id)?.name ?? `#${id}`
  try {
    const stopped = await store.stopRun(id)
    // 双保险：即便后端已无活跃进程，也要从本地运行态移除，标签立即消失
    store.dropRun(id)
    if (id === runId.value) {
      const next = sessions.value.find((s) => s.runId !== id)
      if (next) {
        void router.replace({ path: '/command/terminal', query: { runId: String(next.runId) } })
      }
    }
    toasts.value?.pushToast(
      stopped
        ? { tone: 'success', title: `已关闭会话「${name}」`, subtitle: '已杀死整个进程树（含子进程）' }
        : { tone: 'info', title: `会话「${name}」已结束`, subtitle: '没有正在运行的进程需要终止' }
    )
  } catch (e) {
    toasts.value?.pushToast({ tone: 'error', title: '关闭会话失败', subtitle: String(e) })
  }
}

async function stopSession() {
  if (!runId.value) return
  await closeSession(runId.value)
}

/** 一次性停止全部活跃会话（多个 claude 实例等） */
async function stopAllSessions() {
  const n = sessions.value.length
  if (n === 0) return
  try {
    const stopped = await store.stopAll()
    toasts.value?.pushToast({
      tone: 'success',
      title: `已停止全部会话${stopped ? `（${stopped}/${n}）` : ''}`,
      subtitle: '已杀死所有会话的进程树（含子进程）',
    })
  } catch (e) {
    toasts.value?.pushToast({ tone: 'error', title: '停止全部失败', subtitle: String(e) })
  }
}
</script>

<template>
  <div class="terminal-page">
    <PageHeader :title="title || `会话 #${runId}`" back-label="命令" @back="router.push('/command')">
      <template #actions>
        <button class="btn ghost" type="button" title="按窗口大小重新适配终端尺寸" @click="refit">
          重排
        </button>
        <button
          v-if="sessions.length > 1"
          class="btn ghost"
          type="button"
          title="停止全部活跃会话"
          @click="stopAllSessions"
        >
          全部停止
        </button>
        <button class="btn danger" type="button" :disabled="!isActive" title="停止当前会话" @click="stopSession">
          停止当前
        </button>
      </template>
    </PageHeader>

    <div v-if="sessions.length > 0" class="sessions">
      <div
        v-for="s in sessions"
        :key="s.runId"
        class="session-tab"
        :class="{ on: s.runId === runId }"
        role="button"
        tabindex="0"
        @click="switchSession(s.runId)"
        @keydown.enter.self="switchSession(s.runId)"
      >
        <span class="tab-dot" />
        <span class="tab-name">{{ s.name }}</span>
        <span class="tab-id mono">#{{ s.runId }}</span>
        <button
          class="tab-close"
          type="button"
          :title="`关闭会话 #${s.runId}（终止进程）`"
          @click.stop="closeSession(s.runId)"
        >
          ×
        </button>
      </div>
    </div>

    <div class="term" data-theme="dark">
      <!-- PTY 会话：xterm 完整终端仿真 -->
      <div v-if="isPty && !xtermFailed" class="pty-wrap">
        <div ref="termEl" class="xterm-host" />
        <div v-if="!xtermReady" class="pty-loading">正在载入终端…</div>
      </div>

      <!-- 管道模式 / xterm 不可用时回退 -->
      <template v-else>
        <div ref="outEl" class="out mono" @scroll="onScroll">
          <div v-for="(line, i) in lines" :key="i" class="line">{{ line }}</div>
          <div v-if="lines.length === 0" class="line muted">
            {{ runId ? '（等待输出…）' : '还没有运行记录：回到命令库按 ▶ 运行一条' }}
          </div>
        </div>
        <div v-if="isPty" class="pty-bar">
          <div v-if="isActive" class="key-row">
            <button class="key-btn mono" type="button" title="中断（Ctrl+C）" @click="sendKey('\x03')">Ctrl+C</button>
            <button class="key-btn mono" type="button" title="Esc" @click="sendKey('\x1b')">Esc</button>
            <button class="key-btn mono" type="button" title="Tab 补全" @click="sendKey('\t')">Tab</button>
            <button class="key-btn mono" type="button" title="上方向键" @click="sendKey('\x1b[A')">↑</button>
            <button class="key-btn mono" type="button" title="下方向键" @click="sendKey('\x1b[B')">↓</button>
          </div>
          <div v-if="isActive" class="input-row">
            <span class="prompt">$</span>
            <input
              v-model="input"
              class="mono"
              type="text"
              spellcheck="false"
              autofocus
              placeholder="输入内容，Enter 发送到交互会话"
              @keydown.enter="send"
            />
          </div>
          <div v-else class="pty-hint">交互会话已结束。可回到命令库再开一个实例。</div>
        </div>
        <div v-else class="pipe-hint">
          管道模式：实时只读输出（已产生的输出会自动补拉，切页/重进不丢）
        </div>
      </template>

      <div v-if="isPty && !xtermFailed" class="pty-foot">
        <span class="pty-dot" :class="{ on: isActive }" />
        <span v-if="isActive">PTY 交互会话 · 点击终端后直接输入，支持颜色/光标/TUI（如 claude）· Ctrl+Shift+C/V 复制粘贴</span>
        <span v-else>会话已结束 · 以上为本次会话的终端回放（只读）</span>
      </div>
      <ToastStack ref="toasts" />
    </div>
  </div>
</template>

<style scoped>
.terminal-page {
  display: flex;
  flex-direction: column;
  gap: 0;
  height: 100%;
}
/* R-02 写死深色（brief 定稿：主题无关），不使用设计令牌 */
.term {
  flex: 1;
  min-height: 0;
  display: flex;
  flex-direction: column;
  background: #0e1116;
  border: 1px solid #232a33;
  border-radius: var(--ck-radius-l);
  overflow: hidden;
  position: relative;
}
.pty-wrap {
  position: relative;
  flex: 1;
  min-height: 0;
  display: flex;
  flex-direction: column;
  padding: 8px 10px 4px;
}
.xterm-host {
  flex: 1;
  min-height: 0;
  width: 100%;
}
.xterm-host :deep(.xterm) {
  height: 100%;
}
.xterm-host :deep(.xterm-viewport) {
  background: transparent !important;
  scrollbar-width: thin;
}
.pty-loading {
  position: absolute;
  inset: 0;
  display: grid;
  place-items: center;
  background: #0e1116;
  color: #6e7784;
  font-size: 12px;
}
.pty-foot {
  flex: none;
  display: flex;
  align-items: center;
  gap: 8px;
  padding: 7px 14px;
  border-top: 1px solid #232a33;
  background: #12151a;
  color: #8b95a3;
  font-size: 11px;
}
.pty-dot {
  flex: none;
  width: 6px;
  height: 6px;
  border-radius: 50%;
  background: #5a6472;
}
.pty-dot.on {
  background: #2f9e6b;
  box-shadow: 0 0 0 2px rgba(47, 158, 107, 0.18);
}
.out {
  flex: 1;
  min-height: 0;
  overflow: auto;
  padding: 14px 20px 10px;
  color: #c9d1d9;
  user-select: text;
}
.line {
  font-size: 12px;
  line-height: 20px;
  white-space: pre-wrap;
  word-break: break-all;
}
.line.muted {
  color: #6e7784;
}
.pty-bar {
  flex: none;
  background: #12151a;
  border-top: 1px solid #232a33;
}
.key-row {
  display: flex;
  align-items: center;
  gap: 6px;
  padding: 6px 16px 0;
  flex-wrap: wrap;
}
.key-btn {
  height: 22px;
  padding: 0 8px;
  border: 1px solid #2a323d;
  border-radius: 6px;
  background: #171c23;
  color: #9aa7b8;
  font-size: 10px;
  cursor: pointer;
}
.key-btn:hover {
  border-color: #3d6ed8;
  color: #e6edf3;
}
.pty-hint {
  padding: 10px 16px;
  color: #6e7784;
  font-size: 11px;
}
.input-row {
  display: flex;
  align-items: center;
  gap: 8px;
  height: 40px;
  flex: none;
  padding: 0 16px;
  background: #12151a;
}
.prompt {
  color: #7ee787;
  font-size: 12px;
}
.pipe-hint {
  flex: none;
  padding: 10px 16px;
  background: #12151a;
  border-top: 1px solid #232a33;
  color: #6e7784;
  font-size: 11px;
}
.input-row input {
  flex: 1;
  background: transparent;
  border: none;
  outline: none;
  color: #e6edf3;
  font-size: 12px;
}
.input-row input::placeholder {
  color: #4e5663;
}
.sessions {
  display: flex;
  gap: 6px;
  flex-wrap: wrap;
  padding-bottom: 8px;
  flex: none;
}
.session-tab {
  display: inline-flex;
  align-items: center;
  gap: 6px;
  height: 26px;
  padding: 0 4px 0 10px;
  border: 1px solid var(--ck-line);
  border-radius: 999px;
  background: var(--ck-panel);
  color: var(--ck-on-surface-2);
  font-size: 11px;
  cursor: pointer;
}
.tab-name {
  max-width: 160px;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.tab-close {
  display: inline-grid;
  place-items: center;
  width: 18px;
  height: 18px;
  padding: 0;
  border: none;
  border-radius: 50%;
  background: transparent;
  color: var(--ck-on-surface-3);
  font-size: 13px;
  line-height: 1;
  cursor: pointer;
}
.tab-close:hover {
  background: var(--ck-danger);
  color: #fff;
}
.session-tab.on {
  border-color: var(--ck-accent);
  background: var(--ck-accent-soft);
  color: var(--ck-accent);
}
.tab-dot {
  width: 5px;
  height: 5px;
  border-radius: 50%;
  background: #2f9e6b;
}
.tab-id {
  color: var(--ck-on-surface-3);
  font-size: 10px;
}
.mono {
  font-family: var(--ck-mono);
}
</style>
