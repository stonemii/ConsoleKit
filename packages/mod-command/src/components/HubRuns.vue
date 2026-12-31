<script setup lang="ts">
/**
 * 首页「运行中 | 最近失败」双列区块。
 *
 * 这是命令域自己的首页表达，壳不该去读 `commandStore.runningList`。
 * 通过 `hubSections` 装配，拔掉 mod-command 时整块消失，首页不留死链。
 */
import { computed } from 'vue'
import { useRouter } from 'vue-router'
import { useCommandStore } from '../store'

const router = useRouter()
const store = useCommandStore()

const runningRows = computed(() =>
  store.runningList.map((r) => ({
    ...r,
    name: store.items.find((it) => it.id === r.itemId)?.name ?? `#${r.itemId}`,
  }))
)

const failedRuns = computed(() =>
  store.runs
    .filter((r) => r.exitCode !== null && r.exitCode !== 0)
    .slice(0, 3)
    .map((r) => ({
      ...r,
      name: store.items.find((it) => it.id === r.itemId)?.name ?? r.name ?? `#${r.itemId}`,
    }))
)
</script>

<template>
  <div class="two-col">
    <div class="col">
      <div class="section-title">
        运行中
        <button class="link" type="button" @click="router.push('/command/runs')">运行中心 →</button>
      </div>
      <div v-if="runningRows.length === 0" class="hint">没有正在运行的命令。</div>
      <div
        v-for="r in runningRows"
        :key="r.runId"
        class="run-row"
        @click="router.push({ path: '/command/terminal', query: { runId: String(r.runId) } })"
      >
        <span class="dot running" />
        <span class="run-name">{{ r.name }}</span>
        <span v-if="store.runIdsOf(r.itemId).length > 1" class="run-count mono">×{{ store.runIdsOf(r.itemId).length }}</span>
        <button class="mini danger" type="button" @click.stop="store.stopRun(r.runId)">停止</button>
      </div>
    </div>
    <div class="col">
      <div class="section-title">最近失败</div>
      <div v-if="failedRuns.length === 0" class="hint">最近没有失败的命令。</div>
      <div
        v-for="r in failedRuns"
        :key="r.id"
        class="run-row"
        @click="router.push({ path: '/command', query: { select: String(r.itemId) } })"
      >
        <span class="dot failed" />
        <span class="run-name">{{ r.name }}</span>
        <span class="run-code">退出 {{ r.exitCode }}</span>
      </div>
    </div>
  </div>
</template>

<style scoped>
.two-col {
  display: grid;
  grid-template-columns: 1fr 1fr;
  gap: 16px;
}
.col {
  display: flex;
  flex-direction: column;
  gap: 8px;
  padding: 12px 14px;
  border-radius: var(--ck-radius-l);
  background: var(--ck-panel);
  border: 1px solid var(--ck-line);
}
.section-title {
  display: flex;
  align-items: center;
  justify-content: space-between;
  font-size: 12px;
  font-weight: 600;
  color: var(--ck-on-surface-2);
}
.link {
  border: none;
  background: transparent;
  color: var(--ck-accent);
  font-size: 11px;
  cursor: pointer;
  padding: 0;
}
.hint {
  font-size: 12px;
  color: var(--ck-on-surface-3);
}
.run-row {
  display: flex;
  align-items: center;
  gap: 8px;
  padding: 6px 8px;
  border-radius: var(--ck-radius-m);
  cursor: pointer;
  font-size: 12px;
}
.run-row:hover {
  background: var(--ck-line);
}
.dot {
  width: 6px;
  height: 6px;
  border-radius: 3px;
  flex: none;
}
.dot.running {
  background: var(--ck-success, #2f9e6b);
}
.dot.failed {
  background: var(--ck-danger, #d9534f);
}
.run-name {
  flex: 1;
  min-width: 0;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
  color: var(--ck-on-surface);
}
.run-code {
  font-size: 11px;
  color: var(--ck-danger, #d9534f);
}
.run-count {
  font-size: 10px;
  color: var(--ck-on-surface-3);
}
</style>
