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

const router = useRouter()
const settings = useSettingsStore()

const stats = ref<Array<{ id: string; stats: DomainStats }>>([])

onMounted(async () => {
  await settings.init()
  stats.value = await registry.statsAll()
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
  if (domain === 'settings') return '设置'
  // 中文名由模块自报，壳不再维护映射表
  const mod = registry.all().find((m) => m.id === domain)
  return mod?.title ?? settings.lastPath
})

/** 首页上的额外区块由模块自报（快速启动、运行中…），壳只负责摆放 */
const sections = computed(() => registry.all().flatMap((m) => m.hubSections ?? []))

function goDomain(id: string) {
  void router.push(`/${id}`)
}

</script>

<template>
  <div class="hub">
    <!-- 问候头区 -->
    <div class="greet">
      <div class="greet-text">
        <span class="greet-hello">{{ greeting }}。</span>
        <span class="greet-sub">{{ registry.all().length }} 个模块就绪，随时开工。</span>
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

    <!-- 模块自报的首页区块：拔掉模块，这里自然少一块，壳不用改 -->
    <component :is="sec" v-for="(sec, i) in sections" :key="i" />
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
  font-size: 13px;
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
  font-size: 13px;
  cursor: pointer;
}
/* 自适应网格：含侧栏在内，1160px 收起态每行 4 张，900px 最小窗每行 3 张；展开 220px 时折 2 列，不挤扁不横向溢出 */
.cards {
  display: grid;
  grid-template-columns: repeat(auto-fill, minmax(230px, 1fr));
  gap: 14px;
}
.hub-settings {
  font-family: var(--ck-font);
  border: 1px solid var(--ck-line);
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
</style>
