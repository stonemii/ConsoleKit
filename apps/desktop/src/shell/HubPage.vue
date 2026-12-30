<script setup lang="ts">
/**
 * W-01 工作台首页（Win10 磁贴改版）：
 * - 左侧保留「日期与时间」卡片（实时时钟 + 月历）；
 * - 右侧模块卡片改为 Win10 开始菜单式磁贴板：小（1×1）/ 中（2×2）/ 大（4×4）三档尺寸，
 *   拖动磁贴可自由调整排列顺序，右键或磁贴右上角按钮可改尺寸；
 * - 磁贴顺序与尺寸持久化到 localStorage（ck.hub.tiles.v1），可一键恢复默认；
 * - 模块自报区块（快速启动 / 运行中）仍在底部整行展示，拔掉模块自动消失。
 */
import { computed, nextTick, onBeforeUnmount, onMounted, ref } from 'vue'
import { useRouter } from 'vue-router'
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
// 磁贴尺寸与布局模型
// ---------------------------------------------------------------------------
type TileSize = 'small' | 'medium' | 'large'

interface SizeOption {
  id: TileSize
  label: string
  hint: string
  span: number
}

const SIZE_OPTIONS: SizeOption[] = [
  { id: 'small', label: '小', hint: '1×1 · 仅图标', span: 1 },
  { id: 'medium', label: '中', hint: '2×2 · 图标与名称', span: 2 },
  { id: 'large', label: '大', hint: '4×4 · 数量与说明', span: 4 },
]
const SIZE_SPAN: Record<TileSize, number> = { small: 1, medium: 2, large: 4 }
const SIZE_LABELS: Record<TileSize, string> = { small: '小', medium: '中', large: '大' }
/** 首次使用的默认尺寸：MOD 磁贴保持旧版宽卡的存在感，其余中号 */
const DEFAULT_SIZES: Record<string, TileSize> = { mods: 'large' }
const LAYOUT_KEY = 'ck.hub.tiles.v1'
const GRID_GAP = 8
const TILE_MAX = 104
const TILE_MIN = 56

interface TileLayout {
  order: string[]
  sizes: Record<string, TileSize>
}

function isTileSize(v: unknown): v is TileSize {
  return v === 'small' || v === 'medium' || v === 'large'
}

function loadLayout(): TileLayout {
  const fallback: TileLayout = { order: [], sizes: {} }
  try {
    const raw = localStorage.getItem(LAYOUT_KEY)
    if (!raw) return fallback
    const parsed = JSON.parse(raw) as Partial<TileLayout> | null
    const rawOrder = parsed?.order
    const order = Array.isArray(rawOrder)
      ? rawOrder.filter((id): id is string => typeof id === 'string')
      : []
    const sizes: Record<string, TileSize> = {}
    if (parsed?.sizes && typeof parsed.sizes === 'object') {
      for (const [k, v] of Object.entries(parsed.sizes)) {
        if (isTileSize(v)) sizes[k] = v
      }
    }
    return { order, sizes }
  } catch {
    return fallback
  }
}

const layout = ref<TileLayout>(loadLayout())

function saveLayout() {
  try {
    localStorage.setItem(LAYOUT_KEY, JSON.stringify(layout.value))
  } catch {
    /* 存储不可用时当前会话仍生效 */
  }
}

/** 模块卡的默认主次顺序：未知模块排最后 */
const CARD_ORDER = ['app', 'skill', 'command', 'bookmark', 'mods', 'clippings', 'screenshot', 'notes']
const DEFAULT_UNIT = 104

const orderedModules = computed(() => {
  const all = [...registry.all()].sort((a, b) => {
    const ra = CARD_ORDER.indexOf(String(a.id))
    const rb = CARD_ORDER.indexOf(String(b.id))
    return (ra === -1 ? 99 : ra) - (rb === -1 ? 99 : rb)
  })
  const byId = new Map(all.map((m) => [String(m.id), m]))
  const out: typeof all = []
  for (const id of layout.value.order) {
    const m = byId.get(id)
    if (m) {
      out.push(m)
      byId.delete(id)
    }
  }
  for (const m of all) {
    if (byId.has(String(m.id))) out.push(m)
  }
  return out
})

const moduleTiles = computed(() =>
  orderedModules.value.map((m) => {
    const id = String(m.id)
    const skin: ModuleSkin = skinOf(id)
    const savedSize = layout.value.sizes[id]
    const size: TileSize = isTileSize(savedSize) ? savedSize : (DEFAULT_SIZES[id] ?? 'medium')
    return {
      id,
      skin,
      icon: iconPaths(id),
      size,
      count: statsMap.value[id]?.count ?? null,
      loaded: statsLoaded.value,
    }
  })
)

function tileTitle(skin: ModuleSkin, size: TileSize): string {
  return `${skin.title} · ${skin.desc}（${SIZE_LABELS[size]}磁贴，右键可调整大小）`
}

// ---------------------------------------------------------------------------
// 响应式磁贴网格：按可用宽度决定列数与单元尺寸
// ---------------------------------------------------------------------------
const boardEl = ref<HTMLElement | null>(null)
const boardW = ref(0)
let boardRo: ResizeObserver | undefined

const boardCols = computed(() => {
  const w = boardW.value
  if (w <= 0) return 8
  if (w >= 800) return 8
  if (w >= 580) return 6
  if (w >= 420) return 4
  return 3
})

const tileUnit = computed(() => {
  const w = boardW.value
  if (w <= 0) return DEFAULT_UNIT
  const cols = boardCols.value
  const fit = Math.floor((w - GRID_GAP * (cols - 1)) / cols)
  return Math.max(TILE_MIN, Math.min(TILE_MAX, fit))
})

const gridStyle = computed(() => ({
  '--cols': String(boardCols.value),
  '--unit': `${tileUnit.value}px`,
  '--gap': `${GRID_GAP}px`,
}))

function spanOf(size: TileSize): number {
  return Math.min(SIZE_SPAN[size], boardCols.value)
}

// ---------------------------------------------------------------------------
// 磁贴大小菜单（点击/右键触发；Teleport 避免被滚动容器裁切）
// ---------------------------------------------------------------------------
interface SizeMenuState {
  id: string
  x: number
  y: number
  current: TileSize
}
const sizeMenu = ref<SizeMenuState | null>(null)
const MENU_W = 176
const MENU_H = 168

function openSizeMenu(e: MouseEvent, id: string) {
  e.preventDefault()
  e.stopPropagation()
  const tile = moduleTiles.value.find((t) => t.id === id)
  if (!tile) return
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
  sizeMenu.value = { id, x, y, current: tile.size }
}

function closeSizeMenu() {
  sizeMenu.value = null
}

function applyTileSize(id: string, size: TileSize) {
  layout.value = { ...layout.value, sizes: { ...layout.value.sizes, [id]: size } }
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
// 拖动排列：按下后移动超过阈值才算拖动，松手时按目标磁贴插入前后
// ---------------------------------------------------------------------------
const dragId = ref<string | null>(null)
const dragOverId = ref<string | null>(null)
const dragPos = ref<'before' | 'after'>('before')
const dragPoint = ref({ x: 0, y: 0 })
const dragTile = computed(() => moduleTiles.value.find((t) => t.id === dragId.value) ?? null)

const ghostSize = computed(() => {
  const t = dragTile.value
  if (!t) return DEFAULT_UNIT
  const span = Math.min(SIZE_SPAN[t.size], boardCols.value)
  return Math.min(230, span * tileUnit.value + (span - 1) * GRID_GAP)
})

interface PendingDrag {
  id: string
  pointerId: number
  x: number
  y: number
  active: boolean
}
let pendingDrag: PendingDrag | null = null
let suppressClick = false

function onTilePointerDown(e: PointerEvent, id: string) {
  if (e.button !== 0) return
  const target = e.target as HTMLElement | null
  if (target?.closest('.tile-resize')) return
  closeSizeMenu()
  pendingDrag = { id, pointerId: e.pointerId, x: e.clientX, y: e.clientY, active: false }
  window.addEventListener('pointermove', onTilePointerMove)
  window.addEventListener('pointerup', onTilePointerUp)
  window.addEventListener('pointercancel', onTilePointerCancel)
}

function detachDragListeners() {
  window.removeEventListener('pointermove', onTilePointerMove)
  window.removeEventListener('pointerup', onTilePointerUp)
  window.removeEventListener('pointercancel', onTilePointerCancel)
}

function onTilePointerMove(e: PointerEvent) {
  if (!pendingDrag || e.pointerId !== pendingDrag.pointerId) return
  const dx = e.clientX - pendingDrag.x
  const dy = e.clientY - pendingDrag.y
  if (!pendingDrag.active) {
    if (Math.hypot(dx, dy) < 7) return
    pendingDrag.active = true
    dragId.value = pendingDrag.id
    dragPoint.value = { x: e.clientX, y: e.clientY }
    document.documentElement.classList.add('ck-tile-dragging')
  }
  e.preventDefault()
  dragPoint.value = { x: e.clientX, y: e.clientY }
  const el = document.elementFromPoint(e.clientX, e.clientY)
  const slot = el?.closest<HTMLElement>('[data-tile-id]')
  const overId = slot?.dataset.tileId ?? null
  if (slot && overId && overId !== pendingDrag.id) {
    const rect = slot.getBoundingClientRect()
    dragOverId.value = overId
    dragPos.value = e.clientX < rect.left + rect.width / 2 ? 'before' : 'after'
  } else {
    dragOverId.value = null
  }
}

function moveTile(fromId: string, targetId: string, pos: 'before' | 'after') {
  const order = orderedModules.value.map((m) => String(m.id))
  const from = order.indexOf(fromId)
  if (from < 0 || fromId === targetId) return
  order.splice(from, 1)
  let insert = order.indexOf(targetId)
  if (insert < 0) return
  if (pos === 'after') insert += 1
  order.splice(insert, 0, fromId)
  layout.value = { ...layout.value, order }
  saveLayout()
}

function finishDrag(commit: boolean) {
  const pending = pendingDrag
  detachDragListeners()
  pendingDrag = null
  if (!pending) return
  if (pending.active) {
    if (commit && dragOverId.value) moveTile(pending.id, dragOverId.value, dragPos.value)
    suppressClick = true
    window.setTimeout(() => {
      suppressClick = false
    }, 0)
  }
  dragId.value = null
  dragOverId.value = null
  document.documentElement.classList.remove('ck-tile-dragging')
}

function onTilePointerUp(e: PointerEvent) {
  if (!pendingDrag || e.pointerId !== pendingDrag.pointerId) return
  finishDrag(true)
}

function onTilePointerCancel(e: PointerEvent) {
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
// 模块自报区块与问候
// ---------------------------------------------------------------------------
const sections = computed(() => registry.all().flatMap((m) => m.hubSections ?? []))

const greeting = computed(() => {
  const h = new Date().getHours()
  if (h < 6) return '夜深了'
  if (h < 12) return '早上好'
  if (h < 14) return '中午好'
  if (h < 18) return '下午好'
  return '晚上好'
})

// ---------------------------------------------------------------------------
// 实时时钟与月历
// ---------------------------------------------------------------------------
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
  void nextTick(() => {
    const el = boardEl.value
    if (!el) return
    boardW.value = Math.floor(el.getBoundingClientRect().width)
    boardRo = new ResizeObserver((entries) => {
      boardW.value = Math.floor(entries[0]?.contentRect.width ?? 0)
    })
    boardRo.observe(el)
  })
})

onBeforeUnmount(() => {
  if (ticker !== undefined) window.clearInterval(ticker)
  window.removeEventListener('keydown', onHubKey)
  boardRo?.disconnect()
  detachDragListeners()
  document.documentElement.classList.remove('ck-tile-dragging')
})
</script>

<template>
  <div class="home">
    <div class="home-main">
      <!-- 日期与时间 -->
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

      <!-- Win10 磁贴板 -->
      <section class="tile-board" aria-label="模块磁贴">
        <header class="board-head">
          <div class="board-title">
            <span class="bt-ico" aria-hidden="true">
              <svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.3">
                <rect x="2.2" y="2.2" width="5" height="5" rx="0.8" />
                <rect x="8.8" y="2.2" width="5" height="5" rx="0.8" />
                <rect x="2.2" y="8.8" width="5" height="5" rx="0.8" />
                <rect x="8.8" y="8.8" width="5" height="5" rx="0.8" />
              </svg>
            </span>
            模块磁贴
            <span class="board-hint">拖动排列 · 小 / 中 / 大三种尺寸</span>
          </div>
          <div class="board-actions">
            <button
              v-if="layoutCustomized"
              class="board-btn"
              type="button"
              title="恢复默认顺序与尺寸"
              @click="resetLayout"
            >
              恢复默认
            </button>
          </div>
        </header>

        <div ref="boardEl" class="tile-grid" :style="gridStyle">
          <div
            v-for="m in moduleTiles"
            :key="m.id"
            class="tile-slot"
            :class="[
              `s-${m.size}`,
              {
                dragging: dragId === m.id,
                'drop-before': dragOverId === m.id && dragPos === 'before',
                'drop-after': dragOverId === m.id && dragPos === 'after',
              },
            ]"
            :data-tile-id="m.id"
            :style="{
              gridColumn: `span ${spanOf(m.size)}`,
              gridRow: `span ${spanOf(m.size)}`,
              '--tile-bg': m.skin.tile,
              '--tile-ink': m.skin.tileInk,
              '--mc-accent': m.skin.accent,
            }"
          >
            <button
              class="tile"
              :class="m.size"
              type="button"
              :title="tileTitle(m.skin, m.size)"
              :aria-label="`打开${m.skin.title}`"
              @pointerdown="onTilePointerDown($event, m.id)"
              @click="openModule(m.id)"
              @contextmenu.prevent="openSizeMenu($event, m.id)"
            >
              <template v-if="m.size === 'small'">
                <span class="tile-ico sm" aria-hidden="true">
                  <svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.35" stroke-linecap="round" stroke-linejoin="round">
                    <path v-for="(d, i) in m.icon" :key="i" :d="d" />
                  </svg>
                </span>
              </template>

              <template v-else-if="m.size === 'medium'">
                <span class="tile-ico" aria-hidden="true">
                  <svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.35" stroke-linecap="round" stroke-linejoin="round">
                    <path v-for="(d, i) in m.icon" :key="i" :d="d" />
                  </svg>
                </span>
                <span class="tile-meta">
                  <span class="tile-name">{{ m.skin.title }}</span>
                  <span v-if="m.loaded" class="tile-sub">{{ m.count }} {{ m.skin.unit }}</span>
                  <span v-else class="tile-sub dim">加载中…</span>
                </span>
                <span class="tile-wm" aria-hidden="true">
                  <svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.1" stroke-linecap="round" stroke-linejoin="round">
                    <path v-for="(d, i) in m.icon" :key="i" :d="d" />
                  </svg>
                </span>
              </template>

              <template v-else>
                <header class="tile-top">
                  <span class="tile-ico lg" aria-hidden="true">
                    <svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.35" stroke-linecap="round" stroke-linejoin="round">
                      <path v-for="(d, i) in m.icon" :key="i" :d="d" />
                    </svg>
                  </span>
                  <span class="tile-name lg">{{ m.skin.title }}</span>
                </header>
                <div class="tile-big">
                  <b v-if="m.loaded">{{ m.count }}</b>
                  <b v-else class="dim">…</b>
                  <small>{{ m.skin.unit }}</small>
                </div>
                <footer class="tile-foot">
                  <span class="tile-en">{{ m.skin.en }}</span>
                  <p class="tile-desc">{{ m.skin.desc }}</p>
                </footer>
                <span class="tile-wm lg" aria-hidden="true">
                  <svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1" stroke-linecap="round" stroke-linejoin="round">
                    <path v-for="(d, i) in m.icon" :key="i" :d="d" />
                  </svg>
                </span>
              </template>
            </button>

            <button
              class="tile-resize"
              type="button"
              :title="`调整「${m.skin.title}」磁贴大小`"
              :aria-label="`调整${m.skin.title}磁贴大小`"
              @pointerdown.stop
              @click="openSizeMenu($event, m.id)"
            >
              <svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round">
                <path d="M9.5 2.5h4v4" />
                <path d="M13.5 2.5 9 7" />
                <path d="M6.5 13.5h-4v-4" />
                <path d="M2.5 13.5 7 9" />
              </svg>
            </button>
          </div>
        </div>
      </section>
    </div>

    <!-- 模块自报区块（快速启动 / 运行中） -->
    <div v-if="sections.length" class="home-extra">
      <div v-for="(sec, i) in sections" :key="i" class="bcard extra-card">
        <component :is="sec" />
      </div>
    </div>

    <!-- 磁贴大小菜单与拖动幽灵 -->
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
          aria-label="磁贴大小"
          @contextmenu.prevent
        >
          <div class="tm-title">磁贴大小</div>
          <button
            v-for="opt in SIZE_OPTIONS"
            :key="opt.id"
            class="tm-item"
            :class="{ active: sizeMenu.current === opt.id }"
            type="button"
            role="menuitemradio"
            :aria-checked="sizeMenu.current === opt.id"
            @click="applyTileSize(sizeMenu.id, opt.id)"
          >
            <span class="tm-preview" :class="opt.id" aria-hidden="true"><i /></span>
            <span class="tm-text">
              <b>{{ opt.label }}</b>
              <small>{{ opt.hint }}</small>
            </span>
            <span v-if="sizeMenu.current === opt.id" class="tm-check" aria-hidden="true">✓</span>
          </button>
        </div>
      </template>

      <div
        v-if="dragTile"
        class="tile-ghost"
        :style="{
          left: dragPoint.x + 'px',
          top: dragPoint.y + 'px',
          width: ghostSize + 'px',
          height: ghostSize + 'px',
          '--tile-bg': dragTile.skin.tile,
          '--tile-ink': dragTile.skin.tileInk,
        }"
        aria-hidden="true"
      >
        <span class="tg-ico">
          <svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.35" stroke-linecap="round" stroke-linejoin="round">
            <path v-for="(d, i) in dragTile.icon" :key="i" :d="d" />
          </svg>
        </span>
        <span class="tg-name">{{ dragTile.skin.title }}</span>
      </div>
    </Teleport>
  </div>
</template>

<style scoped>
.home {
  height: 100%;
  min-height: 0;
  overflow-y: auto;
  padding-right: 4px;
  display: flex;
  flex-direction: column;
  gap: 14px;
}
.home::-webkit-scrollbar {
  width: 6px;
}
.home::-webkit-scrollbar-thumb {
  background: rgba(255, 255, 255, 0.16);
  border-radius: 999px;
}
.home::-webkit-scrollbar-track {
  background: transparent;
}

.home-main {
  display: grid;
  grid-template-columns: minmax(300px, 348px) minmax(0, 1fr);
  gap: 16px;
  align-items: start;
}

/* ---- 卡片基础（时钟卡 / 额外区块） ---- */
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

/* ==========================================================================
 * Win10 式磁贴板
 * ========================================================================== */
.tile-board {
  min-width: 0;
  padding: 13px 14px 16px;
  border-radius: 14px;
  border: 1px solid rgba(255, 255, 255, 0.08);
  background: rgba(255, 255, 255, 0.035);
  box-shadow: 0 10px 26px rgba(0, 0, 0, 0.14), inset 0 1px 0 rgba(255, 255, 255, 0.05);
}
.board-head {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 10px;
  margin-bottom: 12px;
  padding: 0 2px;
}
.board-title {
  display: inline-flex;
  align-items: center;
  gap: 7px;
  min-width: 0;
  font-size: 13px;
  font-weight: 700;
  color: rgba(255, 255, 255, 0.92);
  white-space: nowrap;
}
.bt-ico {
  display: grid;
  place-items: center;
  width: 22px;
  height: 22px;
  border-radius: 6px;
  background: rgba(255, 255, 255, 0.1);
  color: rgba(255, 255, 255, 0.86);
}
.bt-ico svg {
  width: 13px;
  height: 13px;
}
.board-hint {
  font-size: 11px;
  font-weight: 500;
  color: rgba(236, 244, 255, 0.46);
  white-space: nowrap;
  overflow: hidden;
  text-overflow: ellipsis;
}
.board-actions {
  flex: none;
}
.board-btn {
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
.board-btn:hover {
  background: rgba(255, 255, 255, 0.14);
  color: #fff;
}

.tile-grid {
  display: grid;
  grid-template-columns: repeat(var(--cols, 8), var(--unit, 104px));
  grid-auto-rows: var(--unit, 104px);
  gap: var(--gap, 8px);
  grid-auto-flow: row dense;
  justify-content: start;
  align-content: start;
  min-width: 0;
}

.tile-slot {
  position: relative;
  min-width: 0;
  min-height: 0;
}
.tile-slot.dragging {
  opacity: 0.32;
}
.tile-slot.drop-before::before,
.tile-slot.drop-after::after {
  content: '';
  position: absolute;
  top: -2px;
  bottom: -2px;
  width: 3px;
  border-radius: 3px;
  background: var(--ck-accent, #a5c8ff);
  box-shadow: 0 0 10px color-mix(in srgb, var(--ck-accent, #a5c8ff) 75%, transparent);
  z-index: 4;
  pointer-events: none;
}
.tile-slot.drop-before::before {
  left: -6px;
}
.tile-slot.drop-after::after {
  right: -6px;
}

/* 磁贴本体：Win10 风格纯色方块、直角、按下收缩 */
.tile {
  position: relative;
  display: flex;
  flex-direction: column;
  width: 100%;
  height: 100%;
  padding: 12px;
  border: 1px solid rgba(255, 255, 255, 0.14);
  border-radius: 4px;
  background: var(--tile-bg);
  color: var(--tile-ink);
  font-family: var(--ck-font);
  text-align: left;
  cursor: pointer;
  overflow: hidden;
  box-shadow: 0 3px 10px rgba(0, 0, 0, 0.18);
  transition: transform 140ms cubic-bezier(0.16, 1, 0.3, 1), box-shadow 160ms ease,
    filter 140ms ease, border-color 140ms ease;
}
.tile::after {
  content: '';
  position: absolute;
  inset: 0;
  background: linear-gradient(180deg, rgba(255, 255, 255, 0.16), rgba(255, 255, 255, 0) 45%);
  opacity: 0;
  transition: opacity 160ms ease;
  pointer-events: none;
}
.tile:hover {
  filter: brightness(1.05);
  border-color: rgba(255, 255, 255, 0.42);
  box-shadow: 0 8px 20px rgba(0, 0, 0, 0.28);
  transform: translateY(-1px);
}
.tile:hover::after {
  opacity: 1;
}
.tile:active {
  transform: scale(0.972);
}
.tile:focus-visible {
  outline: 2px solid #fff;
  outline-offset: 2px;
}

.tile-ico {
  position: relative;
  z-index: 1;
  display: grid;
  place-items: center;
  flex: none;
  width: 30px;
  height: 30px;
  border-radius: 3px;
  background: color-mix(in srgb, var(--tile-ink) 14%, transparent);
}
.tile-ico svg {
  width: 18px;
  height: 18px;
}
.tile-ico.sm {
  width: 34px;
  height: 34px;
  background: transparent;
}
.tile-ico.sm svg {
  width: 30px;
  height: 30px;
}
.tile-ico.lg {
  width: 40px;
  height: 40px;
}
.tile-ico.lg svg {
  width: 24px;
  height: 24px;
}

.tile.small {
  align-items: center;
  justify-content: center;
  padding: 8px;
}
.tile.medium {
  gap: 8px;
}
.tile-meta {
  position: relative;
  z-index: 1;
  margin-top: auto;
  display: flex;
  flex-direction: column;
  gap: 2px;
  min-width: 0;
}
.tile-name {
  min-width: 0;
  font-size: 15px;
  font-weight: 700;
  line-height: 1.25;
  letter-spacing: 0.01em;
  white-space: nowrap;
  overflow: hidden;
  text-overflow: ellipsis;
}
.tile-name.lg {
  font-size: 17px;
}
.tile-sub {
  font-size: 11px;
  font-weight: 600;
  opacity: 0.68;
  white-space: nowrap;
  overflow: hidden;
  text-overflow: ellipsis;
}
.tile-sub.dim {
  opacity: 0.45;
}

.tile-wm {
  position: absolute;
  right: -6px;
  bottom: -10px;
  color: var(--tile-ink);
  opacity: 0.1;
  pointer-events: none;
}
.tile-wm svg {
  display: block;
  width: 96px;
  height: 96px;
}
.tile-wm.lg {
  right: -18px;
  bottom: -24px;
}
.tile-wm.lg svg {
  width: 220px;
  height: 220px;
}

.tile.large {
  gap: 10px;
  padding: 18px;
}
.tile-top {
  position: relative;
  z-index: 1;
  display: flex;
  align-items: center;
  gap: 10px;
  min-width: 0;
}
.tile-big {
  position: relative;
  z-index: 1;
  margin-top: auto;
  display: flex;
  align-items: baseline;
  gap: 8px;
}
.tile-big b {
  font-family: var(--ck-mono);
  font-size: 50px;
  line-height: 0.95;
  font-weight: 800;
  font-variant-numeric: tabular-nums;
}
.tile-big b.dim {
  opacity: 0.5;
}
.tile-big small {
  font-size: 13px;
  font-weight: 600;
  opacity: 0.7;
}
.tile-foot {
  position: relative;
  z-index: 1;
  display: flex;
  flex-direction: column;
  gap: 3px;
  max-width: 78%;
}
.tile-en {
  font-family: var(--ck-mono);
  font-size: 10px;
  font-weight: 700;
  letter-spacing: 0.16em;
  opacity: 0.6;
}
.tile-desc {
  margin: 0;
  font-size: 12px;
  line-height: 1.5;
  opacity: 0.74;
  display: -webkit-box;
  -webkit-line-clamp: 2;
  -webkit-box-orient: vertical;
  overflow: hidden;
}

/* 磁贴右上角尺寸按钮：悬停或键盘聚焦时出现 */
.tile-resize {
  position: absolute;
  top: 6px;
  right: 6px;
  z-index: 3;
  display: grid;
  place-items: center;
  width: 24px;
  height: 24px;
  padding: 0;
  border: 1px solid color-mix(in srgb, var(--tile-ink) 22%, transparent);
  border-radius: 3px;
  background: color-mix(in srgb, var(--tile-ink) 12%, transparent);
  color: var(--tile-ink);
  cursor: pointer;
  opacity: 0;
  transform: scale(0.9);
  transition: opacity 140ms ease, transform 140ms ease, background 140ms ease;
}
.tile-resize svg {
  width: 13px;
  height: 13px;
}
.tile-slot:hover .tile-resize,
.tile-slot:focus-within .tile-resize {
  opacity: 1;
  transform: none;
}
.tile-resize:hover {
  background: color-mix(in srgb, var(--tile-ink) 26%, transparent);
}

/* ---- 大小菜单（Teleport 到 body，但仍带组件 scope 属性） ---- */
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
  width: 26px;
  height: 26px;
  border-radius: 3px;
  background: rgba(255, 255, 255, 0.06);
}
.tm-preview i {
  display: block;
  border-radius: 2px;
  background: linear-gradient(155deg, #a5c8ff, #6f9cff);
}
.tm-preview.small i {
  width: 8px;
  height: 8px;
}
.tm-preview.medium i {
  width: 15px;
  height: 15px;
}
.tm-preview.large i {
  width: 21px;
  height: 21px;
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

/* ---- 拖动时跟随指针的磁贴幽灵 ---- */
.tile-ghost {
  position: fixed;
  z-index: 4600;
  transform: translate(-50%, -50%) rotate(-1.5deg) scale(1.03);
  display: flex;
  flex-direction: column;
  align-items: center;
  justify-content: center;
  gap: 8px;
  padding: 10px;
  border-radius: 4px;
  border: 1px solid rgba(255, 255, 255, 0.42);
  background: var(--tile-bg);
  color: var(--tile-ink);
  box-shadow: 0 18px 40px rgba(0, 0, 0, 0.42);
  pointer-events: none;
  opacity: 0.92;
  font-family: var(--ck-font);
}
.tg-ico svg {
  width: 28px;
  height: 28px;
}
.tg-name {
  max-width: 100%;
  font-size: 12px;
  font-weight: 700;
  white-space: nowrap;
  overflow: hidden;
  text-overflow: ellipsis;
}

/* ---- 模块自报区块 ---- */
.home-extra {
  display: grid;
  grid-template-columns: repeat(auto-fit, minmax(300px, 1fr));
  gap: 12px;
}
.extra-card {
  padding: 14px 16px 16px;
  overflow: visible;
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
@media (max-width: 1080px) {
  .home-main {
    grid-template-columns: minmax(0, 1fr);
  }
  .clock-card {
    width: 100%;
    max-width: 560px;
  }
}
@media (max-width: 720px) {
  .board-hint {
    display: none;
  }
  .extra-card {
    padding: 12px;
  }
}
</style>
