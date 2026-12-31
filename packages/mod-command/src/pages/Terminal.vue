<script setup lang="ts">
/**
 * R-02 终端（M1.5）：运行输出视图。
 * ⚠ brief 定稿：整屏写死深色、主题无关（暗色版与亮色版像素相同），唯一允许常驻深色的区域。
 * 路由 /command/terminal?runId=N；输出来自 command:run:output 事件流，进入/切会话时再用
 * command__run_output 补拉后端缓冲，避免晚订阅或切页丢输出。
 * 命令默认走管道模式（只读实时输出）；保留 PTY 输入行代码以兼容显式交互模式。
 */
import { computed, nextTick, onBeforeUnmount, onMounted, ref, watch } from 'vue'
import { useRoute, useRouter } from 'vue-router'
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
/** PTY 会话才显示输入行；管道模式是只读输出 */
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
    void store.ptyResize(runId.value, 24, 100)
    await syncOutput(runId.value)
  }
  // 输出事件是 store 全局订阅的，这里只负责滚动与补拉兜底
})

watch(runId, (id) => {
  if (id) void syncOutput(id)
})

onBeforeUnmount(() => {
  // 离开页面不杀会话：任务继续跑，可从运行中心回来
})

watch(
  lines,
  async () => {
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

/** 发送控制键/转义序列（Ctrl+C 中断、Tab 补全、方向键等交互程序常用键） */
async function sendKey(seq: string) {
  if (!runId.value) return
  await store.ptyInput(runId.value, seq)
}

function switchSession(id: number) {
  void router.push({ path: '/command/terminal', query: { runId: String(id) } })
}

async function stopSession() {
  if (!runId.value) return
  try {
    const stopped = await store.stopRun(runId.value)
    if (stopped) {
      toasts.value?.pushToast({
        tone: 'success',
        title: '已终止运行',
        subtitle: '已杀死整个进程树（含子进程）',
      })
    } else {
      toasts.value?.pushToast({ tone: 'info', title: '会话已结束', subtitle: '没有正在运行的进程需要终止' })
    }
  } catch (e) {
    toasts.value?.pushToast({ tone: 'error', title: '终止失败', subtitle: String(e) })
  }
}
</script>

<template>
  <div class="terminal-page">
    <PageHeader :title="title || `会话 #${runId}`" back-label="命令" @back="router.push('/command')">
      <template #actions>
        <button class="btn ghost" type="button" @click="void store.ptyResize(runId, 24, 100)">重排</button>
        <button class="btn danger" type="button" :disabled="!isActive" @click="stopSession">停止</button>
      </template>
    </PageHeader>

    <div v-if="sessions.length > 1" class="sessions">
      <button
        v-for="s in sessions"
        :key="s.runId"
        class="session-tab"
        :class="{ on: s.runId === runId }"
        type="button"
        @click="switchSession(s.runId)"
      >
        <span class="tab-dot" />
        {{ s.name }}
        <span class="tab-id mono">#{{ s.runId }}</span>
      </button>
    </div>

    <div class="term" data-theme="dark">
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
  padding: 0 10px;
  border: 1px solid var(--ck-line);
  border-radius: 999px;
  background: var(--ck-panel);
  color: var(--ck-on-surface-2);
  font-size: 11px;
  cursor: pointer;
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
