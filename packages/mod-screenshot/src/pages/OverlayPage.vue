<script setup lang="ts">
/**
 * 全屏截图选区覆盖层（业界截图习惯）：
 * - 铺满目标屏幕显示冻结帧，不占主窗弹窗；
 * - 拖拽自由框选 / 选区内拖动 / 8 个控制点缩放 / 十字准星；
 * - 自动识别区域：悬停高亮窗口并单击选中（Rust xcap 枚举的窗口边界），
 *   另有「智能识别内容」按背景色差自动找出内容区；
 * - Enter 或双击确认 → screenshot__commit 裁剪入库；Esc 取消 → 不留历史。
 */
import { computed, onBeforeUnmount, onMounted, ref } from 'vue'
import { useRoute } from 'vue-router'
import {
  ipc,
  shellOverlayFinish,
  shellOverlayGet,
  windowClose,
} from '@ck/kernel'
import {
  clampRect,
  detectContentRegion,
  findWindowAt,
  normalizeRect,
  pointInRect,
  rectArea,
  windowRect,
  type DetectedWindow,
  type Rect,
} from '../region'

type Handle = 'nw' | 'n' | 'ne' | 'e' | 'se' | 's' | 'sw' | 'w'
type DragMode = 'new' | 'move' | 'resize'
const HANDLES: Handle[] = ['nw', 'n', 'ne', 'e', 'se', 's', 'sw', 'w']

const route = useRoute()
const sessionId = String(route.query.session ?? '')
const root = ref<HTMLElement | null>(null)
const imgEl = ref<HTMLImageElement | null>(null)

const dataUrl = ref('')
const frameW = ref(0)
const frameH = ref(0)
const windows = ref<DetectedWindow[]>([])
const rect = ref<Rect | null>(null)
const hoverWin = ref<DetectedWindow | null>(null)
const cursor = ref<{ x: number; y: number }>({ x: 0, y: 0 })
const autoWindow = ref(true)
const busy = ref(false)
const error = ref('')

let dragMode: DragMode | null = null
let activeHandle: Handle | null = null
let start = { x: 0, y: 0 }
let origRect: Rect | null = null
let clickCandidate: DetectedWindow | null = null
let pointerId = -1

const px = (v: number) => `${frameW.value ? (v / frameW.value) * 100 : 0}%`
const py = (v: number) => `${frameH.value ? (v / frameH.value) * 100 : 0}%`

const r = computed(() => rect.value)
const sizeText = computed(() =>
  r.value ? `${r.value.width} × ${r.value.height}` : '拖拽框选区域'
)
/** 四块暗化遮罩，选区内部保持原亮度；无选区时全屏轻暗化 */
const masks = computed(() => {
  const q = r.value
  if (!q || q.width <= 0 || q.height <= 0) {
    return {
      top: { top: '0', left: '0', width: '100%', height: '100%', opacity: 0.65 },
      bottom: null, left: null, right: null,
    }
  }
  return {
    top: { top: '0', left: '0', width: '100%', height: py(q.y), opacity: 1 },
    bottom: { top: py(q.y + q.height), left: '0', width: '100%', bottom: '0', opacity: 1 },
    left: { top: py(q.y), left: '0', width: px(q.x), height: py(q.height), opacity: 1 },
    right: {
      top: py(q.y),
      left: px(q.x + q.width),
      right: '0',
      height: py(q.height),
      opacity: 1,
    },
  }
})

function toFrame(e: { clientX: number; clientY: number }) {
  const el = root.value
  if (!el) return { x: 0, y: 0 }
  const b = el.getBoundingClientRect()
  return {
    x: ((e.clientX - b.left) / Math.max(1, b.width)) * frameW.value,
    y: ((e.clientY - b.top) / Math.max(1, b.height)) * frameH.value,
  }
}

/** 手柄容差换算为帧像素，保证不同分辨率下手感一致 */
function handleTolerance(): number {
  const el = root.value
  const ratio = el ? frameW.value / Math.max(1, el.clientWidth) : 1
  return 10 * ratio
}

function handleAt(p: { x: number; y: number }): Handle | null {
  const q = rect.value
  if (!q) return null
  const t = handleTolerance()
  const left = q.x, right = q.x + q.width, top = q.y, bottom = q.y + q.height
  const nearL = Math.abs(p.x - left) <= t
  const nearR = Math.abs(p.x - right) <= t
  const nearT = Math.abs(p.y - top) <= t
  const nearB = Math.abs(p.y - bottom) <= t
  if (nearL && nearT) return 'nw'
  if (nearR && nearT) return 'ne'
  if (nearL && nearB) return 'sw'
  if (nearR && nearB) return 'se'
  if (nearT && p.x >= left - t && p.x <= right + t) return 'n'
  if (nearB && p.x >= left - t && p.x <= right + t) return 's'
  if (nearL && p.y >= top - t && p.y <= bottom + t) return 'w'
  if (nearR && p.y >= top - t && p.y <= bottom + t) return 'e'
  return null
}

function onPointerDown(e: PointerEvent) {
  if (busy.value || e.button !== 0) return
  error.value = ''
  const p = toFrame(e)
  start = p
  pointerId = e.pointerId
  root.value?.setPointerCapture(e.pointerId)

  const h = handleAt(p)
  if (h && rect.value) {
    dragMode = 'resize'
    activeHandle = h
    origRect = { ...rect.value }
    return
  }
  if (rect.value && pointInRect(p.x, p.y, rect.value)) {
    dragMode = 'move'
    activeHandle = null
    origRect = { ...rect.value }
    return
  }

  // 开始新框选；若只是单击，pointerup 时改用自动识别窗口
  clickCandidate = autoWindow.value
    ? findWindowAt(windows.value, p.x, p.y, frameW.value, frameH.value)
    : null
  dragMode = 'new'
  activeHandle = null
  origRect = null
  hoverWin.value = null
  rect.value = { x: p.x, y: p.y, width: 0, height: 0 }
}

function onHandleDown(e: PointerEvent, h: Handle) {
  e.stopPropagation()
  if (busy.value || !rect.value) return
  error.value = ''
  start = toFrame(e)
  pointerId = e.pointerId
  root.value?.setPointerCapture(e.pointerId)
  dragMode = 'resize'
  activeHandle = h
  origRect = { ...rect.value }
}

function onPointerMove(e: PointerEvent) {
  const p = toFrame(e)
  cursor.value = p
  if (!dragMode) {
    hoverWin.value = autoWindow.value && !rect.value
      ? findWindowAt(windows.value, p.x, p.y, frameW.value, frameH.value)
      : null
    return
  }
  if (dragMode === 'new') {
    rect.value = normalizeRect(start.x, start.y, p.x, p.y)
    return
  }
  if (!origRect) return
  const dx = p.x - start.x
  const dy = p.y - start.y
  if (dragMode === 'move') {
    const moved = { x: origRect.x + dx, y: origRect.y + dy, width: origRect.width, height: origRect.height }
    const cx = Math.max(0, Math.min(moved.x, frameW.value - moved.width))
    const cy = Math.max(0, Math.min(moved.y, frameH.value - moved.height))
    rect.value = { ...moved, x: cx, y: cy }
    return
  }
  const q = { ...origRect }
  const minSize = 4
  const h = activeHandle
  if (h?.includes('w')) {
    const right = q.x + q.width
    q.x = Math.min(Math.max(0, q.x + dx), right - minSize)
    q.width = right - q.x
  }
  if (h?.includes('e')) q.width = Math.max(minSize, Math.min(q.width + dx, frameW.value - q.x))
  if (h?.includes('n')) {
    const bottom = q.y + q.height
    q.y = Math.min(Math.max(0, q.y + dy), bottom - minSize)
    q.height = bottom - q.y
  }
  if (h?.includes('s')) q.height = Math.max(minSize, Math.min(q.height + dy, frameH.value - q.y))
  rect.value = q
}

function onPointerUp(e: PointerEvent) {
  if (!dragMode) return
  if (pointerId >= 0) {
    try { root.value?.releasePointerCapture(pointerId) } catch { /* 已释放 */ }
  }
  pointerId = -1
  const p = toFrame(e)
  const mode = dragMode
  dragMode = null
  activeHandle = null

  if (mode === 'new') {
    const moved = Math.hypot(p.x - start.x, p.y - start.y)
    const visualTol = handleTolerance() * 0.45
    if (moved < visualTol) {
      // 单击：若命中自动识别窗口则整窗选中，否则视为清空
      rect.value = clickCandidate ? clampRect(windowRect(clickCandidate), frameW.value, frameH.value) : null
      hoverWin.value = clickCandidate ? null : autoWindow.value
        ? findWindowAt(windows.value, p.x, p.y, frameW.value, frameH.value)
        : null
    } else if (rect.value && rectArea(rect.value) < 16) {
      rect.value = null
    } else if (rect.value) {
      rect.value = clampRect(rect.value, frameW.value, frameH.value)
    }
  }
  clickCandidate = null
}

/** 智能识别内容区域：降采样后走背景色差 + 投影算法 */
function autoDetectContent() {
  error.value = ''
  const img = imgEl.value
  if (!img || !frameW.value) return
  const scale = Math.min(1, 240 / frameW.value)
  const sw = Math.max(8, Math.round(frameW.value * scale))
  const sh = Math.max(8, Math.round(frameH.value * scale))
  const c = document.createElement('canvas')
  c.width = sw; c.height = sh
  const ctx = c.getContext('2d', { willReadFrequently: true })
  if (!ctx) return
  ctx.drawImage(img, 0, 0, sw, sh)
  const detected = detectContentRegion(ctx.getImageData(0, 0, sw, sh), frameW.value / sw, frameH.value / sh)
  if (detected) {
    rect.value = clampRect(detected, frameW.value, frameH.value)
  } else {
    error.value = '未识别到明显的内容边界，请手动框选或点击窗口自动识别'
  }
}

function selectFull() {
  rect.value = { x: 0, y: 0, width: frameW.value, height: frameH.value }
  hoverWin.value = null
}

async function commit() {
  if (!rect.value || busy.value) return
  busy.value = true
  error.value = ''
  try {
    const res = await ipc<{ item: unknown; dataUrl: string }>('screenshot', 'commit', {
      sessionId,
      rect: rect.value,
    })
    await shellOverlayFinish({
      sessionId,
      cancelled: false,
      item: res.item,
      dataUrl: res.dataUrl,
    })
    await windowClose()
  } catch (e) {
    error.value = String((e as { message?: string })?.message ?? e)
    busy.value = false
  }
}

async function cancel() {
  if (busy.value) return
  busy.value = true
  try {
    await ipc('screenshot', 'cancel', { sessionId })
    await shellOverlayFinish({ sessionId, cancelled: true })
  } catch {
    /* 关闭窗口时销毁事件也会兜底通知主窗 */
  }
  await windowClose()
}

function onKey(e: KeyboardEvent) {
  if (e.key === 'Escape') { e.preventDefault(); void cancel() }
  else if (e.key === 'Enter' && rect.value && rectArea(rect.value) >= 16) {
    e.preventDefault(); void commit()
  }
}

onMounted(async () => {
  window.addEventListener('keydown', onKey, true)
  try {
    const info = await shellOverlayGet()
    if (!info?.dataUrl) {
      error.value = '截图会话已失效，按 Esc 退出'
      return
    }
    const url = info.dataUrl
    await new Promise<void>((resolve, reject) => {
      const img = new Image()
      img.onload = () => {
        frameW.value = img.naturalWidth
        frameH.value = img.naturalHeight
        dataUrl.value = url
        resolve()
      }
      img.onerror = () => reject(new Error('冻结帧加载失败'))
      img.src = url
    })
    windows.value = Array.isArray(info.windows) ? (info.windows as DetectedWindow[]) : []
  } catch (e) {
    error.value = String((e as { message?: string })?.message ?? e)
  }
})

onBeforeUnmount(() => window.removeEventListener('keydown', onKey, true))
</script>

<template>
  <div
    ref="root"
    class="overlay-root"
    @pointerdown="onPointerDown"
    @pointermove="onPointerMove"
    @pointerup="onPointerUp"
    @dblclick="r && rectArea(r) >= 16 && commit()"
  >
    <img ref="imgEl" class="frame" :src="dataUrl" alt="" draggable="false" />

    <!-- 选区外暗化 -->
    <div v-for="(m, k) in masks" v-show="m" :key="k" class="mask" :style="m ?? undefined" />

    <!-- 十字准星 -->
    <template v-if="!dragMode">
      <div class="cross-x" :style="{ top: py(cursor.y) }" />
      <div class="cross-y" :style="{ left: px(cursor.x) }" />
    </template>

    <!-- 自动识别窗口高亮 -->
    <div
      v-if="autoWindow && hoverWin && !r && !dragMode"
      class="win-highlight"
      :style="{ left: px(hoverWin.x), top: py(hoverWin.y), width: px(hoverWin.width), height: py(hoverWin.height) }"
    >
      <span class="win-label">{{ hoverWin.title || hoverWin.appName || '窗口' }} · 单击选中</span>
    </div>

    <!-- 选区框 + 控制点 -->
    <template v-if="r && r.width > 0 && r.height > 0">
      <div
        class="selection"
        :style="{ left: px(r.x), top: py(r.y), width: px(r.width), height: py(r.height) }"
      >
        <span v-for="h in HANDLES" :key="h" class="handle" :class="`h-${h}`" @pointerdown="onHandleDown($event, h)" />
        <span class="size-tag" :class="{ outside: r.y < 34 }">{{ sizeText }}</span>
      </div>
    </template>

    <!-- 顶部提示 -->
    <div class="hint" @pointerdown.stop>
      <span>拖拽框选 · 单击窗口自动识别 · 双击 / Enter 确认 · Esc 取消</span>
    </div>

    <!-- 浮动工具条 -->
    <div class="bar" @pointerdown.stop>
      <button type="button" :class="{ on: autoWindow }" @click="autoWindow = !autoWindow">
        自动识别窗口 {{ autoWindow ? '开' : '关' }}
      </button>
      <button type="button" @click="autoDetectContent">智能识别内容</button>
      <button type="button" @click="selectFull">全屏</button>
      <span class="sep" />
      <span class="dim">{{ sizeText }}</span>
      <span class="sep" />
      <button type="button" @click="cancel">取消</button>
      <button class="primary" type="button" :disabled="!r || r.width < 4 || r.height < 4 || busy" @click="commit">
        确定
      </button>
    </div>

    <div v-if="error" class="toast" @pointerdown.stop>{{ error }}</div>
  </div>
</template>

<style>
/* 覆盖层是独立 webview：清掉 App.vue 的全局不透明底色，才能透出冻结帧与桌面 */
html, body, #app {
  background: transparent !important;
}
</style>

<style scoped>
.overlay-root {
  position: fixed;
  inset: 0;
  width: 100vw;
  height: 100vh;
  overflow: hidden;
  cursor: crosshair;
  user-select: none;
  background: transparent;
  touch-action: none;
}
.frame {
  position: absolute;
  inset: 0;
  width: 100%;
  height: 100%;
  object-fit: fill;
  pointer-events: none;
}
.mask {
  position: absolute;
  background: rgba(0, 0, 0, 0.42);
  pointer-events: none;
}
.cross-x, .cross-y {
  position: absolute;
  pointer-events: none;
  background: rgba(255, 255, 255, 0.35);
}
.cross-x { left: 0; right: 0; height: 1px; }
.cross-y { top: 0; bottom: 0; width: 1px; }
.win-highlight {
  position: absolute;
  border: 2px solid #4da3ff;
  background: rgba(77, 163, 255, 0.12);
  box-shadow: 0 0 0 1px rgba(0, 0, 0, 0.4);
  pointer-events: none;
}
.win-label {
  position: absolute;
  left: 0;
  bottom: calc(100% + 4px);
  max-width: 360px;
  padding: 3px 8px;
  border-radius: 5px;
  background: #2d8cf0;
  color: #fff;
  font-size: 12px;
  white-space: nowrap;
  overflow: hidden;
  text-overflow: ellipsis;
}
.selection {
  position: absolute;
  border: 1px solid #4da3ff;
  box-shadow: 0 0 0 1px rgba(0, 0, 0, 0.35);
  pointer-events: none;
}
.handle {
  position: absolute;
  width: 10px;
  height: 10px;
  background: #fff;
  border: 1px solid #2d8cf0;
  border-radius: 2px;
  pointer-events: auto;
  transform: translate(-50%, -50%);
}
.h-nw { left: 0; top: 0; cursor: nwse-resize; }
.h-n  { left: 50%; top: 0; cursor: ns-resize; }
.h-ne { left: 100%; top: 0; cursor: nesw-resize; }
.h-e  { left: 100%; top: 50%; cursor: ew-resize; }
.h-se { left: 100%; top: 100%; cursor: nwse-resize; }
.h-s  { left: 50%; top: 100%; cursor: ns-resize; }
.h-sw { left: 0; top: 100%; cursor: nesw-resize; }
.h-w  { left: 0; top: 50%; cursor: ew-resize; }
.size-tag {
  position: absolute;
  left: 0;
  top: calc(100% + 6px);
  padding: 2px 7px;
  border-radius: 4px;
  background: rgba(18, 18, 22, 0.85);
  color: #fff;
  font-size: 11px;
  font-variant-numeric: tabular-nums;
  white-space: nowrap;
}
.size-tag.outside { top: auto; bottom: calc(100% + 6px); }
.hint, .bar {
  position: absolute;
  left: 50%;
  transform: translateX(-50%);
  display: flex;
  align-items: center;
  gap: 8px;
  border-radius: 999px;
  background: rgba(18, 18, 22, 0.88);
  color: #e8e8ee;
  font-size: 12px;
  font-family: -apple-system, BlinkMacSystemFont, "Segoe UI", sans-serif;
  backdrop-filter: blur(8px);
  box-shadow: 0 6px 24px rgba(0, 0, 0, 0.35);
  white-space: nowrap;
}
.hint {
  top: 16px;
  padding: 7px 16px;
  color: rgba(232, 232, 238, 0.82);
}
.bar { bottom: 20px; padding: 6px 8px; }
.bar button {
  height: 28px;
  padding: 0 12px;
  border: 1px solid transparent;
  border-radius: 999px;
  background: rgba(255, 255, 255, 0.1);
  color: #e8e8ee;
  font-size: 12px;
  font-family: inherit;
  cursor: pointer;
}
.bar button:hover { background: rgba(255, 255, 255, 0.18); }
.bar button.on { border-color: #4da3ff; color: #8cc8ff; background: rgba(77, 163, 255, 0.18); }
.bar button.primary { background: #2d8cf0; color: #fff; font-weight: 600; }
.bar button.primary:hover { background: #4da3ff; }
.bar button:disabled { opacity: 0.4; cursor: default; }
.bar .sep { width: 1px; height: 16px; background: rgba(255, 255, 255, 0.18); }
.bar .dim { padding: 0 4px; font-variant-numeric: tabular-nums; color: rgba(232, 232, 238, 0.7); }
.toast {
  position: absolute;
  left: 50%;
  bottom: 72px;
  transform: translateX(-50%);
  padding: 8px 14px;
  border-radius: 8px;
  background: #b42318;
  color: #fff;
  font-size: 12px;
}
</style>
