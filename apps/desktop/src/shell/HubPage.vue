<script setup lang="ts">
/**
 * W-01 工作台首页（2026-12-27 启动器式 Bento 改版）：
 * - 左侧：身份栏（Logo / 我的工作台 / 模块数 / 命令面板主按钮 + 设置）
 * - 右侧：Bento 卡片网格 —— 日历 + 实时时钟大卡、7 个模块彩色卡、模块自报区块（快速启动 / 运行中）
 *
 * 模块卡与模块页底色共用 `moduleThemes.ts`；新增模块仍然自动出现在网格里。
 */
import { computed, onBeforeUnmount, onMounted, ref } from 'vue'
import { useRouter } from 'vue-router'
import { Skeleton } from '@ck/ui'
import { shortcut, type DomainStats } from '@ck/kernel'
import { registry } from '../registry'
import { paletteState } from './paletteState'
import { iconPaths, skinOf, type ModuleSkin } from './moduleThemes'
import { useSettingsStore } from './settings'

const router = useRouter()
const settings = useSettingsStore()

const statsMap = ref<Record<string, DomainStats>>({})
const statsLoaded = ref(false)

async function loadStats() {
  const settled = await Promise.allSettled(
    registry.all().map(async (m) => ({ id: m.id, stats: await m.stats() }))
  )
  const out: Record<string, DomainStats> = {}
  for (const s of settled) {
    if (s.status === 'fulfilled') out[s.value.id] = s.value.stats
  }
  statsMap.value = out
  statsLoaded.value = true
}

onMounted(() => {
  void loadStats()
  // 保持旧行为：记录停留在工作台（草稿页用于「上次停在」提示）
  if (router.currentRoute.value.path !== '/') {
    void settings.touchLastPath(router.currentRoute.value.fullPath)
  }
})

/** 模块卡的期望顺序（14 天内的主次关系）：mods 占两列，放在中间一排；未知模块排最后 */
const CARD_ORDER = ['app', 'skill', 'command', 'bookmark', 'mods', 'clippings', 'screenshot']
const moduleCards = computed(() => {
  const all = registry.all()
  const rank = (id: string) => {
    const i = CARD_ORDER.indexOf(id)
    return i === -1 ? 99 : i
  }
  return [...all]
    .sort((a, b) => rank(a.id) - rank(b.id))
    .map((m) => {
      const skin: ModuleSkin = skinOf(m.id)
      return {
        id: m.id,
        skin,
        icon: iconPaths(m.id),
        wide: m.id === 'mods',
        count: statsMap.value[m.id]?.count ?? null,
        loaded: statsLoaded.value,
      }
    })
})

/** 模块自己报上来的首页区块（快速启动、运行中…），拔掉模块自然消失 */
const sections = computed(() => registry.all().flatMap((m) => m.hubSections ?? []))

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
  const mod = registry.all().find((m) => m.id === domain)
  return mod?.title ?? settings.lastPath
})

// ---------------------------------------------------------------------------
// 实时时钟与月历
// ---------------------------------------------------------------------------
const now = ref(new Date())
let ticker: number | undefined
onMounted(() => {
  ticker = window.setInterval(() => {
    now.value = new Date()
  }, 1000)
})
onBeforeUnmount(() => {
  if (ticker !== undefined) window.clearInterval(ticker)
})

const pad2 = (n: number) => String(n).padStart(2, '0')
const timeMain = computed(() => `${pad2(now.value.getHours())}:${pad2(now.value.getMinutes())}`)
const timeSec = computed(() => pad2(now.value.getSeconds()))
const dateTitle = computed(
  () => `${now.value.getFullYear()}年${now.value.getMonth() + 1}月${now.value.getDate()}日`
)
const weekdayText = computed(() => `星期${'日一二三四五六'[now.value.getDay()]}`)
const lunarText = computed(() => {
  try {
    return new Intl.DateTimeFormat('zh-CN-u-ca-chinese', { month: 'long', day: 'numeric' }).format(
      now.value
    )
  } catch {
    return ''
  }
})
const dayOfYear = computed(() => {
  const start = new Date(now.value.getFullYear(), 0, 0)
  return Math.floor((now.value.getTime() - start.getTime()) / 86_400_000)
})

function dayKey(d: Date): string {
  return `${d.getFullYear()}-${d.getMonth()}-${d.getDate()}`
}

const viewMonth = ref(new Date(now.value.getFullYear(), now.value.getMonth(), 1))
const selectedKey = ref(dayKey(now.value))
const viewTitle = computed(() => `${viewMonth.value.getFullYear()} 年 ${viewMonth.value.getMonth() + 1} 月`)

interface CalCell {
  key: string
  day: number
  inMonth: boolean
  isToday: boolean
  weekend: boolean
  date: Date
}

const calCells = computed<CalCell[]>(() => {
  const y = viewMonth.value.getFullYear()
  const m = viewMonth.value.getMonth()
  const offset = (new Date(y, m, 1).getDay() + 6) % 7 // 周一为一周起点
  const start = new Date(y, m, 1 - offset)
  const todayKey = dayKey(now.value)
  const cells: CalCell[] = []
  for (let i = 0; i < 42; i++) {
    const date = new Date(start.getFullYear(), start.getMonth(), start.getDate() + i)
    const key = dayKey(date)
    cells.push({
      key,
      day: date.getDate(),
      inMonth: date.getFullYear() === y && date.getMonth() === m,
      isToday: key === todayKey,
      weekend: date.getDay() === 0 || date.getDay() === 6,
      date,
    })
  }
  return cells
})

function shiftMonth(delta: number) {
  viewMonth.value = new Date(viewMonth.value.getFullYear(), viewMonth.value.getMonth() + delta, 1)
}
function goToday() {
  const d = new Date()
  now.value = d
  viewMonth.value = new Date(d.getFullYear(), d.getMonth(), 1)
  selectedKey.value = dayKey(d)
}
function pickDay(c: CalCell) {
  selectedKey.value = c.key
  if (!c.inMonth) viewMonth.value = new Date(c.date.getFullYear(), c.date.getMonth(), 1)
}
</script>

<template>
  <div class="home">
    <!-- 左侧身份栏 -->
    <aside class="home-id" aria-label="工作台信息">
      <div class="hi-top">
        <div class="hi-logo" aria-hidden="true">
          <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.1" stroke-linecap="round" stroke-linejoin="round">
            <path d="M16.5 7.4A6.6 6.6 0 1 0 16.5 16.6" />
            <path d="M10.2 8.6 14 12l-3.8 3.4" />
          </svg>
        </div>
        <h1>我的工作台</h1>
        <div class="hi-en">CONSOLEKIT · WORKBENCH</div>
        <p class="hi-desc">一个壳，装下所有常用模块。挑一张卡片继续今天的事。</p>
        <div class="hi-meta">
          <span>{{ registry.all().length }} 个模块在线</span>
          <i class="hi-dot" aria-hidden="true" />
          <span>{{ greeting }}</span>
        </div>
        <button
          v-if="lastVisitLabel"
          class="last-visit"
          type="button"
          @click="router.push(settings.lastPath)"
        >
          上次停在：{{ lastVisitLabel }} →
        </button>
      </div>

      <div class="hi-foot">
        <button class="hi-primary" type="button" @click="paletteState.open = true">
          打开命令面板
          <kbd>{{ shortcut('palette') }}</kbd>
        </button>
        <button class="hi-gear" type="button" title="设置" aria-label="设置" @click="router.push('/settings')">
          <svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round">
            <path v-for="(d, i) in iconPaths('gear')" :key="i" :d="d" />
          </svg>
        </button>
      </div>
    </aside>

    <!-- 右侧 Bento 卡片 -->
    <section class="bento" aria-label="工作台卡片">
      <!-- 日历与时间 -->
      <article class="bcard clock-card">
        <header class="bcard-head">
          <span class="bc-title">
            <span class="bc-ico" aria-hidden="true">
              <svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round">
                <path v-for="(d, i) in iconPaths('calendar')" :key="i" :d="d" />
              </svg>
            </span>
            日期与时间
          </span>
          <span class="live-pill"><i aria-hidden="true" />实时</span>
        </header>

        <div class="clock-main">
          <div class="clock-time" aria-label="当前时间">
            {{ timeMain }}<span class="clock-sec">{{ timeSec }}</span>
          </div>
          <div class="clock-info">
            <div class="clock-greet">{{ greeting }}</div>
            <div class="clock-date">{{ dateTitle }} · {{ weekdayText }}</div>
            <div class="clock-sub">
              <template v-if="lunarText">农历 {{ lunarText }} · </template>今年第 {{ dayOfYear }} 天
            </div>
          </div>
        </div>

        <div class="cal">
          <div class="cal-head">
            <b class="cal-month">{{ viewTitle }}</b>
            <div class="cal-nav">
              <button class="cal-btn" type="button" title="上个月" aria-label="上个月" @click="shiftMonth(-1)">‹</button>
              <button class="cal-btn today" type="button" @click="goToday">今天</button>
              <button class="cal-btn" type="button" title="下个月" aria-label="下个月" @click="shiftMonth(1)">›</button>
            </div>
          </div>
          <div class="cal-week" aria-hidden="true">
            <span v-for="w in ['一', '二', '三', '四', '五', '六', '日']" :key="w">{{ w }}</span>
          </div>
          <div class="cal-grid" role="grid" aria-label="月历">
            <button
              v-for="c in calCells"
              :key="c.key"
              class="cal-day"
              :class="{ out: !c.inMonth, today: c.isToday, weekend: c.weekend, picked: selectedKey === c.key }"
              type="button"
              :aria-label="`${c.date.getFullYear()}年${c.date.getMonth() + 1}月${c.day}日`"
              :aria-pressed="selectedKey === c.key"
              @click="pickDay(c)"
            >
              <span>{{ c.day }}</span>
            </button>
          </div>
        </div>
      </article>

      <!-- 模块入口卡 -->
      <button
        v-for="m in moduleCards"
        :key="m.id"
        class="bcard mod-card"
        :class="{ wide: m.wide }"
        :style="{ '--mc-accent': m.skin.accent }"
        type="button"
        @click="router.push(`/${m.id}`)"
      >
        <header class="mc-head">
          <span class="mc-tile" :style="{ background: m.skin.tile, color: m.skin.tileInk }" aria-hidden="true">
            <svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.35" stroke-linecap="round" stroke-linejoin="round">
              <path v-for="(d, i) in m.icon" :key="i" :d="d" />
            </svg>
          </span>
          <span class="mc-title">{{ m.skin.title }}</span>
          <span class="mc-arrow" aria-hidden="true">↗</span>
        </header>

        <div class="mc-body">
          <div class="mc-count">
            <template v-if="m.loaded">
              <b>{{ m.count }}</b>
              <small>{{ m.skin.unit }}</small>
            </template>
            <Skeleton v-else width="64px" height="18px" />
          </div>
          <div class="mc-en">{{ m.skin.en }}</div>
          <p class="mc-desc">{{ m.skin.desc }}</p>
        </div>
        <span v-if="m.wide" class="mc-watermark" aria-hidden="true">{{ m.skin.en }}</span>
      </button>

      <!-- 模块自报区块（快速启动 / 运行中） -->
      <div v-if="sections.length" class="bento-extra">
        <div v-for="(sec, i) in sections" :key="i" class="bcard extra-card">
          <component :is="sec" />
        </div>
      </div>
    </section>
  </div>
</template>

<style scoped>
.home {
  display: flex;
  align-items: stretch;
  gap: 16px;
  height: 100%;
  min-height: 560px;
}
.home-id {
  flex: none;
  width: 196px;
  display: flex;
  flex-direction: column;
  justify-content: space-between;
  gap: 18px;
  padding: 14px 4px 4px 0;
}
.hi-logo {
  display: grid;
  place-items: center;
  width: 78px;
  height: 78px;
  border-radius: 20px;
  background: linear-gradient(155deg, #ffffff 0%, #dbe6f6 100%);
  color: #142033;
  box-shadow: 0 12px 28px rgba(0, 0, 0, 0.32), inset 0 1px 0 rgba(255, 255, 255, 0.5);
}
.hi-logo svg {
  width: 38px;
  height: 38px;
}
.hi-top h1 {
  margin: 16px 0 0;
  font-size: 25px;
  line-height: 1.15;
  font-weight: 800;
  letter-spacing: 0.01em;
  color: #fff;
  text-shadow: 0 2px 14px rgba(0, 0, 0, 0.28);
}
.hi-en {
  margin-top: 6px;
  font-family: var(--ck-mono);
  font-size: 9.5px;
  font-weight: 600;
  letter-spacing: 0.16em;
  color: #b6d3ff;
  opacity: 0.9;
}
.hi-desc {
  margin: 12px 0 0;
  font-size: 12px;
  line-height: 1.7;
  color: rgba(236, 242, 255, 0.66);
}
.hi-meta {
  margin-top: 14px;
  display: flex;
  align-items: center;
  gap: 6px;
  font-size: 10.5px;
  color: rgba(236, 242, 255, 0.58);
}
.hi-dot {
  width: 4px;
  height: 4px;
  border-radius: 50%;
  background: #6fe3a8;
  box-shadow: 0 0 8px #6fe3a8;
}
.last-visit {
  margin-top: 12px;
  padding: 4px 9px;
  border: 1px solid rgba(255, 255, 255, 0.12);
  border-radius: 8px;
  background: rgba(255, 255, 255, 0.06);
  color: rgba(240, 246, 255, 0.82);
  font-family: var(--ck-font);
  font-size: 10.5px;
  cursor: pointer;
  transition: background 140ms ease, border-color 140ms ease;
}
.last-visit:hover {
  background: rgba(255, 255, 255, 0.13);
  border-color: rgba(255, 255, 255, 0.26);
}
.hi-foot {
  display: flex;
  flex-direction: column;
  gap: 10px;
  padding-right: 4px;
}
.hi-primary {
  display: inline-flex;
  align-items: center;
  justify-content: center;
  gap: 8px;
  width: 100%;
  height: 38px;
  border: none;
  border-radius: 9px;
  background: #f3f6fc;
  color: #101723;
  font-family: var(--ck-font);
  font-size: 12.5px;
  font-weight: 700;
  letter-spacing: 0.02em;
  cursor: pointer;
  box-shadow: 0 8px 22px rgba(0, 0, 0, 0.24);
  transition: transform 150ms cubic-bezier(0.16, 1, 0.3, 1), background 150ms ease;
}
.hi-primary:hover {
  background: #fff;
  transform: translateY(-1px);
}
.hi-primary kbd {
  font-family: var(--ck-mono);
  font-size: 9.5px;
  font-weight: 600;
  padding: 2px 5px;
  border-radius: 4px;
  background: rgba(16, 23, 35, 0.09);
  color: #3c4859;
}
.hi-gear {
  align-self: center;
  display: grid;
  place-items: center;
  width: 34px;
  height: 30px;
  padding: 0;
  border: 1px solid rgba(255, 255, 255, 0.1);
  border-radius: 8px;
  background: rgba(255, 255, 255, 0.07);
  color: rgba(240, 245, 255, 0.75);
  cursor: pointer;
  transition: background 140ms ease, color 140ms ease;
}
.hi-gear:hover {
  background: rgba(255, 255, 255, 0.15);
  color: #fff;
}
.hi-gear svg {
  width: 15px;
  height: 15px;
}

/* ---- Bento 网格 ---- */
.bento {
  flex: 1;
  min-width: 0;
  min-height: 0;
  overflow-y: auto;
  padding-right: 4px;
  display: grid;
  grid-template-columns: repeat(4, minmax(0, 1fr));
  grid-auto-rows: minmax(152px, auto);
  gap: 12px;
  align-content: start;
}
.bento::-webkit-scrollbar {
  width: 6px;
}
.bento::-webkit-scrollbar-thumb {
  background: rgba(255, 255, 255, 0.16);
  border-radius: 999px;
}
.bento::-webkit-scrollbar-track {
  background: transparent;
}
.bcard {
  position: relative;
  padding: 14px 16px;
  border-radius: 14px;
  border: 1px solid rgba(255, 255, 255, 0.09);
  background: linear-gradient(165deg, rgba(255, 255, 255, 0.105) 0%, rgba(255, 255, 255, 0.05) 100%);
  box-shadow: 0 10px 26px rgba(0, 0, 0, 0.16), inset 0 1px 0 rgba(255, 255, 255, 0.08);
  color: #fff;
  overflow: hidden;
  text-align: left;
}

/* 日历时钟卡：2 × 2 */
.clock-card {
  grid-column: span 2;
  grid-row: span 2;
  display: flex;
  flex-direction: column;
  gap: 12px;
  padding: 15px 18px 16px;
}
.bcard-head {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 8px;
}
.bc-title {
  display: inline-flex;
  align-items: center;
  gap: 7px;
  font-size: 12.5px;
  font-weight: 600;
  color: rgba(255, 255, 255, 0.9);
}
.bc-ico {
  display: grid;
  place-items: center;
  width: 22px;
  height: 22px;
  border-radius: 6px;
  background: rgba(255, 255, 255, 0.1);
  color: rgba(255, 255, 255, 0.85);
}
.bc-ico svg {
  width: 13px;
  height: 13px;
}
.live-pill {
  display: inline-flex;
  align-items: center;
  gap: 5px;
  padding: 2px 8px;
  border-radius: 999px;
  background: rgba(255, 255, 255, 0.08);
  border: 1px solid rgba(255, 255, 255, 0.08);
  font-size: 9.5px;
  color: rgba(236, 242, 255, 0.72);
}
.live-pill i {
  width: 5px;
  height: 5px;
  border-radius: 50%;
  background: #6fe3a8;
  box-shadow: 0 0 8px #6fe3a8;
}
.clock-main {
  display: flex;
  align-items: flex-end;
  gap: 14px;
  flex-wrap: wrap;
}
.clock-time {
  font-family: var(--ck-mono);
  font-size: 46px;
  line-height: 0.95;
  font-weight: 700;
  letter-spacing: 0.01em;
  color: #fff;
  font-variant-numeric: tabular-nums;
  text-shadow: 0 4px 22px rgba(0, 0, 0, 0.35);
}
.clock-sec {
  margin-left: 3px;
  font-size: 17px;
  font-weight: 600;
  color: rgba(255, 255, 255, 0.62);
  vertical-align: top;
  position: relative;
  top: -22px;
}
.clock-info {
  display: flex;
  flex-direction: column;
  gap: 2px;
  padding-bottom: 3px;
  min-width: 0;
}
.clock-greet {
  font-size: 12.5px;
  font-weight: 600;
  color: #fff;
}
.clock-date {
  font-size: 11px;
  color: rgba(240, 246, 255, 0.78);
}
.clock-sub {
  font-size: 10px;
  color: rgba(232, 240, 255, 0.52);
}
.cal {
  margin-top: auto;
  display: flex;
  flex-direction: column;
  gap: 4px;
}
.cal-head {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 8px;
}
.cal-month {
  font-size: 11.5px;
  font-weight: 700;
  color: rgba(255, 255, 255, 0.92);
  letter-spacing: 0.02em;
}
.cal-nav {
  display: flex;
  align-items: center;
  gap: 3px;
}
.cal-btn {
  height: 22px;
  min-width: 22px;
  padding: 0 5px;
  border: 1px solid transparent;
  border-radius: 6px;
  background: rgba(255, 255, 255, 0.06);
  color: rgba(240, 246, 255, 0.74);
  font-family: var(--ck-font);
  font-size: 12px;
  line-height: 1;
  cursor: pointer;
  transition: background 120ms ease, color 120ms ease;
}
.cal-btn:hover {
  background: rgba(255, 255, 255, 0.15);
  color: #fff;
}
.cal-btn.today {
  font-size: 9.5px;
  padding: 0 7px;
  color: #cfe2ff;
}
.cal-week,
.cal-grid {
  display: grid;
  grid-template-columns: repeat(7, minmax(0, 1fr));
  gap: 2px;
}
.cal-week span {
  text-align: center;
  font-size: 9.5px;
  color: rgba(230, 238, 252, 0.46);
  padding: 1px 0 2px;
}
.cal-day {
  height: 24px;
  padding: 0;
  border: 1px solid transparent;
  border-radius: 6px;
  background: transparent;
  color: rgba(244, 248, 255, 0.86);
  font-family: var(--ck-mono);
  font-size: 10.5px;
  cursor: pointer;
  transition: background 120ms ease, color 120ms ease, border-color 120ms ease;
}
.cal-day:hover {
  background: rgba(255, 255, 255, 0.12);
}
.cal-day.out {
  color: rgba(228, 236, 250, 0.26);
}
.cal-day.weekend {
  color: rgba(255, 196, 214, 0.82);
}
.cal-day.out.weekend {
  color: rgba(255, 196, 214, 0.28);
}
.cal-day.today {
  border-color: rgba(255, 255, 255, 0.5);
  color: #fff;
  font-weight: 700;
}
.cal-day.picked {
  background: #fff;
  border-color: #fff;
  color: #142033;
  font-weight: 700;
  box-shadow: 0 4px 12px rgba(0, 0, 0, 0.28);
}

/* 模块卡 */
.mod-card {
  display: flex;
  flex-direction: column;
  gap: 10px;
  font-family: var(--ck-font);
  cursor: pointer;
  background:
    radial-gradient(120% 105% at 100% 0%, color-mix(in srgb, var(--mc-accent) 30%, transparent) 0%, transparent 56%),
    linear-gradient(162deg, color-mix(in srgb, var(--mc-accent) 15%, rgba(255, 255, 255, 0.06)) 0%, rgba(255, 255, 255, 0.04) 100%);
  transition: transform 180ms cubic-bezier(0.16, 1, 0.3, 1), border-color 160ms ease,
    box-shadow 180ms ease;
}
.mod-card:hover {
  transform: translateY(-2px);
  border-color: color-mix(in srgb, var(--mc-accent) 48%, transparent);
  box-shadow: 0 14px 32px rgba(0, 0, 0, 0.28), 0 0 0 1px color-mix(in srgb, var(--mc-accent) 24%, transparent);
}
.mod-card.wide {
  grid-column: span 2;
}
.mc-head {
  display: flex;
  align-items: center;
  gap: 9px;
  min-width: 0;
}
.mc-tile {
  flex: none;
  display: grid;
  place-items: center;
  width: 34px;
  height: 34px;
  border-radius: 9px;
  box-shadow: 0 4px 10px rgba(0, 0, 0, 0.25), inset 0 1px 0 rgba(255, 255, 255, 0.28);
}
.mc-tile svg {
  width: 17px;
  height: 17px;
}
.mc-title {
  min-width: 0;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
  font-size: 14.5px;
  font-weight: 700;
  letter-spacing: 0.01em;
  color: #fff;
}
.mc-arrow {
  margin-left: auto;
  font-size: 13px;
  color: rgba(255, 255, 255, 0.42);
  transition: transform 160ms ease, color 160ms ease;
}
.mod-card:hover .mc-arrow {
  color: #fff;
  transform: translate(2px, -2px);
}
.mc-body {
  margin-top: auto;
  display: flex;
  flex-direction: column;
  gap: 3px;
  min-width: 0;
}
.mc-count {
  display: flex;
  align-items: baseline;
  gap: 5px;
  font-family: var(--ck-mono);
  min-height: 22px;
}
.mc-count b {
  font-size: 25px;
  line-height: 1;
  font-weight: 700;
  color: #fff;
  font-variant-numeric: tabular-nums;
}
.mc-count small {
  font-size: 10.5px;
  color: rgba(238, 244, 255, 0.6);
}
.mc-en {
  font-family: var(--ck-mono);
  font-size: 9px;
  font-weight: 600;
  letter-spacing: 0.14em;
  color: color-mix(in srgb, var(--mc-accent) 78%, #fff);
  opacity: 0.86;
}
.mc-desc {
  margin: 2px 0 0;
  font-size: 11px;
  line-height: 1.55;
  color: rgba(240, 246, 255, 0.6);
  display: -webkit-box;
  -webkit-line-clamp: 2;
  -webkit-box-orient: vertical;
  overflow: hidden;
}
.mc-watermark {
  position: absolute;
  right: 12px;
  bottom: 2px;
  font-family: var(--ck-mono);
  font-size: 34px;
  font-weight: 800;
  letter-spacing: 0.08em;
  color: rgba(255, 255, 255, 0.055);
  white-space: nowrap;
  pointer-events: none;
}
.mod-card.wide .mc-body {
  margin-top: auto;
  max-width: 62%;
}

/* 模块自报区块（快速启动 / 运行中…） */
.bento-extra {
  grid-column: 1 / -1;
  display: grid;
  grid-template-columns: repeat(auto-fit, minmax(300px, 1fr));
  gap: 12px;
}
.extra-card {
  padding: 14px 16px 16px;
  overflow: visible;
}

@media (max-width: 1180px) {
  .home-id {
    width: 168px;
  }
  .hi-logo {
    width: 66px;
    height: 66px;
    border-radius: 17px;
  }
  .hi-top h1 {
    font-size: 21px;
  }
  .clock-time {
    font-size: 40px;
  }
  .clock-sec {
    font-size: 15px;
    top: -19px;
  }
}
@media (max-width: 980px) {
  .bento {
    grid-template-columns: repeat(2, minmax(0, 1fr));
  }
  .mod-card.wide {
    grid-column: span 2;
  }
  .extra-card {
    padding: 12px;
  }
}
</style>
