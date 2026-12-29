<script setup lang="ts">
/**
 * R-01 运行中心：统计带（运行中 / 今日失败）+ 运行中卡 + 历史。
 * 状态全部来自事件流（store.running / store.outputs / store.runs）。
 */
import { computed, onMounted, ref, watch } from 'vue'
import { useRoute, useRouter } from 'vue-router'
import { PageHeader, ConfirmDialog, ToastStack } from '@ck/ui'
import { useCommandStore } from '../store'
import type { CommandRow } from '../store'

const router = useRouter()
const route = useRoute()
const store = useCommandStore()
const confirmStop = ref<CommandRow | null>(null)
const toasts = ref<InstanceType<typeof ToastStack> | null>(null)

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
})

const runningCards = computed(() =>
  store.runningList.map(({ itemId, runId }) => ({
    item: store.items.find((it) => it.id === itemId),
    itemId,
    runId,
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
    const ok = await store.stop(it.id)
    toasts.value?.pushToast(
      ok
        ? { tone: 'success', title: `已终止「${it.name}」`, subtitle: '已杀死整个进程树（含子进程）' }
        : { tone: 'info', title: '该命令已不在运行' }
    )
  } catch (e) {
    toasts.value?.pushToast({ tone: 'error', title: '终止失败', subtitle: String(e) })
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
      </div>
      <div v-if="runningCards.length === 0" class="empty">当前没有任务在跑。去命令库启动一条。</div>
      <div v-for="card in runningCards" :key="card.runId" class="run-card">
        <div class="card-head">
          <span class="dot" />
          <span class="name">{{ card.item!.name }}</span>
        </div>
        <pre class="tail mono">{{ card.lines.join('\n') || '（等待输出…）' }}</pre>
        <div class="card-foot">
          <button class="btn ghost" type="button" @click="router.push('/command')">查看</button>
          <button class="btn danger" type="button" @click="confirmStop = card.item!">停止</button>
        </div>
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
      :detail="[`任务：${confirmStop?.name ?? ''}`, '方式：终止进程树（pipe 模式，M1）']"
      confirm-text="停止运行"
      danger
      @confirm="confirmStopYes"
      @cancel="confirmStop = null"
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
.run-card {
  border-radius: var(--ck-radius-l);
  background: var(--ck-panel);
  border: 1px solid var(--ck-line);
  padding: 12px 14px;
  display: flex;
  flex-direction: column;
  gap: 8px;
}
.card-head {
  display: flex;
  align-items: center;
  gap: 8px;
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
  margin: 0;
  padding: 8px 10px;
  min-height: 54px;
  border-radius: var(--ck-radius-m);
  background: #0e1116;
  color: #c9d1d9;
  font-size: 11px;
  line-height: 16px;
  white-space: pre-wrap;
  word-break: break-all;
}
.card-foot {
  display: flex;
  justify-content: flex-end;
  gap: 8px;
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
