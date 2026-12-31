<script setup lang="ts">
/**
 * 双端窗口 chrome（brief §6）：
 * macOS：44px 顶栏（HIG），左交通灯 + 右搜索入口
 * Windows：32px 标题栏（Fluent 2），左 ☰ + 应用名 + 搜索，右 46×32 窗口键
 * M0 先做视觉与占位交互；托盘/菜单/热键在 M4 接真。
 */
import { computed, onBeforeUnmount, onMounted, ref } from 'vue'
import { isTauri, usePlatform } from '@ck/kernel'
import { paletteState } from './paletteState'
import { registry } from '../registry'

const { isMac, chromeHeight, shortcut } = usePlatform()

/**
 * 最大化状态：右上角「最大化 / 还原」图标要跟着变。
 * 来源三条——启动时查一次、窗口尺寸变化时再查（最大化/还原必然改尺寸）、
 * 自己点按钮后立刻查（不等事件）。
 */
const maximized = ref(false)
let stopResize: (() => void) | null = null
let syncTimer: number | null = null
let stopClose: (() => void) | null = null
let closeByPass = false

/** 退出确认：有模块报告后台任务仍在运行时弹出 */
const closePrompt = ref<{
  title: string
  message: string
  detail?: string
  stopLabel?: string
  guards: Array<{ stopAll: () => Promise<void> }>
} | null>(null)
const closeBusy = ref(false)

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

/** 真正的关闭动作（绕过守卫） */
async function doClose() {
  closeByPass = true
  try {
    await (await win()).close()
  } catch {
    /* 窗口已销毁 */
  }
}

/** 关闭前询问各域退出守卫；无提示直接关窗 */
async function handleCloseRequest() {
  if (closePrompt.value || closeBusy.value) return
  const guards = registry
    .all()
    .map((m) => m.quitGuard?.())
    .filter((g): g is NonNullable<typeof g> => !!g)
  const prompts = guards
    .map((g) => ({ g, p: g.prompt() }))
    .filter((x): x is { g: (typeof guards)[number]; p: NonNullable<ReturnType<(typeof guards)[number]['prompt']>> } => !!x.p)
  if (prompts.length === 0) {
    await doClose()
    return
  }
  const first = prompts[0].p
  closePrompt.value = {
    title: first.title,
    message: first.message,
    detail: first.detail,
    stopLabel: first.stopLabel,
    guards: prompts.map((x) => x.g),
  }
}

async function closeAndKeepRunning() {
  closePrompt.value = null
  await doClose()
}

async function closeAndStopAll() {
  if (!closePrompt.value) return
  closeBusy.value = true
  try {
    await Promise.allSettled(closePrompt.value.guards.map((g) => g.stopAll()))
  } finally {
    closeBusy.value = false
  }
  closePrompt.value = null
  await doClose()
}

onMounted(async () => {
  if (!isTauri()) return
  await syncMaximized()
  try {
    stopResize = await (await win()).onResized(() => scheduleSync())
  } catch {
    /* 事件订阅失败不影响按钮 */
  }
  try {
    stopClose = await (await win()).onCloseRequested((event) => {
      if (closeByPass) return
      event.preventDefault()
      void handleCloseRequest()
    })
  } catch {
    /* 没有关闭事件 API 时退化为直接关闭 */
  }
})

onBeforeUnmount(() => {
  stopResize?.()
  stopClose?.()
  if (syncTimer !== null) window.clearTimeout(syncTimer)
})

const searchPlaceholder = '搜索或运行命令'
const searchHotkey = computed(() => shortcut('palette'))

/**
 * 拖拽 + 双击最大化：交给 Tauri 内置的 drag-region 脚本（窗口脚本 drag.js）。
 *
 * ⚠ 不要在这里再挂 @mousedown 自己调 startDragging：
 * Tauri 2.12 的内置脚本已经在 document 的 mousedown 上处理了
 * `data-tauri-drag-region`：detail=1 发 start_dragging，detail=2 发
 * internal_toggle_maximize（Windows/Linux 在 mousedown 触发，macOS 在 mouseup 且
 * 未移动鼠标时触发）。两套逻辑同时存在时 Windows 会「自定义 toggle + 内置 toggle」
 * 连发两次 → 最大化后立刻被还原（表现为双击放不大）；macOS 的时序不同看起来正常。
 *
 * 所以这里只保留自定义窗口按钮（最小化/最大化/关闭），拖拽和双击全部交给内置脚本；
 * 模板里把 header 标成 data-tauri-drag-region="deep"（非交互区域整片可拖），
 * 搜索/按钮等交互控件不继承拖拽。
 */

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
    data-tauri-drag-region="deep"
  >
    <div class="lights">
      <button class="light red" type="button" data-glyph="×" title="关闭" @click="windowAction('close')" />
      <button class="light yellow" type="button" data-glyph="−" title="最小化" @click="windowAction('minimize')" />
      <button
        class="light green"
        type="button"
        data-glyph="+"
        :title="maximized ? '还原' : '最大化'"
        @click="windowAction('maximize')"
      />
    </div>
    <div class="spacer" />
    <div class="search" role="button" tabindex="0" aria-label="搜索或运行命令" @click="paletteState.open = true" @keydown.enter.prevent="paletteState.open = true" @keydown.space.prevent="paletteState.open = true">
      <span class="placeholder">{{ searchPlaceholder }}</span>
      <span class="hotkey">{{ searchHotkey }}</span>
    </div>
  </header>

  <!-- Windows：左 ☰ + 应用名，中搜索，右三键（46×40 命中区） -->
  <header
    v-else
    class="chrome win"
    :style="{ height: `${chromeHeight}px` }"
    data-tauri-drag-region="deep"
  >
    <button class="menu-btn" type="button" title="菜单与命令" aria-label="菜单与命令" @click="paletteState.open = true">
      <svg class="ico" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.3" stroke-linecap="round" stroke-linejoin="round">
        <path d="M2.5 4.5h11M2.5 8h11M2.5 11.5h11" />
      </svg>
    </button>
    <span class="app-name">ConsoleKit</span>
    <div class="spacer" />
    <div class="search win-search" role="button" tabindex="0" aria-label="搜索或运行命令" @click="paletteState.open = true" @keydown.enter.prevent="paletteState.open = true" @keydown.space.prevent="paletteState.open = true">
      <span class="placeholder">{{ searchPlaceholder }}</span>
      <span class="hotkey">{{ searchHotkey }}</span>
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

  <!-- 退出确认：有命令在运行 -->
  <Teleport to="body">
    <div v-if="closePrompt" class="ck-close-scrim" @click.self="closePrompt = null">
      <div class="ck-close-dialog" role="dialog" aria-modal="true">
        <h3>{{ closePrompt.title }}</h3>
        <p>{{ closePrompt.message }}</p>
        <div v-if="closePrompt.detail" class="ck-close-detail mono">{{ closePrompt.detail }}</div>
        <div class="ck-close-actions">
          <button class="ck-btn ghost" type="button" :disabled="closeBusy" @click="closePrompt = null">取消</button>
          <button class="ck-btn ghost" type="button" :disabled="closeBusy" @click="closeAndKeepRunning">
            仅退出（保留运行）
          </button>
          <button class="ck-btn danger" type="button" :disabled="closeBusy" @click="closeAndStopAll">
            {{ closeBusy ? '正在停止…' : closePrompt.stopLabel || '停止并退出' }}
          </button>
        </div>
      </div>
    </div>
  </Teleport>
</template>

<style>
.ck-close-scrim {
  position: fixed;
  inset: 0;
  z-index: 9999;
  display: grid;
  place-items: center;
  background: rgba(3, 6, 12, 0.6);
  backdrop-filter: blur(3px);
}
.ck-close-dialog {
  width: min(440px, calc(100vw - 48px));
  padding: 20px 22px 18px;
  border-radius: 16px;
  border: 1px solid rgba(255, 255, 255, 0.14);
  background: #141b28;
  color: #f4f7ff;
  box-shadow: 0 24px 64px rgba(0, 0, 0, 0.5);
  font-family: var(--ck-font, system-ui, sans-serif);
}
.ck-close-dialog h3 {
  margin: 0 0 8px;
  font-size: 15px;
  font-weight: 600;
}
.ck-close-dialog p {
  margin: 0 0 10px;
  font-size: 12px;
  line-height: 1.7;
  color: rgba(236, 242, 253, 0.78);
}
.ck-close-detail {
  margin-bottom: 16px;
  padding: 8px 10px;
  border-radius: 8px;
  background: rgba(255, 255, 255, 0.05);
  border: 1px solid rgba(255, 255, 255, 0.08);
  font-size: 11px;
  color: rgba(236, 242, 253, 0.72);
  word-break: break-all;
}
.ck-close-actions {
  display: flex;
  justify-content: flex-end;
  gap: 8px;
  flex-wrap: wrap;
}
.ck-btn {
  height: 30px;
  padding: 0 12px;
  border-radius: 8px;
  border: 1px solid rgba(255, 255, 255, 0.16);
  background: rgba(255, 255, 255, 0.06);
  color: #eaf1ff;
  font-size: 12px;
  cursor: pointer;
}
.ck-btn:hover {
  background: rgba(255, 255, 255, 0.12);
}
.ck-btn.danger {
  border-color: rgba(255, 125, 149, 0.55);
  background: rgba(255, 125, 149, 0.16);
  color: #ffb3c2;
}
.ck-btn:disabled {
  opacity: 0.6;
  cursor: default;
}
</style>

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
  position: relative;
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
.chrome .light:hover::after {
  content: attr(data-glyph);
  position: absolute;
  inset: 0;
  display: grid;
  place-items: center;
  font-size: 9px;
  font-weight: 700;
  color: rgba(0, 0, 0, 0.55);
}
.chrome .light:focus-visible {
  box-shadow: var(--ck-focus-ring);
  outline: none;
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
  width: clamp(180px, 22vw, 248px);
  height: 24px;
  padding: 0 6px 0 10px;
  border-radius: var(--ck-radius-m);
  background: var(--ck-panel);
  border: 1px solid var(--ck-line);
  box-sizing: border-box;
  cursor: pointer;
  transition: border-color var(--ck-dur) var(--ck-ease), box-shadow var(--ck-dur) var(--ck-ease);
}
.search:hover {
  border-color: var(--ck-line-strong);
}
.search:focus-visible {
  box-shadow: var(--ck-focus-ring);
  outline: none;
}
.win-search {
  width: clamp(180px, 20vw, 240px);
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
  background: var(--ck-panel-hover);
}
.win-btn:focus-visible {
  box-shadow: inset 0 0 0 2px var(--ck-accent);
  outline: none;
}
.win-btn.close:hover {
  background: #c42b1c;
  color: #fff;
}
</style>
