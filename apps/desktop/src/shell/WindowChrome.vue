<script setup lang="ts">
/**
 * 双端窗口 chrome（brief §6）：
 * macOS：44px 顶栏，左交通灯 + 右搜索入口
 * Windows：40px 标题栏，左 ☰ + 应用名 + 搜索，右窗口键
 * M0 先做视觉与占位交互；托盘/菜单/热键在 M4 接真。
 */
import { computed, onBeforeUnmount, onMounted, ref } from 'vue'
import { isTauri, usePlatform } from '@ck/kernel'
import { paletteState } from './paletteState'

const { isMac, chromeHeight } = usePlatform()

/**
 * 最大化状态：右上角「最大化 / 还原」图标要跟着变。
 * 来源三条——启动时查一次、窗口尺寸变化时再查（最大化/还原必然改尺寸）、
 * 自己点按钮后立刻查（不等事件）。
 */
const maximized = ref(false)
let stopResize: (() => void) | null = null
let syncTimer: number | null = null

async function win() {
  const { getCurrentWindow } = await import('@tauri-apps/api/window')
  return getCurrentWindow()
}

async function syncMaximized() {
  if (!isTauri()) return
  try {
    maximized.value = await (await win()).isMaximized()
  } catch {
    /* 窗口还没就绪 */
  }
}

/** 拖拽改变尺寸时 onResized 会连续触发，节流一下再查 */
function scheduleSync() {
  if (syncTimer !== null) window.clearTimeout(syncTimer)
  syncTimer = window.setTimeout(() => {
    syncTimer = null
    void syncMaximized()
  }, 80)
}

async function toggleMaximize() {
  if (!isTauri()) return
  const w = await win()
  await w.toggleMaximize()
  // 立刻回读，别等 onResized（Windows 上最大化事件偶尔晚一拍，图标会闪一下旧状态）
  await syncMaximized()
}

onMounted(async () => {
  if (!isTauri()) return
  await syncMaximized()
  try {
    stopResize = await (await win()).onResized(() => scheduleSync())
  } catch {
    /* 事件订阅失败不影响按钮 */
  }
})

onBeforeUnmount(() => {
  stopResize?.()
  if (syncTimer !== null) window.clearTimeout(syncTimer)
})

const searchPlaceholder = computed(() =>
  isMac ? '搜索或运行命令' : '搜索或运行命令'
)
const searchHotkey = computed(() => (isMac ? '⌘K' : 'Ctrl K'))

/**
 * 手动拖拽（M5 修复"窗口无法拖动"）：不再依赖 Tauri 的 drag-region 属性探测，
 * mousedown 时自行调 startDragging——行为确定性 100%。
 * 命中规则：按下点在 data-tauri-drag-region 标记内，且不在任何交互控件上。
 */
/**
 * 拖拽 + 双击最大化。
 *
 * ⚠ 为什么不用 @dblclick：mousedown 里一调 `startDragging()`，窗口就进入系统的拖拽循环
 * （Windows 上是 WM_NCLBUTTONDOWN + HTCAPTION），第二次点击被这个循环吃掉，
 * webview 根本收不到 dblclick —— 表现就是"双击标题栏没反应"。
 * 所以双击只能自己在 mousedown 里按「时间 + 位移」判定，并在第二次按下时
 * **不进拖拽循环**，直接切换最大化。
 */
const DOUBLE_CLICK_MS = 320
const DOUBLE_CLICK_SLOP = 6
let lastDownAt = 0
let lastDownX = 0
let lastDownY = 0

/** 标题栏上哪些地方不该触发拖拽/双击（控件自己处理） */
function onControl(target: EventTarget | null): boolean {
  const el = target as HTMLElement | null
  return !!el?.closest('button, input, select, textarea, a, [role="button"]')
}

async function dragStart(e: MouseEvent) {
  if (e.button !== 0 || !isTauri()) return
  const target = e.target as HTMLElement
  if (onControl(target)) return
  if (!target.closest('[data-tauri-drag-region]')) return

  const now = Date.now()
  const near =
    Math.abs(e.clientX - lastDownX) <= DOUBLE_CLICK_SLOP &&
    Math.abs(e.clientY - lastDownY) <= DOUBLE_CLICK_SLOP
  if (now - lastDownAt <= DOUBLE_CLICK_MS && near) {
    lastDownAt = 0
    e.preventDefault()
    await toggleMaximize()
    return
  }

  lastDownAt = now
  lastDownX = e.clientX
  lastDownY = e.clientY
  e.preventDefault()
  try {
    await (await win()).startDragging()
  } catch {
    /* 窗口不可拖时忽略 */
  }
}

async function windowAction(action: 'minimize' | 'maximize' | 'close') {
  if (!isTauri()) return
  const w = await win()
  if (action === 'close') await w.close()
  else if (action === 'minimize') await w.minimize()
  else await toggleMaximize()
}
</script>

<template>
  <!-- macOS：交通灯左，搜索右，整体 overlay 于 44px 顶栏 -->
  <header
    v-if="isMac"
    class="chrome mac"
    :style="{ height: `${chromeHeight}px` }"
    data-tauri-drag-region
    @mousedown="dragStart"
  >
    <div class="lights" data-tauri-drag-region>
      <button class="light red" type="button" @click="windowAction('close')" />
      <button class="light yellow" type="button" @click="windowAction('minimize')" />
      <button
        class="light green"
        type="button"
        :title="maximized ? '还原' : '最大化'"
        @click="windowAction('maximize')"
      />
    </div>
    <div class="spacer" data-tauri-drag-region />
    <div class="search" role="button" @click="paletteState.open = true">
      <span class="placeholder" data-tauri-drag-region>{{ searchPlaceholder }}</span>
      <span class="hotkey" data-tauri-drag-region>{{ searchHotkey }}</span>
    </div>
  </header>

  <!-- Windows：左 ☰ + 应用名，中搜索，右三键（46×40 命中区） -->
  <header
    v-else
    class="chrome win"
    :style="{ height: `${chromeHeight}px` }"
    data-tauri-drag-region
    @mousedown="dragStart"
  >
    <button class="menu-btn" type="button" title="菜单">
      <svg class="ico" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.3" stroke-linecap="round" stroke-linejoin="round">
        <path d="M2.5 4.5h11M2.5 8h11M2.5 11.5h11" />
      </svg>
    </button>
    <span class="app-name" data-tauri-drag-region>ConsoleKit</span>
    <div class="spacer" data-tauri-drag-region />
    <div class="search win-search" role="button" @click="paletteState.open = true">
      <span class="placeholder" data-tauri-drag-region>{{ searchPlaceholder }}</span>
      <span class="hotkey" data-tauri-drag-region>{{ searchHotkey }}</span>
    </div>
    <div class="win-controls">
      <button class="win-btn" type="button" title="最小化" @click="windowAction('minimize')">
        <svg class="ico" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.3" stroke-linecap="round" stroke-linejoin="round">
          <path d="M3.5 8h9" />
        </svg>
      </button>
      <button
        class="win-btn"
        type="button"
        :title="maximized ? '还原' : '最大化'"
        @click="windowAction('maximize')"
      >
        <!-- 还原：两个叠放的方框；最大化：一个方框 -->
        <svg
          v-if="maximized"
          class="ico"
          viewBox="0 0 16 16"
          fill="none"
          stroke="currentColor"
          stroke-width="1.3"
          stroke-linecap="round"
          stroke-linejoin="round"
        >
          <rect x="3.2" y="5.6" width="7.2" height="7.2" rx="1" />
          <path d="M5.7 5.6V4.5a1.2 1.2 0 0 1 1.2-1.2h4.9a1.2 1.2 0 0 1 1.2 1.2v4.9a1.2 1.2 0 0 1-1.2 1.2h-1.1" />
        </svg>
        <svg
          v-else
          class="ico"
          viewBox="0 0 16 16"
          fill="none"
          stroke="currentColor"
          stroke-width="1.3"
          stroke-linecap="round"
          stroke-linejoin="round"
        >
          <rect x="3.7" y="3.7" width="8.6" height="8.6" rx="1" />
        </svg>
      </button>
      <button class="win-btn close" type="button" title="关闭" @click="windowAction('close')">
        <svg class="ico" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.3" stroke-linecap="round" stroke-linejoin="round">
          <path d="M4 4l8 8M12 4l-8 8" />
        </svg>
      </button>
    </div>
  </header>
</template>

<style scoped>
.chrome {
  display: flex;
  align-items: center;
  gap: 8px;
  flex: none;
  width: 100%;
  padding-left: 20px;
  padding-right: 0;
  /* 顶栏 = 半透明玻璃 + 白色发丝线（对齐 AppMgr .top-app-bar） */
  background: var(--ck-glass);
  border-bottom: 1px solid var(--ck-glass-line);
}
.chrome.mac {
  padding-right: 16px;
}
.lights {
  display: flex;
  gap: 8px;
}
.light {
  width: 12px;
  height: 12px;
  border-radius: 50%;
  border: none;
  padding: 0;
  cursor: pointer;
}
.light.red {
  background: #ff5f57;
}
.light.yellow {
  background: #febc2e;
}
.light.green {
  background: #28c840;
}
.spacer {
  flex: 1;
}
.app-name {
  font-size: 12px;
  font-weight: 600;
  color: var(--ck-on-surface);
}
.menu-btn {
  display: flex;
  align-items: center;
  justify-content: center;
  width: 32px;
  height: 28px;
  border: none;
  background: transparent;
  border-radius: 6px;
  color: var(--ck-on-surface-2);
  cursor: pointer;
  transition: background var(--ck-dur) var(--ck-ease), color var(--ck-dur) var(--ck-ease);
}
.menu-btn:hover {
  background: var(--ck-panel-sunken);
}
.search {
  display: flex;
  align-items: center;
  gap: 6px;
  width: 248px;
  height: 28px;
  padding: 0 6px 0 10px;
  border-radius: var(--ck-radius-m);
  background: var(--ck-panel);
  border: 1px solid var(--ck-line);
  box-sizing: border-box;
  transition: border-color var(--ck-dur) var(--ck-ease), box-shadow var(--ck-dur) var(--ck-ease);
}
.search:hover {
  border-color: var(--ck-line-strong);
}
.win-search {
  width: 240px;
}
.placeholder {
  flex: 1;
  font-size: 12px;
  color: var(--ck-on-surface-3);
}
.hotkey {
  height: 20px;
  padding: 0 6px;
  border-radius: var(--ck-radius-s);
  background: var(--ck-panel-sunken);
  color: var(--ck-on-surface-2);
  font-size: 11px;
  line-height: 20px;
}
.win-controls {
  display: flex;
  height: 100%;
}
.win-btn {
  display: flex;
  align-items: center;
  justify-content: center;
  width: 46px;
  height: 100%;
  border: none;
  background: transparent;
  color: var(--ck-on-surface-2);
  cursor: pointer;
  transition: background var(--ck-dur) var(--ck-ease), color var(--ck-dur) var(--ck-ease);
}
.win-btn:hover {
  background: var(--ck-panel-sunken);
}
.win-btn.close:hover {
  background: #e81123;
  color: #fff;
}
</style>
