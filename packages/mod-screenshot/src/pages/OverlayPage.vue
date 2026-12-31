<script setup lang="ts">
/**
 * Snipaste 式截图覆盖层：
 * 1. 窗口本身就是目标显示器的冻结帧（不透明全屏窗，不依赖 OS 透明合成），
 *    暗化遮罩画在冻结帧之上，选区用 box-shadow 镂空透出原亮度 —— 视觉上就是
 *    「桌面被冻结后盖了一层半透明遮罩」；
 * 2. 阶段 select：拖拽框选 / 悬停高亮并单击窗口自动识别 / 智能识别内容 / 全屏；
 *    选区可移动、8 控制点缩放；
 * 3. 阶段 annotate：确定区域（Enter / 双击 / ✓）后原地标注（文字、序号、箭头、
 *    框选、马赛克、画笔、换色、撤销重做），不回主窗、不弹编辑器；
 * 4. 完成：Enter / 保存 / 复制 / 钉图 一次性合成裁剪 PNG 入库并关闭覆盖层；
 *    Esc 在任意阶段退出截图模式（文本输入中先取消输入）。
 */
import { computed, nextTick, onBeforeUnmount, onMounted, ref } from 'vue'
import { useRoute } from 'vue-router'
import {
  fileAssetUrl,
  ipc,
  shellOverlayFinish,
  shellOverlayGet,
  shellOverlayReady,
  shellPinShow,
  shellTextEditing,
  usePlatform,
  windowClose,
  type OverlayGeometry,
} from '@ck/kernel'
import {
  COLORS,
  RECT_STYLES,
  TOOLS,
  annBounds,
  annHandles,
  drawAnnotations,
  exportAnnotated,
  hitTest,
  hitTestAnnHandle,
  nextAnnId,
  resizeAnnotation,
  shiftAnnotation,
  type AnnHandleId,
  type Annotation,
  type BrushAnn,
  type RectStyle,
  type ToolId,
} from '../annotation'
import PickerDropdown from '../components/PickerDropdown.vue'
import { shotIcon } from '../icons'
import {
  clampRect,
  cssToFrame,
  detectContentRegion,
  findWindowAt,
  framePointInBoxCss,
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
const { shortcut } = usePlatform()
const sessionId = String(route.query.session ?? '')
const root = ref<HTMLElement | null>(null)
const imgEl = ref<HTMLImageElement | null>(null)
const canvasEl = ref<HTMLCanvasElement | null>(null)
const textInputEl = ref<HTMLInputElement | null>(null)
const sizeWEl = ref<HTMLInputElement | null>(null)

const geom = ref<OverlayGeometry | null>(null)
const dataUrl = ref('')
const windows = ref<DetectedWindow[]>([])
/** 覆盖层 CSS 视口尺寸（窗口铺满目标显示器，页面根节点 fixed inset:0） */
const viewport = ref({ w: window.innerWidth || 1, h: window.innerHeight || 1 })

const phase = ref<'select' | 'annotate'>('select')
const rect = ref<RegionRect | null>(null)
const hoverWin = ref<DetectedWindow | null>(null)
const cursor = ref<{ x: number; y: number }>({ x: 0, y: 0 })
const autoWindow = ref(true)
const busy = ref(false)
let closing = false
const error = ref('')
const toast = ref('')

// 标注状态
const tool = ref<ToolId>('arrow')
const color = ref(COLORS[0])
const rectStyle = ref<RectStyle>('outline')
const COLOR_NAMES = ['红', '橙', '黄', '绿', '蓝', '紫', '白', '黑']
const colorOptions = COLORS.map((c, i) => ({ id: c, color: c, label: COLOR_NAMES[i] ?? c }))
const rectStyleOptions = RECT_STYLES
// 标注阶段已有独立的「重选区域」按钮，避免与 TOOLS 里的 crop 图标重复
const annTools = TOOLS.filter((t) => t.id !== 'crop')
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
/** 选区尺寸自定义编辑（左下角尺寸 / 选区角标点击打开） */
const sizeEdit = ref<{ w: string; h: string } | null>(null)
/** 已选中的标注：可拖动移动、拖控制点缩放 */
const selectedAnn = computed(
  () => anns.value.find((a) => a.id === selectedId.value) ?? null
)
const selectedBox = computed(() => {
  // 只有选择工具才展示选中框与控制点；绘制工具下隐藏，避免控制点挡住绘制或误触发缩放
  if (tool.value !== 'select') return null
  const a = selectedAnn.value
  if (!a) return null
  const b = annBounds(a)
  return rectBox({ x: b.x, y: b.y, width: b.w, height: b.h })
})
const selectedHandles = computed(() => {
  const a = selectedAnn.value
  const box = selectedBox.value
  if (!a || !box) return []
  // 手柄是 .ann-selection 的子元素，必须相对选中框左上角定位，
  // 不能直接用相对覆盖层根元素的绝对坐标（否则会被二次偏移 box.left / box.top）
  return annHandles(a).map((h) => {
    const p = framePointInBoxCss(h, box.left, box.top, layout.value)
    return { ...h, css: { left: `${p.left}px`, top: `${p.top}px` } }
  })
})

interface AnnDragState {
  mode: 'move' | 'resize'
  id: string
  handle?: AnnHandleId
  start: { x: number; y: number }
  orig: Annotation
}
let annDrag: AnnDragState | null = null

let dragMode: DragMode | null = null
let activeHandle: Handle | null = null
let start = { x: 0, y: 0 }
let origRect: RegionRect | null = null
let clickCandidate: DetectedWindow | null = null
let pointerId = -1
let annCaptureEl: HTMLElement | null = null
let toastTimer = 0
let focusTimer = 0

/** 文本框编辑期间让 Windows 低级 Esc 钩子放行，Esc 只取消输入而不退出截图 */
function syncTextEditing() {
  void shellTextEditing(!!textInput.value || !!sizeEdit.value).catch(() => {})
}

// 坐标换算：frame* 是冻结帧物理像素，display* 是覆盖层 CSS 逻辑像素
const frameW = computed(() => geom.value?.frameWidth ?? 0)
const frameH = computed(() => geom.value?.frameHeight ?? 0)
/** 物理像素 / CSS 像素（Win 125% → 1.25，Retina → 2），用于标注粗细与字号 */
const dpr = computed(() =>
  viewport.value.w > 0 && frameW.value > 0 ? frameW.value / viewport.value.w : 1
)

const layout = computed<OverlayLayout>(() => ({
  frameW: frameW.value,
  frameH: frameH.value,
  displayW: viewport.value.w,
  displayH: viewport.value.h,
  offsetX: 0,
  offsetY: 0,
}))

/** 帧坐标 → 覆盖层 CSS 坐标 */
const frameCss = (x: number, y: number) => {
  const p = frameToCssRect({ x, y, width: 0, height: 0 }, layout.value)
  return { left: `${p.left}px`, top: `${p.top}px` }
}
/** 帧矩形 → 覆盖层 CSS 矩形（px 字符串） */
const rectCss = (q: RegionRect) => {
  const p = frameToCssRect(q, layout.value)
  return {
    left: `${p.left}px`,
    top: `${p.top}px`,
    width: `${p.width}px`,
    height: `${p.height}px`,
  }
}
/** 帧矩形 → 覆盖层 CSS 数值矩形 */
const rectBox = (q: RegionRect) => frameToCssRect(q, layout.value)

const r = computed(() => rect.value)
const EMPTY_RECT: RegionRect = { x: 0, y: 0, width: 0, height: 0 }
const hasSelection = computed(
  () => !!rect.value && rect.value.width > 1 && rect.value.height > 1
)
const sizeText = computed(() =>
  r.value ? `${Math.round(r.value.width)} × ${Math.round(r.value.height)}` : '拖拽框选区域'
)
const toolHint = computed(() => TOOLS.find((t) => t.id === tool.value)?.hint ?? '')
const cursorCss = computed(() => frameCss(cursor.value.x, cursor.value.y))

/** 浮动条：贴在选区下方（空间不够则上方），水平夹在视口内 */
function floatBarStyle(halfWidth: number, height: number) {
  const q = rect.value
  if (!q) return {}
  const box = rectBox(q)
  const vw = viewport.value.w
  const vh = viewport.value.h
  const center = Math.max(halfWidth + 10, Math.min(box.left + box.width / 2, vw - halfWidth - 10))
  const below = box.top + box.height + 12
  const top = below + height <= vh - 8 ? below : Math.max(8, box.top - height - 10)
  return { left: `${center}px`, top: `${top}px` }
}
const miniBarStyle = computed(() => floatBarStyle(110, 40))
const annBarStyle = computed(() => floatBarStyle(340, 44))

/** 四块遮罩替代 9999px box-shadow：选区镂空等价于四块压暗矩形，避免每次移动鼠标全屏重绘 */
const maskPieces = computed(() => {
  const q = rect.value
  if (!q) return null
  const b = rectBox(q)
  const vw = viewport.value.w
  const vh = viewport.value.h
  const left = Math.max(0, Math.min(vw, b.left))
  const top = Math.max(0, Math.min(vh, b.top))
  const right = Math.max(left, Math.min(vw, b.left + b.width))
  const bottom = Math.max(top, Math.min(vh, b.top + b.height))
  return {
    top: { left: '0px', top: '0px', width: `${vw}px`, height: `${top}px` },
    bottom: { left: '0px', top: `${bottom}px`, width: `${vw}px`, height: `${Math.max(0, vh - bottom)}px` },
    left: { left: '0px', top: `${top}px`, width: `${left}px`, height: `${bottom - top}px` },
    right: { left: `${right}px`, top: `${top}px`, width: `${vw - right}px`, height: `${bottom - top}px` },
  }
})

function showToast(msg: string) {
  toast.value = msg
  window.clearTimeout(toastTimer)
  toastTimer = window.setTimeout(() => { toast.value = '' }, 1800)
}

function syncViewport() {
  viewport.value = { w: window.innerWidth || 1, h: window.innerHeight || 1 }
}

function toFrame(e: { clientX: number; clientY: number }) {
  const el = root.value
  if (!el) return { x: 0, y: 0 }
  const b = el.getBoundingClientRect()
  return cssToFrame(e.clientX - b.left, e.clientY - b.top, {
    frameW: frameW.value,
    frameH: frameH.value,
    displayW: b.width || 1,
    displayH: b.height || 1,
    offsetX: 0,
    offsetY: 0,
  })
}

function handleTolerance(): number {
  // 9 CSS px → 冻结帧物理像素
  return (9 * frameW.value) / Math.max(1, viewport.value.w)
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
  if (sizeEdit.value) {
    cancelSizeEdit()
    return
  }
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
  if (phase.value === 'annotate') {
    onAnnMove(e, p)
    return
  }
  if (phase.value !== 'select' || !dragMode) {
    if (phase.value === 'select') {
      hoverWin.value = autoWindow.value && !hasSelection.value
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
  if (phase.value === 'annotate') {
    onAnnUp()
    return
  }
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
    const visualTol = (4 * frameW.value) / Math.max(1, viewport.value.w)
    if (moved < visualTol) {
      // 单击：命中窗口则整窗选中；否则清空选区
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

/** 确定区域：进入标注阶段，选区原地保留，工具条出现在选区旁 */
function enterAnnotate() {
  if (!rect.value || rectArea(rect.value) < 16 || busy.value) return
  rect.value = clampRect(rect.value, frameW.value, frameH.value)
  phase.value = 'annotate'
  hoverWin.value = null
  sizeEdit.value = null
  syncTextEditing()
  anns.value = []
  undoStack.value = []
  redoStack.value = []
  selectedId.value = null
  nextNumber = numStart.value
  stroke.value = Math.max(2, Math.round(3 * dpr.value))
  fontSize.value = Math.max(12, Math.round(16 * dpr.value))
  mosaicBlock.value = Math.max(6, Math.round(10 * dpr.value))
  void nextTick(render)
}

function backToSelect() {
  phase.value = 'select'
  anns.value = []
  draft.value = null
  textInput.value = null
  annDrag = null
  selectedId.value = null
  undoStack.value = []
  redoStack.value = []
  error.value = ''
  syncTextEditing()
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
    hoverWin.value = null
    showToast('已识别内容区域，按 Enter 或点「确定」进入标注')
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
  sizeEdit.value = null
  syncTextEditing()
}

/** 打开左下角尺寸编辑：直接输入选区宽 × 高（像素） */
function openSizeEdit() {
  if (phase.value !== 'select' || busy.value) return
  const q = rect.value
  sizeEdit.value = {
    w: q && q.width > 1 ? String(Math.round(q.width)) : '',
    h: q && q.height > 1 ? String(Math.round(q.height)) : '',
  }
  void nextTick(() => {
    sizeWEl.value?.focus()
    sizeWEl.value?.select()
  })
  syncTextEditing()
}

function cancelSizeEdit() {
  sizeEdit.value = null
  syncTextEditing()
}

function applyCustomSize() {
  const edit = sizeEdit.value
  if (!edit) return
  const w = Math.round(Number(edit.w))
  const h = Math.round(Number(edit.h))
  if (!Number.isFinite(w) || !Number.isFinite(h) || w < 1 || h < 1) {
    showToast('请输入有效的宽和高（正整数像素）')
    return
  }
  const cw = Math.min(w, frameW.value)
  const ch = Math.min(h, frameH.value)
  const q = rect.value
  const baseX = q ? q.x : cursor.value.x
  const baseY = q ? q.y : cursor.value.y
  const x = Math.max(0, Math.min(baseX, frameW.value - cw))
  const y = Math.max(0, Math.min(baseY, frameH.value - ch))
  rect.value = { x, y, width: cw, height: ch }
  hoverWin.value = null
  sizeEdit.value = null
  syncTextEditing()
  showToast(`选区已设为 ${Math.round(cw)} × ${Math.round(ch)}`)
}

function onDblClick() {
  if (phase.value === 'select' && hasSelection.value) enterAnnotate()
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
  // 只有选择工具保留选中态；切到绘制工具时清掉选中框/控制点，避免和绘制事件冲突
  if (id !== 'select') selectedId.value = null
  syncTextEditing()
  render()
}

/** 切换序号起始值时同步更新下一个待放序号，标注中途也立即生效 */
function cycleNumberStart() {
  numStart.value = (numStart.value % 20) + 1
  nextNumber = numStart.value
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

const selectedIsRect = computed(() =>
  anns.value.some((v) => v.id === selectedId.value && v.type === 'rect')
)
const currentRectStyle = computed<RectStyle>(() => {
  const a = anns.value.find((v) => v.id === selectedId.value)
  return a?.type === 'rect' && a.style ? a.style : rectStyle.value
})

function setRectStyle(s: string) {
  const style: RectStyle = s === 'highlighter' ? 'highlighter' : 'outline'
  rectStyle.value = style
  const a = anns.value.find((v) => v.id === selectedId.value)
  if (a?.type === 'rect' && a.style !== style) {
    pushUndo()
    a.style = style
    render()
  }
}

let renderRaf = 0
/** 指针高频移动时合并到每帧一次重绘，避免同帧多次清屏/绘制 */
function scheduleRender() {
  if (renderRaf) return
  renderRaf = window.requestAnimationFrame(() => {
    renderRaf = 0
    render()
  })
}

function render() {
  const canvas = canvasEl.value
  const img = imgEl.value
  if (!canvas || !img || phase.value !== 'annotate') return
  if (canvas.width !== frameW.value || canvas.height !== frameH.value) {
    canvas.width = frameW.value
    canvas.height = frameH.value
  }
  const ctx = canvas.getContext('2d')
  if (!ctx) return
  const all = draft.value ? [...anns.value, draft.value] : anns.value
  const crop = rect.value
    ? { x: rect.value.x, y: rect.value.y, w: rect.value.width, h: rect.value.height }
    : { x: 0, y: 0, w: 0, h: 0 }
  // 底层已有冻结帧 <img>，画布只画标注（drawBase: false），避免拖动时每帧重绘 4K 底图
  drawAnnotations(ctx, img, all, crop, { showCropMask: false, drawBase: false })
}

function captureAnnPointer(e: PointerEvent) {
  pointerId = e.pointerId
  // 统一把指针捕获到覆盖层根节点：无论从选区还是控制点按下，move/up 都能收到
  annCaptureEl = root.value
  try { annCaptureEl?.setPointerCapture(e.pointerId) } catch { /* 已释放 */ }
}

function focusTextInput() {
  const el = textInputEl.value
  if (!el) return
  el.focus({ preventScroll: true })
  window.clearTimeout(focusTimer)
  // pointerup 之后浏览器默认焦点处理可能把焦点抢走，补一次聚焦确保键盘/IME 落在输入框
  focusTimer = window.setTimeout(() => {
    if (textInput.value) textInputEl.value?.focus({ preventScroll: true })
  }, 40)
}

/** 拖动选中标注的控制点：调整箭头端点、矩形/马赛克/画笔大小、序号半径、文字字号 */
function onAnnHandleDown(e: PointerEvent, handle: AnnHandleId) {
  if (busy.value || e.button !== 0 || textInput.value || tool.value !== 'select' || !selectedAnn.value) return
  e.stopPropagation()
  e.preventDefault()
  error.value = ''
  captureAnnPointer(e)
  start = toFrame(e)
  pushUndo()
  annDrag = { mode: 'resize', id: selectedAnn.value.id, handle, start, orig: selectedAnn.value }
}

function onAnnDown(e: PointerEvent) {
  if (busy.value || e.button !== 0 || !rect.value || textInput.value || sizeEdit.value) return
  e.stopPropagation()
  const p = toFrame(e)
  if (!pointInRect(p.x, p.y, rect.value)) return
  error.value = ''
  start = p

  if (tool.value === 'crop') {
    backToSelect()
    showToast('请重新框选区域')
    return
  }
  if (tool.value === 'text') {
    // 文字工具不需要指针捕获：捕获会让 WebView2 的焦点留在画布上，导致输入框打不了字
    textInput.value = { x: p.x, y: p.y, value: '' }
    syncTextEditing()
    void nextTick(focusTextInput)
    return
  }

  // 只有选择工具才做命中测试（选已有标注 / 拖控制点）。
  // 绘制工具（框选 / 箭头 / 马赛克 / 画笔 / 序号）一律直接画新标注，
  // 这样在已有方框内部再画一个方框不会误触发移动已有标注。
  if (tool.value === 'select') {
    const tol = 8 * dpr.value
    // 1) 命中选中标注的控制点 → 缩放
    if (selectedAnn.value) {
      const handle = hitTestAnnHandle(selectedAnn.value, p.x, p.y, tol)
      if (handle) {
        captureAnnPointer(e)
        pushUndo()
        annDrag = { mode: 'resize', id: selectedAnn.value.id, handle, start: p, orig: selectedAnn.value }
        return
      }
    }
    // 2) 命中已有标注 → 选中并拖动移动
    const hit = hitTest(anns.value, p.x, p.y, tol)
    if (hit) {
      captureAnnPointer(e)
      selectedId.value = hit.id
      pushUndo()
      annDrag = { mode: 'move', id: hit.id, start: p, orig: hit }
      render()
      return
    }
    // 点空白处：取消选中
    selectedId.value = null
    render()
    return
  }
  captureAnnPointer(e)
  selectedId.value = null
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
    draft.value = { ...common, type: 'rect', x: p.x, y: p.y, w: 0, h: 0, style: rectStyle.value }
  } else if (tool.value === 'mosaic') {
    draft.value = { ...common, type: 'mosaic', x: p.x, y: p.y, w: 0, h: 0, block: mosaicBlock.value }
  } else if (tool.value === 'brush') {
    draft.value = { ...common, type: 'brush', points: [[p.x, p.y]] }
  }
  render()
}

function onAnnMove(e: PointerEvent, p: { x: number; y: number }) {
  if (annDrag) {
    const dx = p.x - annDrag.start.x
    const dy = p.y - annDrag.start.y
    const updated = annDrag.mode === 'move'
      ? shiftAnnotation(annDrag.orig, dx, dy)
      : resizeAnnotation(annDrag.orig, annDrag.handle ?? 'se', dx, dy)
    anns.value = anns.value.map((a) => (a.id === annDrag?.id ? updated : a))
    scheduleRender()
    return
  }
  if (!draft.value || !rect.value) return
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
  scheduleRender()
}

function onAnnUp() {
  if (pointerId >= 0 && annCaptureEl) {
    try { annCaptureEl.releasePointerCapture(pointerId) } catch { /* 已释放 */ }
  }
  pointerId = -1
  annCaptureEl = null
  annDrag = null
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

function deleteSelected() {
  if (!selectedId.value) return
  pushUndo()
  anns.value = anns.value.filter((a) => a.id !== selectedId.value)
  selectedId.value = null
  render()
}

function commitText() {
  const input = textInput.value
  if (!input || !rect.value) return
  const value = input.value.trim()
  textInput.value = null
  window.clearTimeout(focusTimer)
  syncTextEditing()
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
  window.clearTimeout(focusTimer)
  syncTextEditing()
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
    const q = rect.value
    const crop = { x: 0, y: 0, w: Math.max(1, Math.round(q.width)), h: Math.max(1, Math.round(q.height)) }
    const png = exportAnnotated(imgEl.value, anns.value, { x: q.x, y: q.y, w: q.width, h: q.height })
    // 矢量标注换算成输出 PNG 坐标持久化，供历史截图二次编辑（非破坏性）
    const annotations = anns.value.map((a) => shiftAnnotation(a, -q.x, -q.y))
    // 先完成复制：失败时留在覆盖层提示，避免「界面已关闭但没复制成功」
    if (mode === 'copy') await copyToClipboard(png)
    const res = await ipc<{ item: { id: string; name: string; width: number; height: number }; dataUrl: string }>(
      'screenshot',
      'commit',
      { sessionId, rect: q, annotatedDataUrl: png, annotations, crop }
    )
    let pinError = ''
    if (mode === 'pin') {
      try {
        await shellPinShow(res.item.name, png, res.item.width, res.item.height)
        await ipc('screenshot', 'pin_state', { id: res.item.id, pinned: true })
      } catch (e) {
        // 截图已入库，钉图失败不能让整张截图作废或卡死在覆盖层
        pinError = String((e as { message?: string })?.message ?? e)
      }
    }
    await shellOverlayFinish({
      sessionId,
      cancelled: false,
      item: res.item,
      dataUrl: png,
      pin: mode === 'pin' && !pinError,
      pinError,
      copy: mode === 'copy',
    })
    closing = true
    await windowClose()
  } catch (e) {
    error.value = String((e as { message?: string })?.message ?? e)
    busy.value = false
  }
}

/** 退出截图模式：释放会话 → 通知主窗恢复 → 关闭覆盖层（Esc / 取消按钮共用） */
async function cancel() {
  if (busy.value || closing) return
  closing = true
  try {
    await ipc('screenshot', 'cancel', { sessionId }).catch(() => {})
    await shellOverlayFinish({ sessionId, cancelled: true }).catch(() => {})
  } finally {
    try { await windowClose() } catch { /* 窗口已销毁 */ }
  }
}

function onKey(e: KeyboardEvent) {
  // 文本框编辑中：只拦 Enter / Esc，其余按键（含中文 IME 组合）原样交给输入框
  if (textInput.value) {
    if (e.isComposing || e.keyCode === 229) return
    if (e.key === 'Enter') { e.preventDefault(); commitText() }
    else if (e.key === 'Escape') { e.preventDefault(); e.stopPropagation(); cancelText() }
    return
  }
  if (sizeEdit.value) {
    if (e.key === 'Enter') { e.preventDefault(); applyCustomSize() }
    else if (e.key === 'Escape') { e.preventDefault(); cancelSizeEdit() }
    return
  }
  if (e.key === 'Escape') {
    // 任意阶段 Esc 直接退出截图模式
    e.preventDefault()
    e.stopPropagation()
    void cancel()
    return
  }
  if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === 'z' && phase.value === 'annotate') {
    e.preventDefault()
    if (e.shiftKey) redo()
    else undo()
    return
  }
  // 组合键交给系统 / 浏览器（⌘A、⌘R、⌘T 等），不误切标注工具
  if (e.metaKey || e.ctrlKey || e.altKey) return
  if (phase.value === 'select') {
    if (e.key === 'Enter' && hasSelection.value) {
      e.preventDefault()
      enterAnnotate()
    }
    return
  }
  if ((e.key === 'Delete' || e.key === 'Backspace') && selectedId.value) {
    e.preventDefault()
    deleteSelected()
    return
  }
  if (e.key === 'Enter') { e.preventDefault(); void finish('save'); return }
  const key = e.key.toUpperCase()
  const hit = TOOLS.find((t) => t.key === key)
  if (hit) { e.preventDefault(); chooseTool(hit.id) }
}

onMounted(async () => {
  window.addEventListener('keydown', onKey, true)
  window.addEventListener('resize', syncViewport)
  syncViewport()
  let gotInfo = false
  try {
    const info = await shellOverlayGet()
    if (!info?.imagePath) {
      error.value = '截图会话已失效，按 Esc 退出'
      return
    }
    // 冻结帧走 Tauri asset 协议流式读取（Rust 已把临时 PNG 加入 asset scope）；
    // 同源 CORS 头 + crossorigin="anonymous" 保证 Canvas 不被污染
    dataUrl.value = fileAssetUrl(info.imagePath)
    geom.value = info.geometry
    windows.value = Array.isArray(info.windows) ? (info.windows as DetectedWindow[]) : []
    gotInfo = true
    await nextTick()
  } catch (e) {
    error.value = String((e as { message?: string })?.message ?? e)
  } finally {
    syncViewport()
    // 拿到会话/几何就立刻 ready 解除壳层看门狗（8s 未 ready 会兜底关窗）：
    // 图像解码哪怕卡住也不能连带把整个覆盖层拖到超时关闭。
    try {
      await shellOverlayReady()
    } catch (e) {
      error.value = `显示截图覆盖层失败：${String((e as { message?: string })?.message ?? e)}`
    }
    // 让页面文档也抢一次焦点（webview 已是第一响应者时无副作用）
    try { window.focus() } catch { /* 浏览器预览 / 已关闭 */ }
  }
  if (!gotInfo) return
  // 等 <img> 解码完成把冻结帧画出来；失败只提示（按 Esc / 退出按钮仍可离开）。
  // 注意：macOS 隐藏窗口时浏览器会挂起 requestAnimationFrame，绝不能等 rAF。
  await nextTick()
  const domImg = imgEl.value
  if (domImg && !(domImg.complete && domImg.naturalWidth > 0)) {
    await new Promise<void>((resolve) => {
      const finish = () => resolve()
      domImg.addEventListener('load', finish, { once: true })
      domImg.addEventListener('error', () => {
        error.value = '冻结帧加载失败，按 Esc 退出后重试'
        finish()
      }, { once: true })
      // 极端情况协议请求既不 load 也不 error：最多等 4s 不再挂着
      window.setTimeout(finish, 4000)
    })
  }
})

onBeforeUnmount(() => {
  window.removeEventListener('keydown', onKey, true)
  window.removeEventListener('resize', syncViewport)
  if (renderRaf) window.cancelAnimationFrame(renderRaf)
  window.clearTimeout(toastTimer)
  window.clearTimeout(focusTimer)
  void shellTextEditing(false).catch(() => {})
})
</script>

<template>
  <div ref="root" class="overlay-root" @pointerdown="onPointerDown" @pointermove="onPointerMove"
    @pointerup="onPointerUp" @pointercancel="onPointerUp" @dblclick="onDblClick">
    <!-- 冻结帧：1:1 铺满覆盖窗，与刚才看到的桌面完全一致（asset 协议 + CORS 保证可读 Canvas） -->
    <img v-if="dataUrl" ref="imgEl" class="frame" :src="dataUrl" crossorigin="anonymous" alt=""
      draggable="false" />

    <!-- 标注画布（全帧物理分辨率，CSS 拉伸到视口，1:1 对应冻结帧） -->
    <canvas v-if="phase === 'annotate'" ref="canvasEl" class="ann-canvas" />

    <!-- 全屏暗化遮罩 / 选区镂空遮罩：选区内保持原亮度，四块矩形压暗选区外 -->
    <div v-if="!hasSelection" class="mask full" />
    <template v-else-if="maskPieces">
      <div class="mask part" :class="{ annotating: phase === 'annotate' }" :style="maskPieces.top" />
      <div class="mask part" :class="{ annotating: phase === 'annotate' }" :style="maskPieces.bottom" />
      <div class="mask part" :class="{ annotating: phase === 'annotate' }" :style="maskPieces.left" />
      <div class="mask part" :class="{ annotating: phase === 'annotate' }" :style="maskPieces.right" />
    </template>

    <!-- 选区阶段：十字准星 + 窗口悬停高亮 + 选区框与控制点 -->
    <template v-if="phase === 'select'">
      <template v-if="!dragMode">
        <div class="cross-x" :style="{ top: cursorCss.top }" />
        <div class="cross-y" :style="{ left: cursorCss.left }" />
      </template>

      <div v-if="autoWindow && hoverWin && !hasSelection && !dragMode" class="win-highlight"
        :style="rectCss(windowRect(hoverWin))">
        <span class="win-label">{{ hoverWin.title || hoverWin.appName || '窗口' }} · 单击选中</span>
      </div>

      <template v-if="hasSelection">
        <div class="selection" :style="rectCss(r || EMPTY_RECT)">
          <span v-for="h in HANDLES" :key="h" class="handle" :class="`h-${h}`"
            @pointerdown="onHandleDown($event, h)" />
          <span class="size-tag" :class="{ outside: !!r && r.y < 34 * dpr }" title="点击自定义选区尺寸"
            @pointerdown.stop @click.stop="openSizeEdit">{{ sizeText }} ✎</span>
        </div>
      </template>

      <!-- 选区操作条：贴近选区，确认后进入标注 -->
      <div v-if="hasSelection" class="mini-bar" :style="miniBarStyle" @pointerdown.stop>
        <button type="button" class="mini-x ico-btn" title="取消选区重新框选" aria-label="取消选区"
          @click="clearSelection"><span class="ic" v-html="shotIcon('x', 15)"></span></button>
        <button type="button" class="mini-ok ico-btn" title="确定区域并进入标注 (Enter / 双击)" aria-label="确定并标注"
          @click="enterAnnotate"><span class="ic" v-html="shotIcon('check', 16)"></span></button>
      </div>

      <div class="hint" :style="{ left: `${viewport.w / 2}px`, top: '12px' }">
        拖拽框选区域 · 单击窗口自动识别 · 双击 / Enter 确定 · Esc 退出
      </div>
      <div class="select-bar" :style="{ left: `${viewport.w / 2}px`, top: `${viewport.h - 50}px` }"
        @pointerdown.stop>
        <button type="button" class="ico-btn" :class="{ on: autoWindow }"
          :title="`窗口识别：${autoWindow ? '开' : '关'}（点击切换）`" :aria-label="`窗口识别${autoWindow ? '开' : '关'}`"
          @click="autoWindow = !autoWindow"><span class="ic" v-html="shotIcon('window')"></span></button>
        <button type="button" class="ico-btn" title="智能识别内容区域" aria-label="智能识别内容"
          @click="autoDetectContent"><span class="ic" v-html="shotIcon('sparkle')"></span></button>
        <button type="button" class="ico-btn" title="全屏（整个虚拟桌面）" aria-label="全屏"
          @click="selectFull"><span class="ic" v-html="shotIcon('maximize')"></span></button>
        <span class="sep" />
        <button type="button" class="dim-btn" :class="{ on: !!sizeEdit }"
          title="点击输入自定义选区尺寸（宽 × 高，像素）" @click="openSizeEdit">{{ sizeText }} ✎</button>
        <span class="sep" />
        <button type="button" class="ico-btn" title="退出截图 (Esc)" aria-label="退出截图"
          @click="cancel"><span class="ic" v-html="shotIcon('x')"></span></button>
      </div>
      <div v-if="sizeEdit" class="size-editor" :style="{ left: `${viewport.w / 2}px`, top: `${viewport.h - 96}px` }"
        @pointerdown.stop>
        <span class="row-label">自定义尺寸</span>
        <span>宽</span>
        <input ref="sizeWEl" v-model="sizeEdit.w" type="number" min="1" step="1" placeholder="宽"
          @keydown.enter.prevent="applyCustomSize" @keydown.esc.prevent.stop="cancelSizeEdit" />
        <span>×</span>
        <span>高</span>
        <input v-model="sizeEdit.h" type="number" min="1" step="1" placeholder="高"
          @keydown.enter.prevent="applyCustomSize" @keydown.esc.prevent.stop="cancelSizeEdit" />
        <button type="button" class="primary" @click="applyCustomSize">应用</button>
        <button type="button" @click="cancelSizeEdit">取消</button>
      </div>
    </template>

    <!-- 标注阶段：选区原地不变，所有标注直接画在选区上 -->
    <template v-else>
      <div class="sel-frame" :style="rectCss(r || EMPTY_RECT)" />
      <div class="ann-hit" :style="rectCss(r || EMPTY_RECT)" @pointerdown="onAnnDown">
        <input v-if="textInput" ref="textInputEl" v-model="textInput.value" class="text-input" type="text"
          placeholder="输入文字后回车" :style="{
            left: `${((textInput.x - (r?.x ?? 0)) / Math.max(1, r?.width ?? 1)) * 100}%`,
            top: `${((textInput.y - (r?.y ?? 0)) / Math.max(1, r?.height ?? 1)) * 100}%`,
            fontSize: `${fontSize / Math.max(0.1, dpr)}px`,
            color,
          }" @pointerdown.stop />
      </div>
      <!-- 选中标注的缩放框与控制点（仅覆盖层显示，不进入导出） -->
      <div v-if="selectedBox" class="ann-selection" :style="{
        left: `${selectedBox.left}px`,
        top: `${selectedBox.top}px`,
        width: `${selectedBox.width}px`,
        height: `${selectedBox.height}px`,
      }">
        <span v-for="h in selectedHandles" :key="h.id" class="ann-handle" :class="`ah-${h.id}`"
          :style="h.css" :title="`拖动调整 (${h.id})`" @pointerdown="onAnnHandleDown($event, h.id)" />
      </div>

      <div class="ann-bar" :style="annBarStyle" :title="`${toolHint} · 选择工具下点已有标注可拖动/缩放 · 绘制工具可直接在已有图案上叠加 · Del 删除 · Esc 退出`" @pointerdown.stop>
        <button v-for="t in annTools" :key="t.id" type="button" class="tool-btn ico-btn"
          :class="{ active: tool === t.id }" :title="`${t.label} (${t.key})：${t.hint}`"
          :aria-label="t.label" @click="chooseTool(t.id)">
          <span class="ic" v-html="shotIcon(t.id)"></span>
        </button>
        <span class="sep" />
        <button type="button" class="ico-btn" :disabled="!undoStack.length"
          :title="`撤销 (${shortcut('undo')})`" aria-label="撤销" @click="undo">
          <span class="ic" v-html="shotIcon('undo')"></span>
        </button>
        <button type="button" class="ico-btn" :disabled="!redoStack.length"
          :title="`重做 (${shortcut('redo')})`" aria-label="重做" @click="redo">
          <span class="ic" v-html="shotIcon('redo')"></span>
        </button>
        <span class="sep" />
        <PickerDropdown
          :model-value="color"
          :options="colorOptions"
          kind="color"
          title="选择标注颜色"
          aria-label="选择标注颜色"
          @update:model-value="setColor"
        />
        <PickerDropdown
          v-if="tool === 'rect' || selectedIsRect"
          :model-value="currentRectStyle"
          :options="rectStyleOptions"
          kind="rect-style"
          title="方框效果"
          aria-label="方框效果"
          @update:model-value="setRectStyle"
        />
        <span class="sep" />
        <button v-if="tool === 'number'" type="button" class="ico-btn num-ico"
          :title="`序号起始值：${numStart}（点击切换）`" aria-label="切换序号起始值"
          @click="cycleNumberStart">
          <span class="ic" v-html="shotIcon('numberStart')"></span><b class="num-badge">{{ numStart }}</b>
        </button>
        <button type="button" class="ico-btn" title="重选区域 (C)" aria-label="重选区域"
          @click="backToSelect"><span class="ic" v-html="shotIcon('crop')"></span></button>
        <button type="button" class="ico-btn" title="放弃截图 (Esc)" aria-label="放弃"
          @click="cancel"><span class="ic" v-html="shotIcon('x')"></span></button>
        <button type="button" class="ico-btn" title="复制到剪贴板" aria-label="复制"
          @click="finish('copy')"><span class="ic" v-html="shotIcon('copy')"></span></button>
        <button type="button" class="ico-btn" title="钉图到桌面" aria-label="钉图"
          @click="finish('pin')"><span class="ic" v-html="shotIcon('pin')"></span></button>
        <button type="button" class="ico-btn primary" :disabled="busy" title="完成并保存 (Enter)"
          aria-label="完成" @click="finish('save')"><span class="ic" v-html="shotIcon('check')"></span></button>
      </div>
    </template>

    <div v-if="toast" class="toast ok">{{ toast }}</div>
    <div v-if="error" class="toast err">{{ error }}</div>
  </div>
</template>

<style>
/* 覆盖层是独立不透明全屏窗：清掉可能露出的底色，避免窗口边缘闪白 */
html, body, #app {
  background: #000 !important;
  overflow: hidden !important;
}
</style>

<style scoped>
.overlay-root {
  position: fixed;
  inset: 0;
  overflow: hidden;
  cursor: crosshair;
  user-select: none;
  background: #000;
  touch-action: none;
}
.frame, .ann-canvas {
  position: absolute;
  inset: 0;
  width: 100%;
  height: 100%;
  object-fit: fill;
  pointer-events: none;
  z-index: 0;
}
.ann-canvas { z-index: 1; }
.mask {
  position: absolute;
  pointer-events: none;
  z-index: 2;
}
.mask.full {
  inset: 0;
  background: rgba(0, 0, 0, 0.38);
}
/* 选区镂空：四块遮罩矩形压暗选区外，避免 9999px box-shadow 每帧重绘 */
.mask.part {
  background: rgba(0, 0, 0, 0.45);
}
.mask.part.annotating {
  background: rgba(0, 0, 0, 0.58);
}
.cross-x, .cross-y {
  position: absolute;
  pointer-events: none;
  z-index: 3;
  background: rgba(255, 255, 255, 0.35);
}
.cross-x { left: 0; right: 0; height: 1px; }
.cross-y { top: 0; bottom: 0; width: 1px; }
.win-highlight {
  position: absolute;
  z-index: 3;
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
.selection, .sel-frame {
  position: absolute;
  border: 1px solid #4da3ff;
  box-shadow: 0 0 0 1px rgba(0, 0, 0, 0.35);
  pointer-events: none;
  z-index: 4;
}
.sel-frame { z-index: 4; }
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
  pointer-events: auto;
  cursor: pointer;
}
.size-tag:hover { background: rgba(45, 140, 240, 0.92); }
.size-tag.outside { top: auto; bottom: calc(100% + 6px); }
.mini-bar {
  position: absolute;
  z-index: 12;
  display: flex;
  gap: 4px;
  transform: translateX(-50%);
}
.mini-bar button {
  height: 26px;
  padding: 0 10px;
  border: 1px solid rgba(255, 255, 255, 0.18);
  border-radius: 5px;
  background: rgba(18, 18, 22, 0.86);
  color: #e8e8ee;
  font-size: 11px;
  cursor: pointer;
  white-space: nowrap;
}
.mini-bar button.mini-ok { background: #2d8cf0; border-color: #2d8cf0; color: #fff; font-weight: 600; }
.hint, .select-bar, .ann-bar {
  position: absolute;
  z-index: 12;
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
  pointer-events: none;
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
  flex: none;
}
.select-bar button.ico-btn, .ann-bar button.ico-btn, .mini-bar button.ico-btn {
  display: inline-flex;
  align-items: center;
  justify-content: center;
  width: 28px;
  min-width: 28px;
  padding: 0;
}
.ann-bar .ico-btn .ic, .select-bar .ico-btn .ic, .mini-bar .ico-btn .ic {
  display: inline-flex;
  align-items: center;
  justify-content: center;
  line-height: 0;
}
.ann-bar button.num-ico {
  width: auto;
  min-width: 40px;
  gap: 3px;
  padding: 0 6px;
}
.num-badge {
  font-size: 10px;
  font-weight: 700;
  line-height: 1;
}
.select-bar button:hover, .ann-bar button:hover { background: rgba(255, 255, 255, 0.17); }
.select-bar button.on, .ann-bar button.active { border-color: #4da3ff; color: #8cc8ff; background: rgba(77, 163, 255, 0.18); }
.ann-bar button.primary { background: #2d8cf0; color: #fff; font-weight: 600; }
.ann-bar button.primary:hover { background: #4da3ff; }
.ann-bar button:disabled { opacity: 0.35; cursor: default; }
.sep { width: 1px; height: 16px; background: rgba(255, 255, 255, 0.18); margin: 0 2px; }
.dim-btn { font-variant-numeric: tabular-nums; color: #8cc8ff !important; }
.size-editor {
  position: absolute;
  z-index: 13;
  transform: translateX(-50%);
  display: flex;
  align-items: center;
  gap: 6px;
  padding: 6px 10px;
  border-radius: 7px;
  background: rgba(18, 18, 22, 0.94);
  color: #e8e8ee;
  font-size: 11px;
  font-family: -apple-system, BlinkMacSystemFont, "Segoe UI", sans-serif;
  box-shadow: 0 4px 18px rgba(0, 0, 0, 0.38);
  white-space: nowrap;
}
.size-editor input {
  width: 64px;
  height: 24px;
  padding: 0 6px;
  border: 1px solid rgba(255, 255, 255, 0.24);
  border-radius: 4px;
  background: rgba(255, 255, 255, 0.08);
  color: #fff;
  font-size: 12px;
  font-family: inherit;
  user-select: text;
  -webkit-user-select: text;
  outline: none;
}
.size-editor input:focus { border-color: #4da3ff; }
.size-editor button {
  height: 24px;
  padding: 0 9px;
  border: 1px solid transparent;
  border-radius: 4px;
  background: rgba(255, 255, 255, 0.1);
  color: #e8e8ee;
  font-size: 11px;
  cursor: pointer;
}
.size-editor button.primary { background: #2d8cf0; color: #fff; font-weight: 600; }
.ann-bar {
  flex-direction: row;
  align-items: center;
  gap: 4px;
  padding: 5px 7px;
  cursor: default;
  max-width: calc(100vw - 16px);
  flex-wrap: wrap;
}
.ann-row { display: flex; align-items: center; gap: 4px; flex-wrap: wrap; }
.row-label { font-size: 11px; color: rgba(232, 232, 238, 0.65); padding: 0 2px; }
.ann-tip { font-size: 10px; color: rgba(232, 232, 238, 0.55); padding: 1px 2px 0; }
.ann-hit {
  position: absolute;
  z-index: 5;
  cursor: crosshair;
}
.ann-hit:has(.text-input) { cursor: text; }
.text-input {
  position: absolute;
  z-index: 7;
  min-width: 140px;
  padding: 3px 6px;
  border: 1px solid #4da3ff;
  border-radius: 4px;
  background: rgba(15, 17, 28, 0.88);
  outline: none;
  font-family: inherit;
  font-weight: 600;
  /* 覆盖 .overlay-root 的 user-select: none，否则 WebView2 中光标/IME 会异常 */
  user-select: text;
  -webkit-user-select: text;
  caret-color: #fff;
  pointer-events: auto;
}
.ann-selection {
  position: absolute;
  z-index: 6;
  border: 1px dashed #4da3ff;
  pointer-events: none;
}
.ann-handle {
  position: absolute;
  width: 10px;
  height: 10px;
  background: #fff;
  border: 1px solid #2d8cf0;
  border-radius: 2px;
  pointer-events: auto;
  transform: translate(-50%, -50%);
  box-shadow: 0 0 3px rgba(0, 0, 0, 0.5);
}
.ah-nw { cursor: nwse-resize; }
.ah-n  { cursor: ns-resize; }
.ah-ne { cursor: nesw-resize; }
.ah-e  { cursor: ew-resize; }
.ah-se { cursor: nwse-resize; }
.ah-s  { cursor: ns-resize; }
.ah-sw { cursor: nesw-resize; }
.ah-w  { cursor: ew-resize; }
.ah-start, .ah-end { cursor: move; border-color: #e5484d; }
.toast {
  position: absolute;
  left: 50%;
  z-index: 20;
  transform: translateX(-50%);
  padding: 7px 14px;
  border-radius: 6px;
  color: #fff;
  font-size: 12px;
  pointer-events: none;
  white-space: nowrap;
}
.toast.ok {
  bottom: 20px;
  background: #1f7a4c;
}
.toast.err {
  top: 50%;
  transform: translate(-50%, -50%);
  background: #b42318;
  max-width: min(620px, 84vw);
  white-space: normal;
  text-align: center;
  line-height: 1.5;
}
</style>
