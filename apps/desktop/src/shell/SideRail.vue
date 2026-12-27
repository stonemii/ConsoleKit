<script setup lang="ts">
/**
 * 常驻侧栏（吸收 x-hub 的图标轨道布局）：
 * 默认 56px 收起态（40×40 圆形图标 + hover 名称气泡），可展开到 220px 并拖拽调宽；
 * 主导航由 registry.all() 驱动，底部固定设置 / 快捷键帮助 / 收起按钮。
 * 侧栏全透明，与背景连续平面；表面只属于内容卡片。
 */
import { computed, onMounted, ref } from 'vue'
import { useRoute, useRouter } from 'vue-router'
import { configGet, configSet } from '@ck/kernel'
import { registry } from '../registry'

const emit = defineEmits<{ (e: 'help'): void }>()
const route = useRoute()
const router = useRouter()

interface SidebarPrefs {
  collapsed?: boolean
  width?: number
}

const MIN_W = 160
const MAX_W = 280
const collapsed = ref(true)
const width = ref(220)
const dragging = ref(false)
let startX = 0
let startW = 220

async function persist() {
  try {
    await configSet('sidebar', { collapsed: collapsed.value, width: width.value })
  } catch {
    /* 浏览器预览无 config 命令 */
  }
}

onMounted(async () => {
  try {
    const saved = await configGet<SidebarPrefs>('sidebar')
    if (typeof saved?.collapsed === 'boolean') collapsed.value = saved.collapsed
    if (typeof saved?.width === 'number' && saved.width >= MIN_W && saved.width <= MAX_W) {
      width.value = saved.width
    }
  } catch {
    /* 首次运行用默认值 */
  }
})

function toggleCollapsed() {
  collapsed.value = !collapsed.value
  void persist()
}

function onResizeDown(e: PointerEvent) {
  if (collapsed.value || e.button !== 0) return
  dragging.value = true
  startX = e.clientX
  startW = width.value
  ;(e.currentTarget as HTMLElement).setPointerCapture(e.pointerId)
}

function onResizeMove(e: PointerEvent) {
  if (!dragging.value) return
  width.value = Math.min(MAX_W, Math.max(MIN_W, Math.round(startW + e.clientX - startX)))
}

function onResizeUp(e: PointerEvent) {
  if (!dragging.value) return
  dragging.value = false
  ;(e.currentTarget as HTMLElement).releasePointerCapture(e.pointerId)
  void persist()
}

/** 16×16 线性图标：壳内统一内联 SVG，避免为侧栏单独引图标库 */
const ICONS: Record<string, string[]> = {
  home: ['M2.5 7.5 8 2.5l5.5 5', 'M4.2 6.8V13h7.6V6.8'],
  app: ['M2.5 2.5h4.5v4.5H2.5z', 'M9 2.5h4.5v4.5H9z', 'M2.5 9h4.5v4.5H2.5z', 'M9 9h4.5v4.5H9z'],
  skill: ['M8 1.8l1.6 4.6L14.2 8l-4.6 1.6L8 14.2 6.4 9.6 1.8 8l4.6-1.6z'],
  command: ['M2.5 3h11v10h-11z', 'M4.8 6.2 6.8 8l-2 1.8', 'M8.2 9.8h3.2'],
  bookmark: ['M4.2 2.5h7.6v11L8 11l-3.8 2.5z'],
  clippings: ['M5.5 2.5h5v2h-5z', 'M4 4.5h8v9H4z', 'M6 8h4M6 10.5h3'],
  mods: ['M2.5 5.2 8 2.4l5.5 2.8L8 8z', 'M2.5 8l5.5 2.8L13.5 8', 'M2.5 11l5.5 2.8L13.5 11'],
  screenshot: ['M2.5 5.5V2.5h3', 'M10.5 2.5h3v3', 'M13.5 10.5v3h-3', 'M5.5 13.5h-3v-3'],
  settings: [
    'M8 10.2a2.2 2.2 0 1 0 0-4.4 2.2 2.2 0 0 0 0 4.4z',
    'M8 1.8v1.6M8 12.6v1.6M1.8 8h1.6M12.6 8h1.6M3.6 3.6l1.1 1.1M11.3 11.3l1.1 1.1M12.4 3.6l-1.1 1.1M4.7 11.3l-1.1 1.1',
  ],
  help: [
    'M8 14.2A6.2 6.2 0 1 0 8 1.8a6.2 6.2 0 0 0 0 12.4z',
    'M6.4 6.2a1.7 1.7 0 1 1 2.3 1.6c-.5.2-.7.6-.7 1.1',
    'M8 11.2h.01',
  ],
  collapse: ['M9.8 4.2 6 8l3.8 3.8'],
  expand: ['M6.2 4.2 10 8l-3.8 3.8'],
}

const items = computed(() => [
  { id: 'hub', path: '/', label: '工作台', icon: 'home' },
  ...registry.all().map((m) => ({ id: m.id, path: `/${m.id}`, label: m.title, icon: m.id })),
])

function isActive(path: string) {
  return path === '/' ? route.path === '/' : route.path === path || route.path.startsWith(`${path}/`)
}

function pathsOf(icon: string): string[] {
  return ICONS[icon] ?? ICONS.app
}

function go(path: string) {
  void router.push(path)
}
</script>

<template>
  <div
    class="rail-wrap"
    :class="{ collapsed, dragging }"
    :style="{ '--rail-w': `${width}px` }"
  >
    <aside class="rail" :class="{ collapsed }" aria-label="应用侧栏">
      <nav class="rail-nav" aria-label="主要导航">
        <button
          v-for="item in items"
          :key="item.id"
          class="rail-item"
          :class="{ active: isActive(item.path) }"
          :data-tip="item.label"
          :aria-current="isActive(item.path) ? 'page' : undefined"
          :aria-label="collapsed ? item.label : undefined"
          type="button"
          @click="go(item.path)"
        >
          <span class="rail-icon" aria-hidden="true">
            <svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round">
              <path v-for="(d, i) in pathsOf(item.icon)" :key="i" :d="d" />
            </svg>
          </span>
          <span class="rail-label">{{ item.label }}</span>
        </button>
      </nav>

      <div class="rail-foot">
        <button
          class="rail-status"
          :class="{ active: route.path.startsWith('/settings') }"
          data-tip="设置"
          :aria-label="collapsed ? '设置' : undefined"
          type="button"
          @click="go('/settings')"
        >
          <span class="rail-icon" aria-hidden="true">
            <svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round">
              <path v-for="(d, i) in pathsOf('settings')" :key="i" :d="d" />
            </svg>
          </span>
          <span class="rail-label">设置</span>
        </button>
        <button
          class="rail-status"
          data-tip="快捷键帮助"
          aria-label="快捷键帮助"
          type="button"
          @click="emit('help')"
        >
          <span class="rail-icon" aria-hidden="true">
            <svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round">
              <path v-for="(d, i) in pathsOf('help')" :key="i" :d="d" />
            </svg>
          </span>
          <span class="rail-label">快捷键帮助</span>
        </button>
        <button
          class="rail-status rail-toggle"
          :data-tip="collapsed ? '展开侧栏' : '收起侧栏'"
          :aria-label="collapsed ? '展开侧栏' : '收起侧栏'"
          type="button"
          @click="toggleCollapsed"
        >
          <span class="rail-icon" aria-hidden="true">
            <svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round">
              <path v-for="(d, i) in pathsOf(collapsed ? 'expand' : 'collapse')" :key="i" :d="d" />
            </svg>
          </span>
          <span class="rail-label">{{ collapsed ? '展开' : '收起' }}</span>
        </button>
      </div>
    </aside>

    <button
      v-if="!collapsed"
      class="rail-resizer"
      type="button"
      aria-label="拖动调整侧栏宽度"
      title="拖动调整侧栏宽度"
      @pointerdown="onResizeDown"
      @pointermove="onResizeMove"
      @pointerup="onResizeUp"
      @pointercancel="onResizeUp"
    />
  </div>
</template>

<style scoped>
.rail-wrap {
  position: relative;
  min-width: 0;
  min-height: 0;
  display: flex;
  background: transparent;
}
.rail {
  width: var(--rail-w, 220px);
  min-width: 0;
  min-height: 0;
  flex: none;
  display: flex;
  flex-direction: column;
  gap: 12px;
  padding: 4px 10px 12px;
  background: transparent;
  transition: width 180ms ease-out, padding 180ms ease-out;
}
.rail.collapsed {
  width: 56px;
  padding: 4px 8px 12px;
}
.rail-wrap.dragging .rail {
  transition: none;
}
.rail-nav {
  display: flex;
  flex-direction: column;
  gap: 4px;
  flex-shrink: 0;
}
.rail-item,
.rail-status {
  position: relative;
  display: flex;
  align-items: center;
  gap: 10px;
  min-height: 36px;
  padding: 0 10px;
  border: 0;
  border-radius: var(--ck-radius-s);
  background: transparent;
  color: var(--ck-on-surface-2);
  font-family: var(--ck-font);
  font-size: 13px;
  font-weight: 500;
  text-align: left;
  cursor: pointer;
  transition: background var(--ck-dur) var(--ck-ease), color var(--ck-dur) var(--ck-ease);
}
.rail-item:hover,
.rail-status:hover {
  background: var(--ck-panel-hover);
  color: var(--ck-on-surface);
}
.rail-item.active,
.rail-status.active {
  background: var(--ck-accent-soft);
  color: var(--ck-accent);
  font-weight: 600;
}
.rail-icon {
  width: 18px;
  height: 18px;
  flex: none;
  display: grid;
  place-items: center;
}
.rail-icon svg {
  width: 16px;
  height: 16px;
}
.rail-label {
  min-width: 0;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.rail-foot {
  margin-top: auto;
  display: flex;
  flex-direction: column;
  gap: 6px;
  flex-shrink: 0;
}
.rail-status {
  min-height: 32px;
  font-size: 12px;
  color: var(--ck-on-surface-3);
}
/* 收起态：40×40 圆形图标 + hover 名称气泡（无滚动容器，纯 CSS 即可） */
.rail.collapsed .rail-nav {
  align-items: center;
  gap: 6px;
}
.rail.collapsed .rail-item {
  justify-content: center;
  width: 40px;
  min-height: 40px;
  padding: 0;
  border-radius: 50%;
}
.rail.collapsed .rail-status {
  justify-content: center;
  min-height: 34px;
  padding: 0;
}
.rail.collapsed .rail-label {
  display: none;
}
.rail.collapsed .rail-item[data-tip]:hover::after,
.rail.collapsed .rail-status[data-tip]:hover::after {
  content: attr(data-tip);
  position: absolute;
  left: calc(100% + 10px);
  top: 50%;
  transform: translateY(-50%);
  z-index: 40;
  padding: 5px 9px;
  border-radius: var(--ck-radius-xs);
  background: var(--ck-panel);
  border: 1px solid var(--ck-line-strong);
  box-shadow: var(--ck-shadow-e2);
  color: var(--ck-on-surface);
  font-size: 12px;
  font-weight: 500;
  white-space: nowrap;
  pointer-events: none;
}
.rail-resizer {
  position: absolute;
  top: 0;
  bottom: 0;
  left: calc(var(--rail-w, 220px) - 2px);
  width: 4px;
  padding: 0;
  border: 0;
  background: transparent;
  cursor: col-resize;
  z-index: 5;
}
.rail-resizer:hover,
.rail-wrap.dragging .rail-resizer {
  background: color-mix(in srgb, var(--ck-accent) 45%, transparent);
}
@media (prefers-reduced-motion: reduce) {
  .rail {
    transition: none;
  }
}
</style>
