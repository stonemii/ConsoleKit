<script setup lang="ts">
/**
 * W-01 工作台首页（启动器式 Bento 卡片 + 自由排列）：
 * - 视觉沿用 Bento 卡片（左侧时钟日历卡、彩色模块卡、模块自报区块），不使用方块磁贴；
 * - 卡片宽度分小 / 中 / 大三档（1 列 / 2 列 / 整行），只改变长度，卡片样式不变；
 * - 工作台的全部元素（日期与时间、模块卡、模块自报区块）都可用拖动手动排列；
 * - 顺序与宽度持久化在 localStorage['ck.hub.layout.v1']，可一键恢复默认；
 * - 未知 / 失效条目自动忽略，新模块按默认宽度补齐。
 */
import { computed, onBeforeUnmount, onMounted, ref } from 'vue'
import type { Component } from 'vue'
import { useRouter } from 'vue-router'
import { Skeleton } from '@ck/ui'
import type { DomainStats } from '@ck/kernel'
import { registry } from '../registry'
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

// ---------------------------------------------------------------------------
// 布局模型：统一管理全部工作台元素（时钟 / 模块卡 / 模块自报区块）
// ---------------------------------------------------------------------------
type CardSize = 'small' | 'medium' | 'large'

interface SizeOption {
  id: CardSize
  label: string
  hint: string
  /** 菜单里长度示意条的宽度（px） */
  bar: number
}

const SIZE_OPTIONS: SizeOption[] = [
  { id: 'small', label: '小', hint: '1 列', bar: 10 },
  { id: 'medium', label: '中', hint: '2 列', bar: 17 },
  { id: 'large', label: '大', hint: '整行', bar: 26 },
]
const SIZE_LABELS: Record<CardSize, string> = { small: '小', medium: '中', large: '大' }
const CLOCK_KEY = 'clock'
const SECTION_PREFIX = 'section:'
const LAYOUT_KEY = 'ck.hub.layout.v1'
/** 模块卡的默认主次顺序：未知模块排最后 */
const CARD_ORDER = ['app', 'skill', 'command', 'bookmark', 'mods', 'clippings', 'screenshot', 'notes']
const SECTION_LABELS: Record<string, string> = { HubQuickStart: '快速启动', HubRuns: '运行中' }

interface HubLayout {
  order: string[]
  sizes: Record<string, CardSize>
}

function isCardSize(v: unknown): v is CardSize {
  return v === 'small' || v === 'medium' || v === 'large'
}

function loadLayout(): HubLayout {
  const fallback: HubLayout = { order: [], sizes: {} }
  try {
    const raw = localStorage.getItem(LAYOUT_KEY)
    if (!raw) return fallback
    const parsed = JSON.parse(raw) as Partial<HubLayout> | null
    const rawOrder = parsed?.order
    const order = Array.isArray(rawOrder)
      ? rawOrder.filter((id): id is string => typeof id === 'string')
      : []
    const sizes: Record<string, CardSize> = {}
    if (parsed?.sizes && typeof parsed.sizes === 'object') {
      for (const [k, v] of Object.entries(parsed.sizes)) {
        if (isCardSize(v)) sizes[k] = v
      }
    }
    return { order, sizes }
  } catch {
    return fallback
  }
}

const layout = ref<HubLayout>(loadLayout())

function saveLayout() {
  try {
    localStorage.setItem(LAYOUT_KEY, JSON.stringify(layout.value))
  } catch {
    /* 存储不可用时当前会话仍生效 */
  }
}

const sections = computed<Component[]>(() => registry.all().flatMap((m) => m.hubSections ?? []))

/** 默认排列：时钟卡在最前，其后模块按主次顺序，最后是模块自报区块 */
const defaultKeys = computed<string[]>(() => {
  const rank = (id: string) => {
    const i = CARD_ORDER.indexOf(id)
    return i === -1 ? 99 : i
  }
  const modules = [...registry.all()]
    .sort((a, b) => rank(String(a.id)) - rank(String(b.id)))
    .map((m) => String(m.id))
  const blocks = sections.value.map((_, i) => `${SECTION_PREFIX}${i}`)
  return [CLOCK_KEY, ...modules, ...blocks]
})

function defaultSizeOf(key: string): CardSize {
  if (key === 'mods') return 'medium' // 沿用旧版宽卡
  if (key === CLOCK_KEY) return 'medium'
  // 模块自报区块沿用旧版「整块独占一行」的位置
  if (key.startsWith(SECTION_PREFIX)) return 'large'
  return 'small'
}

/** 把保存的顺序与当前可用元素合并：失效条目忽略，新增元素按默认位置补齐 */
const orderedKeys = computed<string[]>(() => {
  const defaults = defaultKeys.value
  const valid = new Set(defaults)
  const out: string[] = []
  const seen = new Set<string>()
  for (const key of layout.value.order) {
    if (valid.has(key) && !seen.has(key)) {
      out.push(key)
      seen.add(key)
    }
  }
  for (const key of defaults) {
    if (!seen.has(key)) {
      out.push(key)
      seen.add(key)
    }
  }
  return out
})

function sizeOf(key: string): CardSize {
  const saved = layout.value.sizes[key]
  return isCardSize(saved) ? saved : defaultSizeOf(key)
}

interface HubEntry {
  key: string
  kind: 'clock' | 'module' | 'section'
  size: CardSize
  label: string
  skin: ModuleSkin | null
  icon: string[]
  count: number | null
  loaded: boolean
  section: Component | null
}

const orderedEntries = computed<HubEntry[]>(() => {
  const modules = new Map<
    string,
    { skin: ModuleSkin; icon: string[]; count: number | null; loaded: boolean }
  >()
  for (const m of registry.all()) {
    const id = String(m.id)
    modules.set(id, {
      skin: skinOf(id),
      icon: iconPaths(id),
      count: statsMap.value[id]?.count ?? null,
      loaded: statsLoaded.value,
    })
  }
  return orderedKeys.value.map<HubEntry>((key) => {
    const size = sizeOf(key)
    const base = { key, size, icon: [] as string[], count: null, loaded: false, section: null }
    if (key === CLOCK_KEY) {
      return { ...base, kind: 'clock', label: '日期与时间', skin: null }
    }
    if (key.startsWith(SECTION_PREFIX)) {
      const index = Number(key.slice(SECTION_PREFIX.length))
      const sec = sections.value[index] ?? null
      const compName = (sec as { __name?: string } | null)?.__name ?? ''
      return {
        ...base,
        kind: 'section',
        label: SECTION_LABELS[compName] ?? (compName || '首页区块'),
        skin: null,
        section: sec,
      }
    }
    const data = modules.get(key)
    return {
      ...base,
      kind: 'module',
      label: data?.skin.title ?? key,
      skin: data?.skin ?? null,
      icon: data?.icon ?? [],
      count: data?.count ?? null,
      loaded: data?.loaded ?? false,
    }
  })
})

// ---------------------------------------------------------------------------
// 宽度菜单（点击 / 右键触发；Teleport 避免被滚动容器裁切）
// ---------------------------------------------------------------------------
interface SizeMenuState {
  key: string
  x: number
  y: number
  current: CardSize
}
const sizeMenu = ref<SizeMenuState | null>(null)
const MENU_W = 176
const MENU_H = 168

const sizeMenuLabel = computed(() => {
  const key = sizeMenu.value?.key
  if (!key) return ''
  return orderedEntries.value.find((e) => e.key === key)?.label ?? ''
})

function openSizeMenu(e: MouseEvent, key: string) {
  e.preventDefault()
  e.stopPropagation()
  const entry = orderedEntries.value.find((it) => it.key === key)
  if (!entry) return
  let x = e.clientX
  let y = e.clientY
  if (e.type === 'click') {
    const rect = (e.currentTarget as HTMLElement).getBoundingClientRect()
    x = rect.right - MENU_W
    y = rect.bottom + 6
  } else {
    x += 2
    y += 2
  }
  x = Math.max(8, Math.min(x, window.innerWidth - MENU_W - 8))
  if (y + MENU_H > window.innerHeight - 8) y = Math.max(8, y - MENU_H - 12)
  sizeMenu.value = { key, x, y, current: entry.size }
}

function closeSizeMenu() {
  sizeMenu.value = null
}

function applyCardSize(key: string, size: CardSize) {
  layout.value = { ...layout.value, sizes: { ...layout.value.sizes, [key]: size } }
  saveLayout()
  closeSizeMenu()
}

const layoutCustomized = computed(
  () => layout.value.order.length > 0 || Object.keys(layout.value.sizes).length > 0
)

function resetLayout() {
  layout.value = { order: [], sizes: {} }
  saveLayout()
  closeSizeMenu()
}

// ---------------------------------------------------------------------------
// 拖动排列：全部元素通用；按下后移动超过阈值才算拖动，松手按目标元素四边就近插入
// ---------------------------------------------------------------------------
type DropAxis = 'x' | 'y'
interface DropTarget {
  key: string
  place: 'before' | 'after'
  axis: DropAxis
}

const dragKey = ref<string | null>(null)
const dragOver = ref<DropTarget | null>(null)
const dragPoint = ref({ x: 0, y: 0 })
const dragBox = ref({ w: 240, h: 72 })
const dragEntry = computed(
  () => orderedEntries.value.find((e) => e.key === dragKey.value) ?? null
)

interface PendingDrag {
  key: string
  pointerId: number
  x: number
  y: number
  active: boolean
  el: HTMLElement | null
}
let pendingDrag: PendingDrag | null = null
let suppressClick = false

function onItemPointerDown(e: PointerEvent, key: string) {
  if (e.button !== 0) return
  const target = e.target as HTMLElement | null
  if (target?.closest('.card-resize')) return
  if (target?.closest('input, textarea, select')) return
  closeSizeMenu()
  pendingDrag = {
    key,
    pointerId: e.pointerId,
    x: e.clientX,
    y: e.clientY,
    active: false,
    el: e.currentTarget as HTMLElement,
  }
  window.addEventListener('pointermove', onItemPointerMove)
  window.addEventListener('pointerup', onItemPointerUp)
  window.addEventListener('pointercancel', onItemPointerCancel)
}

function detachDragListeners() {
  window.removeEventListener('pointermove', onItemPointerMove)
  window.removeEventListener('pointerup', onItemPointerUp)
  window.removeEventListener('pointercancel', onItemPointerCancel)
}

function onItemPointerMove(e: PointerEvent) {
  if (!pendingDrag || e.pointerId !== pendingDrag.pointerId) return
  const dx = e.clientX - pendingDrag.x
  const dy = e.clientY - pendingDrag.y
  if (!pendingDrag.active) {
    if (Math.hypot(dx, dy) < 7) return
    pendingDrag.active = true
    dragKey.value = pendingDrag.key
    dragPoint.value = { x: e.clientX, y: e.clientY }
    const rect = pendingDrag.el?.getBoundingClientRect()
    if (rect) {
      dragBox.value = {
        w: Math.min(360, Math.max(160, rect.width)),
        h: Math.min(120, Math.max(56, rect.height)),
      }
    }
    document.documentElement.classList.add('ck-hub-dragging')
  }
  e.preventDefault()
  dragPoint.value = { x: e.clientX, y: e.clientY }
  const el = document.elementFromPoint(e.clientX, e.clientY)
  const slot = el?.closest<HTMLElement>('[data-hub-item]')
  const overKey = slot?.dataset.hubItem ?? null
  if (slot && overKey && overKey !== pendingDrag.key) {
    const rect = slot.getBoundingClientRect()
    const cx = rect.left + rect.width / 2
    const cy = rect.top + rect.height / 2
    const rx = (e.clientX - cx) / Math.max(1, rect.width)
    const ry = (e.clientY - cy) / Math.max(1, rect.height)
    if (Math.abs(rx) >= Math.abs(ry)) {
      dragOver.value = { key: overKey, place: rx < 0 ? 'before' : 'after', axis: 'x' }
    } else {
      dragOver.value = { key: overKey, place: ry < 0 ? 'before' : 'after', axis: 'y' }
    }
  } else {
    dragOver.value = null
  }
}

function moveItem(fromKey: string, toKey: string, place: 'before' | 'after') {
  if (fromKey === toKey) return
  const order = [...orderedKeys.value]
  const from = order.indexOf(fromKey)
  if (from < 0) return
  order.splice(from, 1)
  let insert = order.indexOf(toKey)
  if (insert < 0) return
  if (place === 'after') insert += 1
  order.splice(insert, 0, fromKey)
  layout.value = { ...layout.value, order }
  saveLayout()
}

function finishDrag(commit: boolean) {
  const pending = pendingDrag
  detachDragListeners()
  pendingDrag = null
  if (!pending) return
  if (pending.active) {
    const over = dragOver.value
    if (commit && over) moveItem(pending.key, over.key, over.place)
    suppressClick = true
    window.setTimeout(() => {
      suppressClick = false
    }, 0)
  }
  dragKey.value = null
  dragOver.value = null
  document.documentElement.classList.remove('ck-hub-dragging')
}

function onItemPointerUp(e: PointerEvent) {
  if (!pendingDrag || e.pointerId !== pendingDrag.pointerId) return
  finishDrag(true)
}

function onItemPointerCancel(e: PointerEvent) {
  if (!pendingDrag || e.pointerId !== pendingDrag.pointerId) return
  finishDrag(false)
}

function openModule(id: string) {
  if (suppressClick) return
  closeSizeMenu()
  void router.push(`/${id}`)
}

function onHubKey(e: KeyboardEvent) {
  if (e.key === 'Escape' && sizeMenu.value) {
    e.stopPropagation()
    closeSizeMenu()
  }
}

// ---------------------------------------------------------------------------
// 问候 / 实时时钟与月历
// ---------------------------------------------------------------------------
const greeting = computed(() => {
  const h = new Date().getHours()
  if (h < 6) return '夜深了'
  if (h < 12) return '早上好'
  if (h < 14) return '中午好'
  if (h < 18) return '下午好'
  return '晚上好'
})

const now = ref(new Date())
let ticker: number | undefined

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

onMounted(() => {
  void loadStats()
  // 保持旧行为：记录停留在工作台（草稿页用于「上次停在」提示）
  if (router.currentRoute.value.path !== '/') {
    void settings.touchLastPath(router.currentRoute.value.fullPath)
  }
  ticker = window.setInterval(() => {
    now.value = new Date()
  }, 1000)
  window.addEventListener('keydown', onHubKey)
})

onBeforeUnmount(() => {
  if (ticker !== undefined) window.clearInterval(ticker)
  window.removeEventListener('keydown', onHubKey)
  detachDragListeners()
  document.documentElement.classList.remove('ck-hub-dragging')
})
</script>

<template>
  <div class="home">
    <div v-if="layoutCustomized" class="hub-tools">
      <span class="hub-tools-hint">拖动卡片可自由排列，右键可调整宽度</span>
      <button class="hub-reset" type="button" title="恢复默认排列与宽度" @click="resetLayout">
        恢复默认
      </button>
    </div>

    <!-- Bento 卡片网格：工作台全部元素统一排列 -->
    <section class="bento" aria-label="工作台卡片">
      <div
        v-for="item in orderedEntries"
        :key="item.key"
        class="bento-item"
        :class="[
          `s-${item.size}`,
          {
            'is-clock': item.kind === 'clock',
            dragging: dragKey === item.key,
            'drop-left': dragOver?.key === item.key && dragOver.place === 'before' && dragOver.axis === 'x',
            'drop-right': dragOver?.key === item.key && dragOver.place === 'after' && dragOver.axis === 'x',
            'drop-top': dragOver?.key === item.key && dragOver.place === 'before' && dragOver.axis === 'y',
            'drop-bottom': dragOver?.key === item.key && dragOver.place === 'after' && dragOver.axis === 'y',
          },
        ]"
        :data-hub-item="item.key"
        @pointerdown="onItemPointerDown($event, item.key)"
        @contextmenu.prevent="openSizeMenu($event, item.key)"
      >
        <!-- 日历与时间 -->
        <article v-if="item.kind === 'clock'" class="bcard clock-card">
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
          v-else-if="item.kind === 'module'"
          class="bcard mod-card"
          :class="{ wide: item.size !== 'small', large: item.size === 'large' }"
          :style="{ '--mc-accent': item.skin?.accent }"
          type="button"
          :title="`${item.label}（${SIZE_LABELS[item.size]} · 拖动排列，右键调整宽度）`"
          @click="openModule(item.key)"
        >
          <header class="mc-head">
            <span class="mc-tile" :style="{ background: item.skin?.tile, color: item.skin?.tileInk }" aria-hidden="true">
              <svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.35" stroke-linecap="round" stroke-linejoin="round">
                <path v-for="(d, i) in item.icon" :key="i" :d="d" />
              </svg>
            </span>
            <span class="mc-title">{{ item.skin?.title }}</span>
            <span class="mc-arrow" aria-hidden="true">↗</span>
          </header>

          <div class="mc-body">
            <div class="mc-count">
              <template v-if="item.loaded">
                <b>{{ item.count }}</b>
                <small>{{ item.skin?.unit }}</small>
              </template>
              <Skeleton v-else width="64px" height="18px" />
            </div>
            <div class="mc-en">{{ item.skin?.en }}</div>
            <p class="mc-desc">{{ item.skin?.desc }}</p>
          </div>
          <span v-if="item.size !== 'small'" class="mc-watermark" aria-hidden="true">{{ item.skin?.en }}</span>
        </button>

        <!-- 模块自报区块（快速启动 / 运行中） -->
        <div v-else class="bcard extra-card">
          <component :is="item.section" v-if="item.section" />
        </div>

        <button
          class="card-resize"
          type="button"
          :title="`调整「${item.label}」宽度`"
          :aria-label="`调整${item.label}宽度`"
          aria-haspopup="menu"
          @pointerdown.stop
          @click="openSizeMenu($event, item.key)"
        >
          <svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round">
            <path d="M2 5.5h2" />
            <path d="M12 5.5h2" />
            <path d="M6.6 4 4.4 5.5 6.6 7" />
            <path d="M9.4 4l2.2 1.5L9.4 7" />
            <path d="M3 10.5h10" />
          </svg>
        </button>
      </div>
    </section>

    <!-- 宽度菜单与拖动幽灵 -->
    <Teleport to="body">
      <template v-if="sizeMenu">
        <div
          class="tile-menu-scrim"
          aria-hidden="true"
          @pointerdown="closeSizeMenu"
          @contextmenu.prevent="closeSizeMenu"
        />
        <div
          class="tile-menu"
          :style="{ left: sizeMenu.x + 'px', top: sizeMenu.y + 'px' }"
          role="menu"
          aria-label="卡片宽度"
          @contextmenu.prevent
        >
          <div class="tm-title">{{ sizeMenuLabel ? `${sizeMenuLabel} · 宽度` : '卡片宽度' }}</div>
          <button
            v-for="opt in SIZE_OPTIONS"
            :key="opt.id"
            class="tm-item"
            :class="{ active: sizeMenu.current === opt.id }"
            type="button"
            role="menuitemradio"
            :aria-checked="sizeMenu.current === opt.id"
            @click="applyCardSize(sizeMenu.key, opt.id)"
          >
            <span class="tm-preview" aria-hidden="true">
              <i :style="{ width: opt.bar + 'px' }" />
            </span>
            <span class="tm-text">
              <b>{{ opt.label }}</b>
              <small>{{ opt.hint }}</small>
            </span>
            <span v-if="sizeMenu.current === opt.id" class="tm-check" aria-hidden="true">✓</span>
          </button>
        </div>
      </template>

      <div
        v-if="dragEntry"
        class="card-ghost"
        :style="{
          left: dragPoint.x + 'px',
          top: dragPoint.y + 'px',
          width: dragBox.w + 'px',
          height: dragBox.h + 'px',
          '--mc-accent': dragEntry.skin?.accent ?? '#a5c8ff',
        }"
        aria-hidden="true"
      >
        <span
          v-if="dragEntry.kind === 'module'"
          class="cg-ico"
          :style="{ background: dragEntry.skin?.tile, color: dragEntry.skin?.tileInk }"
        >
          <svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.35" stroke-linecap="round" stroke-linejoin="round">
            <path v-for="(d, i) in dragEntry.icon" :key="i" :d="d" />
          </svg>
        </span>
        <span class="cg-name">{{ dragEntry.label }}</span>
      </div>
    </Teleport>
  </div>
</template>

<style scoped>
.home {
  height: 100%;
  min-height: 0;
  display: flex;
  flex-direction: column;
  gap: 10px;
}

/* ---- 自定义布局时出现的轻量工具条 ---- */
.hub-tools {
  flex: none;
  display: flex;
  align-items: center;
  justify-content: flex-end;
  gap: 10px;
}
.hub-tools-hint {
  font-size: 11px;
  color: rgba(236, 244, 255, 0.46);
}
.hub-reset {
  height: 26px;
  padding: 0 10px;
  border-radius: 7px;
  border: 1px solid rgba(255, 255, 255, 0.14);
  background: rgba(255, 255, 255, 0.06);
  color: rgba(240, 246, 255, 0.78);
  font-family: var(--ck-font);
  font-size: 11.5px;
  cursor: pointer;
  transition: background 140ms ease, color 140ms ease;
}
.hub-reset:hover {
  background: rgba(255, 255, 255, 0.14);
  color: #fff;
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

/* 每个元素一个网格槽：小 / 中 / 大只决定跨几列（长度） */
.bento-item {
  position: relative;
  min-width: 0;
}
.bento-item.s-small {
  grid-column: span 1;
}
.bento-item.s-medium {
  grid-column: span 2;
}
.bento-item.s-large {
  grid-column: span 4;
}
.bento-item.is-clock {
  grid-row: span 2;
}
.bento-item > .bcard {
  height: 100%;
  width: 100%;
}
.bento-item.dragging {
  opacity: 0.32;
}

/* 插入指示线：按目标元素的四边就近显示 */
.bento-item.drop-left::before,
.bento-item.drop-right::after,
.bento-item.drop-top::before,
.bento-item.drop-bottom::after {
  content: '';
  position: absolute;
  border-radius: 3px;
  background: var(--ck-accent, #a5c8ff);
  box-shadow: 0 0 10px color-mix(in srgb, var(--ck-accent, #a5c8ff) 75%, transparent);
  z-index: 4;
  pointer-events: none;
}
.bento-item.drop-left::before {
  top: -2px;
  bottom: -2px;
  left: -7px;
  width: 3px;
}
.bento-item.drop-right::after {
  top: -2px;
  bottom: -2px;
  right: -7px;
  width: 3px;
}
.bento-item.drop-top::before {
  top: -7px;
  left: -2px;
  right: -2px;
  height: 3px;
}
.bento-item.drop-bottom::after {
  bottom: -7px;
  left: -2px;
  right: -2px;
  height: 3px;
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

/* ---- 日历时钟卡 ---- */
.clock-card {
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
  transition: opacity 140ms ease;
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
/* 大宽度时限制月历过宽，避免日期格被拉散 */
.bento-item.s-large .cal {
  max-width: 480px;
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

/* ---- 模块卡（沿用原 Bento 彩色卡视觉） ---- */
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
  transition: transform 160ms ease, color 160ms ease, opacity 140ms ease;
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
.mod-card.large .mc-body {
  max-width: 46%;
}

/* ---- 模块自报区块 ---- */
.extra-card {
  padding: 14px 16px 16px;
  overflow: visible;
}

/* ---- 卡片右上角宽度按钮：悬停时替换原来的右上角元素（↗ / 实时徽标） ---- */
.card-resize {
  position: absolute;
  top: 10px;
  right: 12px;
  z-index: 3;
  display: grid;
  place-items: center;
  width: 24px;
  height: 24px;
  padding: 0;
  border: 1px solid rgba(255, 255, 255, 0.16);
  border-radius: 7px;
  background: rgba(20, 28, 42, 0.62);
  color: rgba(240, 246, 255, 0.86);
  cursor: pointer;
  opacity: 0;
  transform: scale(0.9);
  transition: opacity 140ms ease, transform 140ms ease, background 140ms ease, color 140ms ease;
}
.card-resize svg {
  width: 13px;
  height: 13px;
}
.bento-item:hover .card-resize,
.bento-item:focus-within .card-resize {
  opacity: 1;
  transform: none;
}
.card-resize:hover {
  background: rgba(255, 255, 255, 0.2);
  color: #fff;
}
.bento-item:hover .mc-arrow,
.bento-item:focus-within .mc-arrow,
.bento-item:hover .live-pill,
.bento-item:focus-within .live-pill {
  opacity: 0;
}

/* ---- 宽度菜单（Teleport 到 body，但仍带组件 scope 属性） ---- */
.tile-menu-scrim {
  position: fixed;
  inset: 0;
  z-index: 4500;
}
.tile-menu {
  position: fixed;
  z-index: 4501;
  width: 176px;
  padding: 6px;
  border-radius: 10px;
  border: 1px solid var(--ck-line-strong, rgba(255, 255, 255, 0.22));
  background: var(--ck-panel-solid, #141b28);
  box-shadow: var(--ck-shadow-e3, 0 18px 48px rgba(0, 0, 0, 0.4));
  color: var(--ck-on-surface, #f2f6ff);
  font-family: var(--ck-font);
  animation: tm-in 120ms cubic-bezier(0.16, 1, 0.3, 1);
}
@keyframes tm-in {
  from {
    opacity: 0;
    transform: translateY(-4px) scale(0.98);
  }
  to {
    opacity: 1;
    transform: none;
  }
}
.tm-title {
  padding: 4px 8px 6px;
  font-size: 10.5px;
  font-weight: 600;
  letter-spacing: 0.08em;
  color: var(--ck-on-surface-3, rgba(220, 230, 247, 0.56));
  white-space: nowrap;
  overflow: hidden;
  text-overflow: ellipsis;
}
.tm-item {
  display: flex;
  align-items: center;
  gap: 9px;
  width: 100%;
  padding: 7px 8px;
  border: none;
  border-radius: 7px;
  background: transparent;
  color: inherit;
  font-family: inherit;
  text-align: left;
  cursor: pointer;
  transition: background 120ms ease;
}
.tm-item:hover {
  background: var(--ck-panel-hover, rgba(255, 255, 255, 0.1));
}
.tm-item.active {
  background: color-mix(in srgb, var(--ck-accent, #a5c8ff) 18%, transparent);
}
.tm-preview {
  flex: none;
  display: grid;
  place-items: center;
  width: 30px;
  height: 20px;
  border-radius: 4px;
  background: rgba(255, 255, 255, 0.06);
}
.tm-preview i {
  display: block;
  height: 7px;
  border-radius: 2px;
  background: linear-gradient(155deg, #a5c8ff, #6f9cff);
}
.tm-text {
  display: flex;
  flex-direction: column;
  gap: 1px;
  min-width: 0;
}
.tm-text b {
  font-size: 12.5px;
  font-weight: 600;
}
.tm-text small {
  font-size: 10.5px;
  color: var(--ck-on-surface-3, rgba(220, 230, 247, 0.56));
}
.tm-check {
  margin-left: auto;
  font-size: 12px;
  color: var(--ck-accent, #a5c8ff);
}

/* ---- 拖动时跟随指针的卡片幽灵 ---- */
.card-ghost {
  position: fixed;
  z-index: 4600;
  transform: translate(-50%, -50%) rotate(-1.2deg);
  display: flex;
  align-items: center;
  gap: 10px;
  padding: 0 14px;
  border-radius: 14px;
  border: 1px solid color-mix(in srgb, var(--mc-accent) 52%, transparent);
  background: linear-gradient(162deg, color-mix(in srgb, var(--mc-accent) 24%, #1b2536) 0%, #151d2b 100%);
  box-shadow: 0 18px 42px rgba(0, 0, 0, 0.42);
  color: #fff;
  font-family: var(--ck-font);
  pointer-events: none;
  opacity: 0.94;
  overflow: hidden;
}
.cg-ico {
  flex: none;
  display: grid;
  place-items: center;
  width: 30px;
  height: 30px;
  border-radius: 8px;
}
.cg-ico svg {
  width: 16px;
  height: 16px;
}
.cg-name {
  min-width: 0;
  font-size: 13.5px;
  font-weight: 700;
  white-space: nowrap;
  overflow: hidden;
  text-overflow: ellipsis;
}

:global(html.ck-hub-dragging),
:global(html.ck-hub-dragging *) {
  cursor: grabbing !important;
  user-select: none !important;
}

@media (max-width: 1180px) {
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
  .bento-item.s-medium,
  .bento-item.s-large {
    grid-column: span 2;
  }
  .extra-card {
    padding: 12px;
  }
}
</style>
