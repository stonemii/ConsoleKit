<script setup lang="ts">
/**
 * W-01 工作台首页（M4 接真数据）：
 * 问候头（时段问候 + 上次停在）→ 域入口卡（registry 驱动）→ 快速启动（收藏应用 tile）
 * → 双列（运行中命令 | 最近失败命令）。O-01 引导：应用域为空时给扫描引导卡。
 */
import { computed, onMounted, ref } from 'vue'
import { useRouter } from 'vue-router'
import { registry } from '../registry'
import { Skeleton } from '@ck/ui'
import type { DomainStats } from '@ck/kernel'
import { useSettingsStore } from './settings'
import { useAppStore } from '@ck/mod-app'
import { useCommandStore } from '@ck/mod-command'

const router = useRouter()
const settings = useSettingsStore()
const appStore = useAppStore()
const commandStore = useCommandStore()

const stats = ref<Array<{ id: string; stats: DomainStats }>>([])
const launching = ref<number | null>(null)

onMounted(async () => {
  await settings.init()
  stats.value = await registry.statsAll()
  await Promise.all([appStore.init(), commandStore.init()])
  if (router.currentRoute.value.path !== '/') {
    await settings.touchLastPath(router.currentRoute.value.fullPath)
  }
})

const cards = computed(() =>
  registry.all().map((m, i) => ({ module: m, stats: stats.value[i]?.stats }))
)

const greeting = computed(() => {
  const h = new Date().getHours()
  if (h < 6) return '夜深了'
  if (h < 12) return '早上好'
  if (h < 14) return '中午好'
  if (h < 18) return '下午好'
  return '晚上好'
})

const lastVisitLabel = computed(() => {
  if (!settings.lastPath || settings.lastPath === '/') return ''
  const domain = settings.lastPath.split('/')[1] ?? ''
  const name =
      { app: '应用', skill: '技能', command: '命令', bookmark: '书签', clippings: '剪藏', settings: '设置' }[domain] ??
      settings.lastPath
  return name
})

/** 收藏应用 tile（一行 8 个，125×96） */
const quickApps = computed(() => appStore.favorites.slice(0, 8))

async function launchApp(id: number) {
  launching.value = id
  await appStore.launch(id)
  setTimeout(() => (launching.value = null), 680)
}

/** 运行中命令（mod-command store，事件驱动） */
const runningRows = computed(() => {
  const list = commandStore.runningList
  return list.map((r) => {
    const item = commandStore.items.find((it) => it.id === r.itemId)
    return { ...r, name: item?.name ?? `#${r.itemId}` }
  })
})

const failedRuns = computed(() =>
  commandStore.runs
    .filter((r) => r.exitCode !== null && r.exitCode !== 0)
    .slice(0, 3)
)

function goDomain(id: string) {
  void router.push(`/${id}`)
}

/** tile 首字母色（与 mod-app letterColor 同 palette） */
function tileColor(name: string): string {
  const palette = ['#4C5BD4', '#3E6BD4', '#2C8FD6', '#E05252', '#7A63CF', '#DE8B2E', '#1F9D62']
  let h = 0
  for (const ch of name) h = (h * 31 + ch.charCodeAt(0)) >>> 0
  return palette[h % palette.length]
}
</script>

<template>
  <div class="hub">
    <!-- 问候头区 -->
    <div class="greet">
      <div class="greet-text">
        <span class="greet-hello">{{ greeting }}。</span>
        <span class="greet-sub">三域就绪，随时开工。</span>
      </div>
      <div class="spacer" />
      <button
        v-if="lastVisitLabel"
        class="last-visit"
        type="button"
        @click="router.push(settings.lastPath)"
      >
        上次停在：{{ lastVisitLabel }} →
      </button>
    </div>

    <!-- 域入口区（registry 驱动，新增域自动出现） -->
    <div class="cards">
      <!-- F-04 入口卡骨架 -->
      <template v-if="stats.length === 0">
        <div v-for="i in 3" :key="i" class="hub-sk">
          <Skeleton width="40%" height="14px" />
          <Skeleton width="25%" height="22px" />
        </div>
      </template>
      <template v-else>
      <component
        :is="card.module.hubCard"
        v-for="card in cards"
        :key="card.module.id"
        :count="card.stats?.count ?? 0"
        @click="goDomain(card.module.id)"
      />
      </template>
      <button class="hub-card hub-settings" type="button" @click="router.push('/settings')">
        <span class="hub-card-top">
          <span class="hs-icon">⚙</span>
          <span class="hub-card-title">设置</span>
        </span>
        <span class="hub-settings-foot">
          <span>主题 · 强调色 · 数据与备份</span>
          <span class="hs-state">{{ settings.ready ? '就绪' : '…' }}</span>
        </span>
      </button>
    </div>

    <!-- 快速启动区（收藏 + O-01 引导） -->
    <div class="section">
      <div class="section-title">快速启动</div>
      <div v-if="quickApps.length" class="tiles">
        <button
          v-for="it in quickApps"
          :key="it.id"
          class="tile"
          :class="{ launching: launching === it.id }"
          type="button"
          :title="it.name"
          @click="launchApp(it.id)"
        >
          <span class="tile-icon" :style="{ background: tileColor(it.name) }">{{ it.name.slice(0, 1) }}</span>
          <span class="tile-name">{{ it.name }}</span>
        </button>
      </div>
      <div v-else-if="appStore.items.length === 0" class="onboard">
        还没有应用。<button class="link" type="button" @click="router.push('/app')">去应用库扫描本机 →</button>
      </div>
      <div v-else class="hint">在应用库收藏应用，这里会显示为启动 tile。</div>
    </div>

    <!-- 双列：运行中 | 最近失败 -->
    <div class="two-col">
      <div class="col">
        <div class="section-title">
          运行中
          <button class="link" type="button" @click="router.push('/command/runs')">运行中心 →</button>
        </div>
        <div v-if="runningRows.length === 0" class="hint">没有正在运行的命令。</div>
        <div v-for="r in runningRows" :key="r.runId" class="run-row" @click="router.push('/command/runs')">
          <span class="dot running" />
          <span class="run-name">{{ r.name }}</span>
          <button class="mini danger" type="button" @click.stop="commandStore.stop(r.itemId)">停止</button>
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
  </div>
</template>

<style scoped>
.hub {
  display: flex;
  flex-direction: column;
  gap: 18px;
}
.greet {
  display: flex;
  align-items: center;
  gap: 12px;
}
.greet-hello {
  font-size: 18px;
  font-weight: 600;
  letter-spacing: -0.3px;
}
.greet-sub {
  font-size: 12px;
  color: var(--ck-on-surface-3);
  margin-left: 8px;
}
.last-visit {
  height: 30px;
  padding: 0 14px;
  border: 1px solid var(--ck-line);
  border-radius: var(--ck-radius-m);
  background: var(--ck-panel-sunken);
  color: var(--ck-on-surface-2);
  font-size: 12px;
  cursor: pointer;
}
.cards {
  display: flex;
  gap: 16px;
}
.hub-settings {
  font-family: var(--ck-font);
  border: none;
  text-align: left;
  color: var(--ck-on-surface);
}
.hub-card-top {
  display: flex;
  align-items: center;
  gap: 8px;
}
.hs-icon {
  width: 26px;
  height: 26px;
  border-radius: 8px;
  display: grid;
  place-items: center;
  background: var(--ck-panel-sunken);
  font-size: 14px;
}
.hub-settings-foot {
  display: flex;
  justify-content: space-between;
  align-items: center;
  font-size: 11px;
  color: var(--ck-on-surface-3);
}
.hs-state {
  color: var(--ck-success);
}
.section-title {
  font-size: 12px;
  font-weight: 600;
  color: var(--ck-on-surface-2);
  letter-spacing: 0.2px;
  margin-bottom: 8px;
  display: flex;
  align-items: center;
  gap: 10px;
}
.tiles {
  display: flex;
  gap: 12px;
  flex-wrap: wrap;
}
.tile {
  width: 125px;
  height: 96px;
  border-radius: var(--ck-radius-l);
  border: 1px solid var(--ck-line);
  background: var(--ck-panel);
  box-shadow: var(--ck-shadow-e1);
  display: flex;
  flex-direction: column;
  align-items: center;
  justify-content: center;
  gap: 8px;
  cursor: pointer;
  font-family: var(--ck-font);
  transition: box-shadow var(--ck-dur) var(--ck-ease), border-color var(--ck-dur) var(--ck-ease), transform var(--ck-dur) var(--ck-ease);
}
.tile:hover {
  box-shadow: var(--ck-shadow-e2);
  border-color: color-mix(in srgb, var(--ck-accent) 32%, transparent);
  transform: translateY(-1px);
}
.tile.launching {
  animation: pulse 680ms var(--ck-ease);
}
@keyframes pulse {
  0% { transform: scale(1); }
  40% { transform: scale(1.06); }
  100% { transform: scale(1); }
}
.tile-icon {
  width: 40px;
  height: 40px;
  border-radius: 10px;
  display: grid;
  place-items: center;
  color: #fff;
  font-size: 18px;
  font-weight: 600;
  box-shadow: inset 0 1px 0 rgba(255, 255, 255, 0.22), 0 2px 6px rgba(24, 22, 52, 0.16);
}
.tile-name {
  font-size: 11px;
  color: var(--ck-on-surface-2);
  max-width: 110px;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.two-col {
  display: flex;
  gap: 24px;
}
.col {
  width: 640px;
  max-width: 50%;
}
.run-row {
  display: flex;
  align-items: center;
  gap: 10px;
  height: 44px;
  padding: 0 14px;
  border-radius: var(--ck-radius-m);
  background: var(--ck-panel);
  border: 1px solid var(--ck-line);
  box-shadow: var(--ck-shadow-e1);
  margin-bottom: 6px;
  cursor: pointer;
  font-size: 12px;
  transition: box-shadow var(--ck-dur) var(--ck-ease), border-color var(--ck-dur) var(--ck-ease);
}
.run-row:hover {
  border-color: var(--ck-line-strong);
  box-shadow: var(--ck-shadow-e2);
}
.dot {
  width: 6px;
  height: 6px;
  border-radius: 3px;
  flex: none;
}
.dot.running {
  background: var(--ck-accent);
}
.dot.failed {
  background: var(--ck-danger);
}
.run-name {
  flex: 1;
  min-width: 0;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.run-code {
  color: var(--ck-danger);
  font-size: 11px;
}
.link {
  border: none;
  background: none;
  color: var(--ck-accent);
  font-size: 12px;
  cursor: pointer;
  padding: 0;
}
.hint,
.onboard {
  font-size: 12px;
  color: var(--ck-on-surface-3);
  padding: 8px 0;
}
.spacer {
  flex: 1;
}
</style>
