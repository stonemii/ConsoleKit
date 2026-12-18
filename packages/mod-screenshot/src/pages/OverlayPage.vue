<script setup lang="ts">
/**
 * 业界截图习惯：一层透明遮罩铺满整个桌面，选区 + 标注全部在这层完成。
 *
 * 阶段 1 select：冻结帧铺在目标显示器上，选区外半透明暗化；拖拽框选 /
 *   窗口悬停高亮并单击整窗选中 / 智能识别内容区 / 全屏。
 * 阶段 2 annotate：选区保持原位不变暗，直接在选区上用文字、序号、箭头、
 *   框选、马赛克、画笔、换色、撤销重做标注；保存 / 复制 / 钉图后关闭覆盖层，
 *   全程不回到主窗口，也不出现弹窗式编辑器。
 */
import { computed, nextTick, onBeforeUnmount, onMounted, ref } from 'vue'
import { useRoute } from 'vue-router'
import {
  ipc,
  shellOverlayFinish,
  shellOverlayGet,
  shellPinShow,
  windowClose,
  type OverlayGeometry,
} from '@ck/kernel'
import {
  COLORS,
  TOOLS,
  drawAnnotations,
  exportAnnotated,
  hitTest,
  nextAnnId,
  type Annotation,
  type BrushAnn,
  type ToolId,
} from '../annotation'
import {
  clampRect,
  cssToFrame,
  detectContentRegion,
  findWindowAt,
  frameToCssRect,
  normalizeRect,
  pointInRect,
  rectArea,
  windowRect,
  type DetectedWindow,
  type OverlayLayout,
  type Rect as RegionRect,
} from '../region'

type Handle = 'nw' | 'n' | 'ne' | 'e' | 'se' | 's' | 'sw' | 'w'
type DragMode = 'new' | 'move' | 'resize'
const HANDLES: Handle[] = ['nw', 'n', 'ne', 'e', 'se', 's', 'sw', 'w']

const route = useRoute()
const sessionId = String(route.query.session ?? '')
const root = ref<HTMLElement | null>(null)
const imgEl = ref<HTMLImageElement | null>(null)
const canvasEl = ref<HTMLCanvasElement | null>(null)
const textInputEl = ref<HTMLInputElement | null>(null)

const geom = ref<OverlayGeometry | null>(null)
const dataUrl = ref('')
const windows = ref<DetectedWindow[]>([])

const phase = ref<'select' | 'annotate'>('select')
const rect = ref<RegionRect | null>(null)
const hoverWin = ref<DetectedWindow | null>(null)
const cursor = ref<{ x: number; y: number }>({ x: 0, y: 0 })
const autoWindow = ref(true)
const busy = ref(false)
const error = ref('')
const toast = ref('')

// 标注状态
const tool = ref<ToolId>('arrow')
const color = ref(COLORS[0])
const stroke = ref(3)
const fontSize = ref(16)
const mosaicBlock = ref(10)
const numStart = ref(1)
let nextNumber = 1
const anns = ref<Annotation[]>([])
const selectedId = ref<string | null>(null)
const draft = ref<Annotation | null>(null)
const textInput = ref<{ x: number; y: number; value: string } | null>(null)
const undoStack = ref<Annotation[][]>([])
const redoStack = ref<Annotation[][]>([])

let dragMode: DragMode | null = null
let activeHandle: Handle | null = null
let start = { x: 0, y: 0 }
let origRect: RegionRect | null = null
let clickCandidate: DetectedWindow | null = null
let pointerId = -1
let annCaptureEl: HTMLElement | null = null
let toastTimer = 0

// 几何换算：frame* 是冻结帧物理像素，monitor*/desktop* 是屏幕逻辑像素（CSS px）
const frameW = computed(() => geom.value?.frameWidth ?? 0)
const frameH = computed(() => geom.value?.frameHeight ?? 0)
const frameLeft = computed(() =>
  geom.value ? geom.value.monitorX - geom.value.desktopX : 0
)
const frameTop = computed(() =>
  geom.value ? geom.value.monitorY - geom.value.desktopY : 0
)
const frameDisplayW = computed(() => geom.value?.monitorWidth || frameW.value)
const frameDisplayH = computed(() => geom.value?.monitorHeight || frameH.value)
/** 物理像素 / CSS 像素，用于让标注粗细在不同 DPI 下视觉一致 */
const dpr = computed(() =>
  frameDisplayW.value > 0 ? frameW.value / frameDisplayW.value : 1
)

const layout = computed<OverlayLayout>(() => ({
  frameW: frameW.value,
  frameH: frameH.value,
  displayW: frameDisplayW.value,
  displayH: frameDisplayH.value,
  offsetX: frameLeft.value,
  offsetY: frameTop.value,
}))
/** 帧坐标 → 覆盖层 CSS 坐标 */
const frameCss = (x: number, y: number) => {
  const p = frameToCssRect({ x, y, width: 0, height: 0 }, layout.value)
  return { left: `${p.left}px`, top: `${p.top}px` }
}
/** 帧矩形 → 覆盖层 CSS 矩形 */
const rectCss = (q: RegionRect) => {
  const p = frameToCssRect(q, layout.value)
  return {
    left: `${p.left}px`,
    top: `${p.top}px`,
    width: `${p.width}px`,
    height: `${p.height}px`,
  }
}

const r = computed(() => rect.value)
const sizeText = computed(() =>
  r.value ? `${r.value.width} × ${r.value.height}` : '拖拽框选区域'
)
const toolHint = computed(() => TOOLS.find((t) => t.id === tool.value)?.hint ?? '')

/** 选区外四块暗化遮罩（选区内透出原亮度）；未选区时整个目标屏轻暗化 */
const masks = computed(() => {
  const q = r.value
  const base = {
    top: { ...frameCss(0, 0), width: `${frameDisplayW.value}px`, height: `${frameDisplayH.value}px`, opacity: 0.3 },
    bottom: null as Record<string, string | number> | null,
    left: null as Record<string, string | number> | null,
    right: null as Record<string, string | number> | null,
  }
  if (!q || q.width <= 0 || q.height <= 0) return base
  const dim = phase.value === 'annotate' ? 0.62 : 0.42
  return {
    top: {
      left: `${frameLeft.value}px`,
      top: `${frameTop.value}px`,
      width: `${frameDisplayW.value}px`,
      height: `${(q.y / Math.max(1, frameH.value)) * frameDisplayH.value}px`,
      opacity: dim,
    },
    bottom: {
      left: `${frameLeft.value}px`,
      top: `${frameTop.value + ((q.y + q.height) / Math.max(1, frameH.value)) * frameDisplayH.value}px`,
      width: `${frameDisplayW.value}px`,
      height: `${Math.max(0, frameDisplayH.value - ((q.y + q.height) / Math.max(1, frameH.value)) * frameDisplayH.value)}px`,
      opacity: dim,
    },
    left: {
      left: `${frameLeft.value}px`,
      top: `${frameTop.value + (q.y / Math.max(1, frameH.value)) * frameDisplayH.value}px`,
      width: `${(q.x / Math.max(1, frameW.value)) * frameDisplayW.value}px`,
      height: `${(q.height / Math.max(1, frameH.value)) * frameDisplayH.value}px`,
      opacity: dim,
    },
    right: {
      left: `${frameLeft.value + ((q.x + q.width) / Math.max(1, frameW.value)) * frameDisplayW.value}px`,
      top: `${frameTop.value + (q.y / Math.max(1, frameH.value)) * frameDisplayH.value}px`,
      width: `${Math.max(0, frameDisplayW.value - ((q.x + q.width) / Math.max(1, frameW.value)) * frameDisplayW.value)}px`,
      height: `${(q.height / Math.max(1, frameH.value)) * frameDisplayH.value}px`,
      opacity: dim,
    },
  }
})

/** 标注工具条贴在选区下方（空间不够则贴上方），避免遮挡正在标注的内容 */
const barStyle = computed(() => {
  const q = rect.value
  if (!q) return {}
  const box = rectCss(q)
  const left = parseFloat(box.left) + parseFloat(box.width) / 2
  const bottom = parseFloat(box.top) + parseFloat(box.height) + 12
  const above = parseFloat(box.top) - 48
  const inBottom = bottom + 44 <= frameTop.value + frameDisplayH.value
  const clampedLeft = Math.max(
    frameLeft.value + 240,
    Math.min(left, frameLeft.value + frameDisplayW.value - 240)
  )
  return {
    left: `${clampedLeft}px`,
    top: `${inBottom ? bottom : Math.max(frameTop.value + 8, above)}px`,
  }
})

function showToast(msg: string) {
  toast.value = msg
  window.clearTimeout(toastTimer)
  toastTimer = window.setTimeout(() => { toast.value = '' }, 1800)
}

function toFrame(e: { clientX: number; clientY: number }) {
  const el = root.value
  if (!el) return { x: 0, y: 0 }
  const b = el.getBoundingClientRect()
  return cssToFrame(e.clientX - b.left, e.clientY - b.top, layout.value)
}

function handleTolerance(): number {
  return 9 * dpr.value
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
  if (busy.value || phase.value !== 'select' || e.button !== 0) return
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
  if (phase.value !== 'select' || !dragMode) {
    if (phase.value === 'select') {
      hoverWin.value = autoWindow.value && !rect.value
        ? findWindowAt(windows.value, p.x, p.y, frameW.value, frameH.value)
        : null
    }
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
  if (phase.value !== 'select' || !dragMode) return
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

/** 进入标注阶段：选区原地保留，立即出现标注工具条 */
function enterAnnotate() {
  if (!rect.value || rectArea(rect.value) < 16 || busy.value) return
  rect.value = clampRect(rect.value, frameW.value, frameH.value)
  phase.value = 'annotate'
  hoverWin.value = null
  anns.value = []
  undoStack.value = []
  redoStack.value = []
  selectedId.value = null
  nextNumber = numStart.value
  stroke.value = Math.round(3 * dpr.value)
  fontSize.value = Math.round(16 * dpr.value)
  mosaicBlock.value = Math.round(10 * dpr.value)
  void nextTick(render)
}

function backToSelect() {
  phase.value = 'select'
  anns.value = []
  draft.value = null
  textInput.value = null
  selectedId.value = null
  undoStack.value = []
  redoStack.value = []
  error.value = ''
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
    showToast('已识别内容区域，双击或按 Enter 开始标注')
  } else {
    error.value = '未识别到明显的内容边界，请手动框选或点击窗口自动识别'
  }
}

function selectFull() {
  rect.value = { x: 0, y: 0, width: frameW.value, height: frameH.value }
  hoverWin.value = null
}

function clearSelection() {
  rect.value = null
  hoverWin.value = null
}

// ---------- 标注引擎 ----------

function pushUndo() {
  undoStack.value.push(JSON.parse(JSON.stringify(anns.value)) as Annotation[])
  if (undoStack.value.length > 60) undoStack.value.shift()
  redoStack.value = []
}

function undo() {
  const prev = undoStack.value.pop()
  if (!prev) return
  redoStack.value.push(JSON.parse(JSON.stringify(anns.value)) as Annotation[])
  anns.value = prev
  selectedId.value = null
  render()
}

function redo() {
  const next = redoStack.value.pop()
  if (!next) return
  undoStack.value.push(JSON.parse(JSON.stringify(anns.value)) as Annotation[])
  anns.value = next
  selectedId.value = null
  render()
}

function chooseTool(id: ToolId) {
  tool.value = id
  textInput.value = null
  render()
}

function setColor(c: string) {
  color.value = c
  const a = anns.value.find((v) => v.id === selectedId.value)
  if (a && a.color !== c) {
    pushUndo()
    a.color = c
    render()
  }
}

function render() {
  const canvas = canvasEl.value
  const img = imgEl.value
  if (!canvas || !img || phase.value !== 'annotate') return
  canvas.width = frameW.value
  canvas.height = frameH.value
  const ctx = canvas.getContext('2d')
  if (!ctx) return
  const all = draft.value ? [...anns.value, draft.value] : anns.value
  const crop = rect.value
    ? { x: rect.value.x, y: rect.value.y, w: rect.value.width, h: rect.value.height }
    : { x: 0, y: 0, w: 0, h: 0 }
  drawAnnotations(ctx, img, all, crop, {
    showCropMask: false,
    selectedId: selectedId.value,
  })
}

function onAnnDown(e: PointerEvent) {
  if (busy.value || e.button !== 0 || !rect.value || textInput.value) return
  e.stopPropagation()
  const p = toFrame(e)
  if (!pointInRect(p.x, p.y, rect.value)) return
  error.value = ''
  pointerId = e.pointerId
  annCaptureEl = e.currentTarget as HTMLElement
  annCaptureEl.setPointerCapture(e.pointerId)
  start = p

  if (tool.value === 'select') {
    const hit = hitTest(anns.value, p.x, p.y, 8 * dpr.value)
    selectedId.value = hit?.id ?? null
    render()
    return
  }
  if (tool.value === 'text') {
    textInput.value = { x: p.x, y: p.y, value: '' }
    void nextTick(() => textInputEl.value?.focus())
    return
  }
  pushUndo()
  const common = { id: nextAnnId(), color: color.value, stroke: stroke.value }
  if (tool.value === 'number') {
    anns.value.push({
      ...common,
      type: 'number',
      x: p.x,
      y: p.y,
      num: nextNumber++,
      radius: 14 * dpr.value,
    })
    render()
    return
  }
  if (tool.value === 'arrow') {
    draft.value = { ...common, type: 'arrow', x1: p.x, y1: p.y, x2: p.x, y2: p.y }
  } else if (tool.value === 'rect') {
    draft.value = { ...common, type: 'rect', x: p.x, y: p.y, w: 0, h: 0 }
  } else if (tool.value === 'mosaic') {
    draft.value = { ...common, type: 'mosaic', x: p.x, y: p.y, w: 0, h: 0, block: mosaicBlock.value }
  } else if (tool.value === 'brush') {
    draft.value = { ...common, type: 'brush', points: [[p.x, p.y]] }
  }
  render()
}

function onAnnMove(e: PointerEvent) {
  if (!draft.value || !rect.value) return
  const p = toFrame(e)
  const x = Math.max(rect.value.x, Math.min(p.x, rect.value.x + rect.value.width))
  const y = Math.max(rect.value.y, Math.min(p.y, rect.value.y + rect.value.height))
  const d = draft.value
  if (d.type === 'arrow') { d.x2 = x; d.y2 = y }
  else if (d.type === 'rect' || d.type === 'mosaic') {
    const box = d as { w: number; h: number }
    box.w = x - d.x
    box.h = y - d.y
  } else if (d.type === 'brush') {
    ;(d as BrushAnn).points.push([x, y])
  }
  render()
}

function onAnnUp() {
  if (pointerId >= 0 && annCaptureEl) {
    try { annCaptureEl.releasePointerCapture(pointerId) } catch { /* 已释放 */ }
  }
  pointerId = -1
  annCaptureEl = null
  if (!draft.value) return
  const d = draft.value
  draft.value = null
  const valid = d.type === 'brush'
    ? d.points.length > 1
    : d.type === 'arrow'
      ? Math.hypot(d.x2 - d.x1, d.y2 - d.y1) > 2 * dpr.value
      : 'w' in d && 'h' in d && Math.abs(d.w) > 2 * dpr.value && Math.abs(d.h) > 2 * dpr.value
  if (valid) anns.value.push(d)
  else undoStack.value.pop()
  render()
}

function commitText() {
  const input = textInput.value
  if (!input || !rect.value) return
  const value = input.value.trim()
  textInput.value = null
  if (!value) return
  pushUndo()
  anns.value.push({
    id: nextAnnId(),
    type: 'text',
    x: input.x,
    y: input.y,
    text: value,
    fontSize: fontSize.value,
    stroke: stroke.value,
    color: color.value,
  })
  render()
}

function cancelText() {
  textInput.value = null
}

// ---------- 输出 ----------

async function copyToClipboard(png: string) {
  const blob = await (await fetch(png)).blob()
  if (navigator.clipboard && typeof ClipboardItem !== 'undefined') {
    await navigator.clipboard.write([new ClipboardItem({ 'image/png': blob })])
    return
  }
  throw new Error('当前环境不支持直接复制图片，请使用「保存」')
}

async function finish(mode: 'save' | 'copy' | 'pin') {
  if (!rect.value || busy.value || !imgEl.value) return
  busy.value = true
  error.value = ''
  try {
    const png = exportAnnotated(imgEl.value, anns.value, {
      x: rect.value.x,
      y: rect.value.y,
      w: rect.value.width,
      h: rect.value.height,
    })
    const res = await ipc<{ item: { id: string; name: string; width: number; height: number }; dataUrl: string }>(
      'screenshot',
      'commit',
      { sessionId, rect: rect.value, annotatedDataUrl: png }
    )
    if (mode === 'copy') {
      try {
        await copyToClipboard(png)
        showToast('已复制到剪贴板')
      } catch (e) {
        showToast(`已保存，但复制失败：${String((e as { message?: string })?.message ?? e)}`)
      }
    } else if (mode === 'pin') {
      await shellPinShow(res.item.name, png, res.item.width, res.item.height)
      await ipc('screenshot', 'pin_state', { id: res.item.id, pinned: true })
    }
    await shellOverlayFinish({
      sessionId,
      cancelled: false,
      item: res.item,
      dataUrl: png,
      pin: mode === 'pin',
      copy: mode === 'copy',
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
    /* 销毁事件会兜底通知主窗 */
  }
  await windowClose()
}

function onKey(e: KeyboardEvent) {
  if (textInput.value) {
    if (e.key === 'Enter') { e.preventDefault(); commitText() }
    else if (e.key === 'Escape') { e.preventDefault(); cancelText() }
    return
  }
  if (e.key === 'Escape') {
    e.preventDefault()
    if (e.shiftKey) void cancel()
    else if (phase.value === 'annotate') backToSelect()
    else void cancel()
    return
  }
  if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === 'z' && phase.value === 'annotate') {
    e.preventDefault()
    if (e.shiftKey) redo()
    else undo()
    return
  }
  if (phase.value === 'select') {
    if (e.key === 'Enter' && rect.value && rectArea(rect.value) >= 16) {
      e.preventDefault()
      enterAnnotate()
    }
    return
  }
  if (e.key === 'Enter') { e.preventDefault(); void finish('save'); return }
  const key = e.key.toUpperCase()
  const hit = TOOLS.find((t) => t.key === key)
  if (hit) { e.preventDefault(); chooseTool(hit.id) }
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
        imgEl.value = img
        geom.value = info.geometry
        resolve()
      }
      img.onerror = () => reject(new Error('冻结帧加载失败'))
      img.src = url
    })
    dataUrl.value = url
    windows.value = Array.isArray(info.windows) ? (info.windows as DetectedWindow[]) : []
    // 确保 DOM 中的 <img> 也已解码完成，画布绘制与导出才能取到 naturalWidth
    await nextTick()
    const domImg = imgEl.value
    if (domImg && !domImg.complete) {
      await new Promise<void>((resolve) => {
        domImg.addEventListener('load', () => resolve(), { once: true })
        domImg.addEventListener('error', () => resolve(), { once: true })
      })
    }
  } catch (e) {
    error.value = String((e as { message?: string })?.message ?? e)
  }
})

onBeforeUnmount(() => {
  window.removeEventListener('keydown', onKey, true)
  window.clearTimeout(toastTimer)
})
</script>

<template>
  <div
    ref="root"
    class="overlay-root"
    :style="geom ? { width: `${geom.desktopWidth}px`, height: `${geom.desktopHeight}px` } : undefined"
    @pointerdown="onPointerDown"
    @pointermove="onPointerMove"
    @pointerup="onPointerUp"
    @dblclick="phase === 'select' && enterAnnotate()"
  >
    <!-- 目标屏幕冻结帧：与桌面像素严格对齐 -->
    <img
      ref="imgEl"
      class="frame"
      :src="dataUrl"
      alt=""
      draggable="false"
      :style="{
        left: `${frameLeft}px`,
        top: `${frameTop}px`,
        width: `${frameDisplayW}px`,
        height: `${frameDisplayH}px`,
      }"
    />

    <!-- 选区外半透明暗化遮罩，选区内保持原亮度 -->
    <div v-for="(m, k) in masks" v-show="m" :key="k" class="mask" :style="m ?? undefined" />

    <!-- 选择阶段：十字准星 + 窗口自动识别高亮 + 选区框与控制点 -->
    <template v-if="phase === 'select'">
      <template v-if="!dragMode">
        <div
          class="cross-x"
          :style="{ left: `${frameLeft}px`, width: `${frameDisplayW}px`, top: `${frameTop + (cursor.y / Math.max(1, frameH)) * frameDisplayH}px` }"
        />
        <div
          class="cross-y"
          :style="{ top: `${frameTop}px`, height: `${frameDisplayH}px`, left: `${frameLeft + (cursor.x / Math.max(1, frameW)) * frameDisplayW}px` }"
        />
      </template>

      <div
        v-if="autoWindow && hoverWin && !r && !dragMode"
        class="win-highlight"
        :style="rectCss(windowRect(hoverWin))"
      >
        <span class="win-label">{{ hoverWin.title || hoverWin.appName || '窗口' }} · 单击选中</span>
      </div>

      <template v-if="r && r.width > 0 && r.height > 0">
        <div class="selection" :style="rectCss(r)">
          <span v-for="h in HANDLES" :key="h" class="handle" :class="`h-${h}`" @pointerdown="onHandleDown($event, h)" />
          <span class="size-tag" :class="{ outside: r.y < 34 }">{{ sizeText }}</span>
        </div>
      </template>

      <!-- 紧凑选区操作条：贴近选区，非弹窗 -->
      <div v-if="r && r.width > 4 && r.height > 4" class="mini-bar" :style="rectCss(r)" @pointerdown.stop>
        <button type="button" class="mini-x" title="取消选区 (Esc)" @click="clearSelection">✕</button>
        <button type="button" class="mini-ok" title="进入标注 (Enter / 双击)" @click="enterAnnotate">标注 ✓</button>
      </div>

      <div class="hint" :style="{ left: `${frameLeft + frameDisplayW / 2}px`, top: `${frameTop + 12}px` }">
        拖拽框选 · 单击窗口自动识别 · 双击 / Enter 标注 · Esc 取消
      </div>
      <div class="select-bar" :style="{ left: `${frameLeft + frameDisplayW / 2}px`, top: `${frameTop + frameDisplayH - 50}px` }" @pointerdown.stop>
        <button type="button" :class="{ on: autoWindow }" @click="autoWindow = !autoWindow">
          窗口识别 {{ autoWindow ? '开' : '关' }}
        </button>
        <button type="button" @click="autoDetectContent">智能识别内容</button>
        <button type="button" @click="selectFull">全屏</button>
        <span class="sep" />
        <span class="dim">{{ sizeText }}</span>
        <span class="sep" />
        <button type="button" @click="cancel">取消</button>
      </div>
    </template>

    <!-- 标注阶段：画布与原图严格对齐，所有标注直接画在选区上 -->
    <template v-else>
      <canvas
        ref="canvasEl"
        class="ann-canvas"
        :style="{
          left: `${frameLeft}px`,
          top: `${frameTop}px`,
          width: `${frameDisplayW}px`,
          height: `${frameDisplayH}px`,
        }"
      />
      <div
        class="ann-hit"
        :style="rectCss(r ?? { x: 0, y: 0, width: 0, height: 0 })"
        @pointerdown="onAnnDown"
        @pointermove="onAnnMove"
        @pointerup="onAnnUp"
        @pointercancel="onAnnUp"
      >
        <input
          v-if="textInput"
          ref="textInputEl"
          v-model="textInput.value"
          class="text-input"
          type="text"
          placeholder="输入文字后回车"
          :style="{
            left: `${((textInput.x - (r?.x ?? 0)) / Math.max(1, r?.width ?? 1)) * 100}%`,
            top: `${((textInput.y - (r?.y ?? 0)) / Math.max(1, r?.height ?? 1)) * 100}%`,
            fontSize: `${fontSize / Math.max(0.1, dpr)}px`,
            color,
          }"
          @keydown.enter.prevent="commitText"
          @keydown.esc.prevent="cancelText"
          @pointerdown.stop
        />
      </div>

      <div class="ann-bar" :style="barStyle" @pointerdown.stop>
        <div class="ann-row">
          <button
            v-for="t in TOOLS"
            :key="t.id"
            type="button"
            class="tool-btn"
            :class="{ active: tool === t.id }"
            :title="`${t.label} (${t.key})：${t.hint}`"
            @click="chooseTool(t.id)"
          >{{ t.label }}</button>
          <span class="sep" />
          <button type="button" :disabled="!undoStack.length" title="撤销 (Ctrl+Z)" @click="undo">撤销</button>
          <button type="button" :disabled="!redoStack.length" title="重做 (Ctrl+Shift+Z)" @click="redo">重做</button>
        </div>
        <div class="ann-row">
          <span class="row-label">颜色</span>
          <span
            v-for="c in COLORS"
            :key="c"
            class="swatch"
            :class="{ active: color === c }"
            :style="{ background: c }"
            :title="c"
            @click="setColor(c)"
          />
          <input class="custom-color" type="color" :value="color" title="自定义颜色" @change="setColor(($event.target as HTMLInputElement).value)" />
          <span class="sep" />
          <button v-if="tool === 'number'" type="button" title="下一个序号起始值" @click="numStart = (numStart % 20) + 1">序号从 {{ numStart }}</button>
          <button v-else type="button" @click="backToSelect">重选区域</button>
          <button type="button" @click="cancel">放弃</button>
          <button type="button" @click="finish('copy')">复制</button>
          <button type="button" @click="finish('pin')">钉图</button>
          <button type="button" class="primary" :disabled="busy" @click="finish('save')">保存</button>
        </div>
        <div class="ann-tip">{{ toolHint }} · 选中标注后点色块可换色 · Shift+Esc 退出截图</div>
      </div>
    </template>

    <div v-if="toast" class="toast ok">{{ toast }}</div>
    <div v-if="error" class="toast">{{ error }}</div>
  </div>
</template>

<style>
/* 覆盖层是独立透明 webview：清掉主窗全局不透明底色，透出桌面与遮罩 */
html, body, #app {
  background: transparent !important;
}
</style>

<style scoped>
.overlay-root {
  position: fixed;
  inset: 0;
  overflow: hidden;
  cursor: crosshair;
  user-select: none;
  background: transparent;
  touch-action: none;
}
.frame, .ann-canvas {
  position: absolute;
  object-fit: fill;
  pointer-events: none;
}
.mask {
  position: absolute;
  background: #000;
  pointer-events: none;
}
.cross-x, .cross-y {
  position: absolute;
  pointer-events: none;
  background: rgba(255, 255, 255, 0.32);
  height: 1px;
}
.cross-y { width: 1px; }
.win-highlight {
  position: absolute;
  border: 2px solid #4da3ff;
  background: rgba(77, 163, 255, 0.1);
  pointer-events: none;
}
.win-label {
  position: absolute;
  left: 0;
  bottom: calc(100% + 4px);
  max-width: 360px;
  padding: 3px 8px;
  border-radius: 4px;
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
.mini-bar {
  position: absolute;
  display: flex;
  gap: 4px;
  margin: 8px 0 0 8px;
}
.mini-bar button {
  height: 24px;
  padding: 0 9px;
  border: 1px solid rgba(255, 255, 255, 0.18);
  border-radius: 5px;
  background: rgba(18, 18, 22, 0.82);
  color: #e8e8ee;
  font-size: 11px;
  cursor: pointer;
  white-space: nowrap;
}
.mini-bar button.mini-ok { background: #2d8cf0; border-color: #2d8cf0; color: #fff; }
.hint, .select-bar, .ann-bar {
  position: absolute;
  transform: translateX(-50%);
  display: flex;
  align-items: center;
  gap: 6px;
  border-radius: 7px;
  background: rgba(18, 18, 22, 0.86);
  color: #e8e8ee;
  font-size: 12px;
  font-family: -apple-system, BlinkMacSystemFont, "Segoe UI", sans-serif;
  backdrop-filter: blur(6px);
  box-shadow: 0 4px 18px rgba(0, 0, 0, 0.32);
  white-space: nowrap;
}
.hint {
  padding: 5px 12px;
  color: rgba(232, 232, 238, 0.78);
  font-size: 11px;
}
.select-bar { padding: 5px 8px; }
.select-bar button, .ann-bar button {
  height: 26px;
  padding: 0 10px;
  border: 1px solid transparent;
  border-radius: 5px;
  background: rgba(255, 255, 255, 0.08);
  color: #e8e8ee;
  font-size: 11px;
  font-family: inherit;
  cursor: pointer;
}
.select-bar button:hover, .ann-bar button:hover { background: rgba(255, 255, 255, 0.17); }
.select-bar button.on, .ann-bar button.active { border-color: #4da3ff; color: #8cc8ff; background: rgba(77, 163, 255, 0.18); }
.ann-bar button.primary { background: #2d8cf0; color: #fff; font-weight: 600; }
.ann-bar button.primary:hover { background: #4da3ff; }
.ann-bar button:disabled { opacity: 0.35; cursor: default; }
.sep { width: 1px; height: 16px; background: rgba(255, 255, 255, 0.18); margin: 0 2px; }
.dim { padding: 0 4px; font-variant-numeric: tabular-nums; color: rgba(232, 232, 238, 0.7); }
.ann-bar {
  flex-direction: column;
  align-items: stretch;
  gap: 4px;
  padding: 6px 8px;
  cursor: default;
}
.ann-row { display: flex; align-items: center; gap: 4px; }
.row-label { font-size: 11px; color: rgba(232, 232, 238, 0.65); padding: 0 2px; }
.swatch {
  width: 14px;
  height: 14px;
  border-radius: 50%;
  border: 2px solid rgba(255, 255, 255, 0.25);
  cursor: pointer;
  flex: none;
}
.swatch.active { border-color: #fff; box-shadow: 0 0 0 1px #4da3ff; }
.custom-color { width: 18px; height: 18px; padding: 0; border: none; background: none; cursor: pointer; }
.ann-tip { font-size: 10px; color: rgba(232, 232, 238, 0.55); padding: 1px 2px 0; }
.ann-hit {
  position: absolute;
  cursor: crosshair;
}
.ann-hit:has(.text-input) { cursor: text; }
.text-input {
  position: absolute;
  min-width: 140px;
  padding: 3px 6px;
  border: 1px solid #4da3ff;
  border-radius: 4px;
  background: rgba(15, 17, 28, 0.88);
  outline: none;
  font-family: inherit;
  font-weight: 600;
}
.toast {
  position: absolute;
  left: 50%;
  bottom: 20px;
  transform: translateX(-50%);
  padding: 7px 14px;
  border-radius: 6px;
  background: #b42318;
  color: #fff;
  font-size: 12px;
}
.toast.ok { background: #1f7a4c; }
</style>
