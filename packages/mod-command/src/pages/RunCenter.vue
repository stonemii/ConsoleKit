<script setup lang="ts">
/**
 * R-01 运行中心：统计带（运行中 / 今日失败）+ 运行中卡 + 历史。
 * 状态全部来自事件流（store.running / store.outputs / store.runs）。
 */
import { computed, onMounted, ref, watch } from 'vue'
import { useRoute, useRouter } from 'vue-router'
import { PageHeader, ConfirmDialog, ToastStack } from '@ck/ui'
import { useCommandStore } from '../store'

const router = useRouter()
const route = useRoute()
const store = useCommandStore()
const confirmStop = ref<{ runId: number; name: string; mode: string } | null>(null)
const confirmStopAll = ref(false)
const toasts = ref<InstanceType<typeof ToastStack> | null>(null)

function openTerminal(runId: number) {
  void router.push({ path: '/command/terminal', query: { runId: String(runId) } })
}

/**
 * 三个视图：运行中 / 最近失败 / 全部历史。
 * 首页的「运行中心 →」落到运行中，「最近失败」落按需 tab=failed——
 * 命令库页头那两个入口也走同一套 query，这样四处的落点是一致的。
 */
type RunTab = 'running' | 'failed' | 'all'
const activeTab = ref<RunTab>('running')

function readTab(): RunTab {
  const t = String(route.query.tab ?? '')
  return t === 'failed' || t === 'all' ? (t as RunTab) : 'running'
}
activeTab.value = readTab()
watch(
  () => route.query.tab,
  () => {
    activeTab.value = readTab()
  }
)

function switchTab(t: RunTab) {
  activeTab.value = t
  void router.replace({ path: '/command/runs', query: t === 'running' ? {} : { tab: t } })
}

onMounted(async () => {
  await store.init()
  for (const r of store.runningList) void store.syncRunOutput(r.runId)
  await store.loadOrphans()
})

const runningCards = computed(() =>
  store.runningList.map(({ itemId, runId }) => ({
    item: store.items.find((it) => it.id === itemId),
    itemId,
    runId,
    mode: store.runModes[runId] ?? 'pipe',
    lines: (store.outputs[runId] ?? []).slice(-3),
  })).filter((c) => c.item)
)

const historyRows = computed(() =>
  store.runs.slice(0, 50).map((r) => ({
    ...r,
    name: store.items.find((it) => it.id === r.itemId)?.name ?? r.name ?? `#${r.itemId}`,
  }))
)

/** 失败记录（最近在前），点一行回命令库选中那条命令 */
const failedRows = computed(() => store.failedList)

async function confirmStopYes() {
  const it = confirmStop.value
  confirmStop.value = null
  if (!it) return
  try {
    const ok = await store.stopRun(it.runId)
    toasts.value?.pushToast(
      ok
        ? { tone: 'success', title: `已终止「${it.name}」`, subtitle: '已杀死整个进程树（含子进程）' }
        : { tone: 'info', title: '该会话已结束' }
    )
  } catch (e) {
    toasts.value?.pushToast({ tone: 'error', title: '终止失败', subtitle: String(e) })
  }
}

async function confirmStopAllYes() {
  confirmStopAll.value = false
  const n = store.runningList.length
  try {
    await store.stopAll()
    toasts.value?.pushToast({
      tone: 'success',
      title: n > 0 ? `已停止 ${n} 个会话` : '没有运行中的会话',
      subtitle: '已终止全部运行中的进程树（含子进程）',
    })
  } catch (e) {
    toasts.value?.pushToast({ tone: 'error', title: '停止全部失败', subtitle: String(e) })
  }
}

async function stopOrphanRun(runId: number, name: string) {
  try {
    await store.stopOrphan(runId)
    toasts.value?.pushToast({ tone: 'success', title: `已停止遗留进程「${name}」` })
  } catch (e) {
    toasts.value?.pushToast({ tone: 'error', title: '停止失败', subtitle: String(e) })
  }
}

function fmtTime(ms: number | null): string {
  if (!ms) return '—'
  const d = new Date(ms * 1000)
  const hm = `${String(d.getHours()).padStart(2, '0')}:${String(d.getMinutes()).padStart(2, '0')}`
  return `${d.getMonth() + 1}/${d.getDate()} ${hm}`
}
</script>

<template>
  <div class="runs-page">
    <PageHeader
      title="运行中心"
      :count="`${store.runningList.length} 个运行中 · ${store.failedList.length} 条失败`"
      back-label="工作台"
      @back="router.push('/')"
    >
      <template #actions>
        <button class="btn ghost" type="button" @click="router.push('/command')">返回命令库</button>
      </template>
    </PageHeader>

    <!-- 统计带：点一下就切到对应视图 -->
    <div class="tabs">
      <button class="tab" :class="{ on: activeTab === 'running' }" type="button" @click="switchTab('running')">
        运行中 <span class="tab-n">{{ store.runningList.length }}</span>
      </button>
      <button
        class="tab"
        :class="{ on: activeTab === 'failed', bad: store.failedList.length > 0 }"
        type="button"
        @click="switchTab('failed')"
      >
        最近失败 <span class="tab-n">{{ store.failedList.length }}</span>
      </button>
      <button class="tab" :class="{ on: activeTab === 'all' }" type="button" @click="switchTab('all')">
        全部历史 <span class="tab-n">{{ store.runs.length }}</span>
      </button>
      <span class="spacer" />
      <span class="today">今日失败 {{ store.todayFailures }}</span>
    </div>

    <!-- 运行中 -->
    <section v-if="activeTab === 'running'" class="section">
      <div class="section-head">
        <h3>运行中</h3>
        <span class="count">{{ store.runningList.length }}</span>
        <span class="spacer" />
        <button
          v-if="store.runningList.length > 0"
          class="btn ghost stop-all"
          type="button"
          @click="confirmStopAll = true"
        >
          全部停止
        </button>
      </div>
      <div v-if="runningCards.length === 0" class="empty">当前没有任务在跑。去命令库启动一条。</div>
      <!-- 窗口式卡片网格：一屏统一管理多个会话，点击整张卡片进入对应终端 -->
      <div v-else class="run-grid">
        <div
          v-for="card in runningCards"
          :key="card.runId"
          class="run-card"
          role="button"
          tabindex="0"
          @click="openTerminal(card.runId)"
          @keydown.enter.self="openTerminal(card.runId)"
        >
          <div class="win-bar">
            <span class="dot" />
            <span class="win-title">{{ card.item!.name }}</span>
            <span class="win-tag">{{ card.mode === 'pty' ? '交互' : '管道' }}</span>
          </div>
          <pre class="tail mono">{{ card.lines.join('\n') || '（等待输出…）' }}</pre>
          <div class="win-foot">
            <span class="win-id mono">#{{ card.runId }}</span>
            <span class="win-hint">点击进入终端</span>
            <button
              class="win-btn danger"
              type="button"
              title="关闭此会话（终止进程树）"
              @click.stop="confirmStop = { runId: card.runId, name: card.item!.name, mode: card.mode }"
            >
              关闭
            </button>
          </div>
        </div>
      </div>
    </section>

    <!-- 上次退出遗留的运行：进程可能仍在跑，可按 pid 手动停止 -->
    <section v-if="activeTab === 'running' && store.orphans.length > 0" class="section">
      <div class="section-head">
        <h3>上次退出遗留</h3>
        <span class="count">{{ store.orphans.length }}</span>
      </div>
      <div v-for="o in store.orphans" :key="o.id" class="orphan-row">
        <span class="dot warn" />
        <span class="h-name">{{ o.name }}</span>
        <span class="orphan-meta mono">#{{ o.id }} · pid {{ o.pid }} · {{ o.mode === 'pty' ? '交互' : '管道' }}</span>
        <button class="mini danger" type="button" @click="stopOrphanRun(o.id, o.name)">停止进程</button>
      </div>
    </section>

    <!-- 最近失败 -->
    <section v-if="activeTab === 'failed'" class="section">
      <div class="section-head">
        <h3>最近失败</h3>
        <span class="count">最近 {{ failedRows.length }} 条</span>
      </div>
      <div v-if="failedRows.length === 0" class="empty">最近没有失败的命令。</div>
      <div
        v-for="r in failedRows"
        :key="r.id"
        class="fail-row"
        @click="router.push({ path: '/command', query: { select: String(r.itemId) } })"
      >
        <span class="dot bad" />
        <span class="h-time mono">{{ fmtTime(r.finishedAt ?? r.startedAt) }}</span>
        <span class="h-name">{{ r.name }}</span>
        <span class="h-exit mono bad">退出 {{ r.exitCode }}</span>
        <span class="go">查看 →</span>
      </div>
    </section>

    <!-- 历史 -->
    <section v-if="activeTab === 'all'" class="section">
      <div class="section-head">
        <h3>历史</h3>
        <span class="count">最近 {{ historyRows.length }} 次</span>
      </div>
      <div class="history">
        <div
          v-for="r in historyRows"
          :key="r.id"
          class="hrow"
          :class="{ failed: r.exitCode !== null && r.exitCode !== 0 }"
        >
          <span class="h-time mono">{{ fmtTime(r.startedAt) }}</span>
          <span class="h-name">{{ r.name }}</span>
          <span class="h-exit mono" :class="{ ok: r.exitCode === 0, bad: r.exitCode !== null && r.exitCode !== 0 }">
            {{ r.exitCode === null ? '运行中' : `退出 ${r.exitCode}` }}
          </span>
        </div>
        <div v-if="historyRows.length === 0" class="empty">还没有运行记录。</div>
      </div>
    </section>

    <!-- F-01 停止确认框：回显对象与后果（brief §5.2） -->
    <ConfirmDialog
      :open="confirmStop !== null"
      :title="`停止 ${confirmStop?.name ?? ''}？`"
      :description="`这会终止「${confirmStop?.name ?? ''}」及其全部子进程。已写入磁盘的文件不会回滚。`"
      :detail="[`任务：${confirmStop?.name ?? ''}`, `会话：#${confirmStop?.runId ?? ''}`, `方式：终止进程树（${confirmStop?.mode === 'pty' ? 'PTY 交互' : '管道'}模式）`]"
      confirm-text="停止运行"
      danger
      @confirm="confirmStopYes"
      @cancel="confirmStop = null"
    />
    <ConfirmDialog
      :open="confirmStopAll"
      title="停止全部运行中的会话？"
      :description="`这会终止全部 ${store.runningList.length} 个运行中会话及其子进程。已写入磁盘的文件不会回滚。`"
      :detail="runningCards.map((c) => `#${c.runId} ${c.item!.name}`)"
      confirm-text="全部停止"
      danger
      @confirm="confirmStopAllYes"
      @cancel="confirmStopAll = false"
    />
    <ToastStack ref="toasts" />
  </div>
</template>

<style scoped>
.runs-page {
  display: flex;
  flex-direction: column;
  gap: 18px;
  height: 100%;
  overflow: auto;
}
/* 视图切换：capsule 分段控件，与全站按钮风格一致 */
.tabs {
  display: flex;
  align-items: center;
  gap: 6px;
}
.tab {
  height: 28px;
  padding: 0 12px;
  border-radius: 999px;
  border: 1px solid var(--ck-line);
  background: var(--ck-panel);
  color: var(--ck-on-surface-2);
  font-size: 12px;
  cursor: pointer;
}
.tab:hover {
  border-color: var(--ck-accent);
  color: var(--ck-accent);
}
.tab.on {
  background: var(--ck-accent-soft);
  border-color: var(--ck-accent);
  color: var(--ck-accent);
  font-weight: 600;
}
.tab.bad .tab-n {
  color: var(--ck-danger);
}
.tab-n {
  margin-left: 4px;
  font-size: 11px;
  color: var(--ck-on-surface-3);
}
.tabs .spacer {
  flex: 1;
}
.today {
  font-size: 11px;
  color: var(--ck-on-surface-3);
}
/* 失败行：时间 / 名称 / 退出码 / 跳转 */
.fail-row {
  display: flex;
  align-items: center;
  gap: 10px;
  padding: 10px 12px;
  border-radius: var(--ck-radius-m);
  border: 1px solid var(--ck-line);
  background: var(--ck-panel);
  font-size: 12px;
  cursor: pointer;
}
.fail-row:hover {
  border-color: var(--ck-accent);
}
.dot.bad {
  background: var(--ck-danger);
}
.fail-row .h-name {
  flex: 1;
  min-width: 0;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
  color: var(--ck-on-surface);
}
.fail-row .h-exit.bad {
  color: var(--ck-danger);
}
.fail-row .go {
  font-size: 11px;
  color: var(--ck-on-surface-3);
}
.label {
  font-size: 11px;
  color: var(--ck-on-surface-3);
}
.value {
  font-size: 22px;
  line-height: 26px;
  font-weight: 500;
}
.value.danger {
  color: var(--ck-danger);
}
.section {
  display: flex;
  flex-direction: column;
  gap: 10px;
}
.section-head {
  display: flex;
  align-items: center;
  gap: 8px;
}
.section-head h3 {
  margin: 0;
  font-size: 13px;
  font-weight: 600;
}
.count {
  font-size: 11px;
  color: var(--ck-on-surface-3);
}
.section-head .spacer {
  flex: 1;
}
.stop-all {
  height: 26px;
  padding: 0 10px;
  font-size: 11px;
}
/* 窗口式卡片网格：每张卡片是一扇会话窗口，点卡片进终端，右下角可单独关闭 */
.run-grid {
  display: grid;
  grid-template-columns: repeat(auto-fill, minmax(300px, 1fr));
  gap: 12px;
  align-items: start;
}
.run-card {
  display: flex;
  flex-direction: column;
  height: 196px;
  overflow: hidden;
  border-radius: var(--ck-radius-l);
  background: var(--ck-panel);
  border: 1px solid var(--ck-line);
  cursor: pointer;
  transition: border-color 0.15s ease, box-shadow 0.15s ease, transform 0.15s ease;
}
.run-card:hover,
.run-card:focus-visible {
  outline: none;
  border-color: var(--ck-accent);
  box-shadow: 0 6px 18px rgba(0, 0, 0, 0.16);
  transform: translateY(-1px);
}
/* 窗口标题栏：三点装饰 + 名称 + 模式标签 */
.win-bar {
  flex: none;
  display: flex;
  align-items: center;
  gap: 8px;
  height: 34px;
  padding: 0 10px 0 12px;
  border-bottom: 1px solid var(--ck-line);
  background: var(--ck-surface-2, var(--ck-panel));
}
.win-title {
  flex: 1;
  min-width: 0;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
  font-size: 12.5px;
  font-weight: 500;
  color: var(--ck-on-surface);
}
.win-tag {
  flex: none;
  padding: 1px 6px;
  border-radius: 999px;
  border: 1px solid var(--ck-line);
  font-size: 10px;
  color: var(--ck-on-surface-3);
}
.win-foot {
  flex: none;
  display: flex;
  align-items: center;
  gap: 8px;
  height: 38px;
  padding: 0 10px 0 12px;
  border-top: 1px solid var(--ck-line);
}
.win-id {
  font-size: 10px;
  color: var(--ck-on-surface-3);
}
.win-hint {
  flex: 1;
  text-align: right;
  font-size: 10px;
  color: var(--ck-on-surface-3);
}
.win-btn {
  flex: none;
  height: 24px;
  padding: 0 10px;
  border-radius: 6px;
  border: 1px solid var(--ck-line);
  background: transparent;
  color: var(--ck-on-surface-2);
  font-size: 11px;
  cursor: pointer;
}
.win-btn:hover {
  border-color: var(--ck-accent);
  color: var(--ck-accent);
}
.win-btn.danger:hover {
  border-color: var(--ck-danger);
  color: var(--ck-danger);
}
.orphan-row {
  display: flex;
  align-items: center;
  gap: 10px;
  padding: 10px 12px;
  border-radius: var(--ck-radius-m);
  border: 1px solid var(--ck-line);
  background: var(--ck-panel);
  font-size: 12px;
}
.orphan-meta {
  font-size: 10px;
  color: var(--ck-on-surface-3);
}
.dot.warn {
  background: var(--ck-warning, #d99a2b);
}
.dot {
  width: 6px;
  height: 6px;
  border-radius: 3px;
  background: var(--ck-success);
}
.name {
  font-size: 13px;
  font-weight: 500;
}
.tail {
  flex: 1;
  min-height: 0;
  margin: 0;
  padding: 9px 12px;
  background: #0e1116;
  color: #c9d1d9;
  font-size: 11px;
  line-height: 16px;
  white-space: pre-wrap;
  word-break: break-all;
  overflow: hidden;
}
.history {
  border-radius: var(--ck-radius-l);
  background: var(--ck-panel);
  border: 1px solid var(--ck-line);
  overflow: hidden;
}
.hrow {
  display: flex;
  align-items: center;
  gap: 14px;
  height: 40px;
  padding: 0 14px;
  border-bottom: 1px solid var(--ck-line);
  position: relative;
}
.hrow:last-child {
  border-bottom: none;
}
.hrow.failed::before {
  content: '';
  position: absolute;
  left: 0;
  top: 0;
  bottom: 0;
  width: 2px;
  background: var(--ck-danger);
}
.h-time {
  width: 96px;
  flex: none;
  font-size: 11px;
  color: var(--ck-on-surface-3);
}
.h-name {
  flex: 1;
  min-width: 0;
  font-size: 13px;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.h-exit {
  font-size: 11px;
  color: var(--ck-on-surface-3);
}
.h-exit.ok {
  color: var(--ck-on-surface-3);
}
.h-exit.bad {
  color: var(--ck-danger);
}
.mono {
  font-family: var(--ck-mono);
}
.empty {
  padding: 20px 0;
  text-align: center;
  color: var(--ck-on-surface-3);
  font-size: 12px;
}
</style>
