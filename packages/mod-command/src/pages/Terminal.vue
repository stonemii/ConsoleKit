<script setup lang="ts">
/**
 * R-02 终端（M1.5）：PTY 会话。
 * ⚠ brief 定稿：整屏写死深色、主题无关（暗色版与亮色版像素相同），唯一允许常驻深色的区域。
 * 路由 /command/terminal?runId=N；输入行逐行发送（回车），输出来自 command.run.output(stream=pty)。
 */
import { computed, nextTick, onBeforeUnmount, onMounted, ref, watch } from 'vue'
import { useRoute, useRouter } from 'vue-router'
import { PageHeader } from '@ck/ui'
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

const input = ref('')
const outEl = ref<HTMLElement | null>(null)
const autoScroll = ref(true)

onMounted(async () => {
  await store.init()
  if (!queryRunId.value && runId.value) {
    void router.replace({ path: '/command/terminal', query: { runId: String(runId.value) } })
  }
  if (runId.value) void store.ptyResize(runId.value, 24, 100)
  // 输出事件是 store 全局订阅的，这里只负责滚动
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

async function stopSession() {
  await store.stopRun(runId.value)
}
</script>

<template>
  <div class="terminal-page">
    <PageHeader :title="title || `会话 #${runId}`" back-label="命令" @back="router.push('/command')">
      <template #actions>
        <button class="btn ghost" type="button" @click="void store.ptyResize(runId, 24, 100)">重排</button>
        <button class="btn danger" type="button" @click="stopSession">停止</button>
      </template>
    </PageHeader>

    <div class="term" data-theme="dark">
      <div ref="outEl" class="out mono" @scroll="onScroll">
        <div v-for="(line, i) in lines" :key="i" class="line">{{ line }}</div>
        <div v-if="lines.length === 0" class="line muted">
          {{ runId ? '（等待输出…）' : '还没有运行记录：回到命令库按 ▶ 运行一条' }}
        </div>
      </div>
      <div v-if="isPty" class="input-row">
        <span class="prompt">$</span>
        <input
          v-model="input"
          class="mono"
          type="text"
          spellcheck="false"
          placeholder="输入命令，Enter 发送"
          @keydown.enter="send"
        />
      </div>
      <div v-else class="pipe-hint">
        管道模式：只读输出（批量运行走管道；单条命令的「运行」是可输入的伪终端）
      </div>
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
.input-row {
  display: flex;
  align-items: center;
  gap: 8px;
  height: 40px;
  flex: none;
  padding: 0 16px;
  background: #12151a;
  border-top: 1px solid #232a33;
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
.mono {
  font-family: var(--ck-mono);
}
</style>
