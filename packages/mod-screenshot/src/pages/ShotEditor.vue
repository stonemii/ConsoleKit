<script setup lang="ts">
/**
 * 截图标注编辑器（全屏浮层）：
 * 裁剪 / 文字 / 数字序号 / 箭头 / 矩形框 / 马赛克 / 画笔 / 换色 / 撤销重做 / 钉图。
 * 标注用原图像素坐标，画布按窗口缩放显示；导出时按裁剪框输出 PNG。
 */
import { computed, nextTick, onBeforeUnmount, onMounted, ref, watch } from 'vue'
import { escStack, shellPinShow, shellSavePng } from '@ck/kernel'
import {
  COLORS,
  RECT_STYLES,
  TOOLS,
  clampCrop,
  drawAnnotations,
  exportAnnotated,
  hitTest,
  nextAnnId,
  normalizeRect,
  type Annotation,
  type ArrowAnn,
  type BrushAnn,
  type MosaicAnn,
  type NumberAnn,
  type Rect,
  type RectAnn,
  type RectStyle,
  type TextAnn,
  type ToolId,
} from '../annotation'
import PickerDropdown from '../components/PickerDropdown.vue'
import { useScreenshotStore, type ShotItem } from '../store'
import { shotIcon } from '../icons'

const props = defineProps<{
  dataUrl: string
  item: ShotItem | null
  initialAnnotations?: Annotation[] | null
  initialCrop?: Rect | null
}>()

const emit = defineEmits<{
  close: []
  saved: [item: ShotItem]
  pin: [dataUrl: string]
  importAsNew: [dataUrl: string, name: string]
}>()

const canvasEl = ref<HTMLCanvasElement | null>(null)
const stageEl = ref<HTMLElement | null>(null)
const base = ref<HTMLImageElement | null>(null)
const anns = ref<Annotation[]>([])
const crop = ref<Rect>({ x: 0, y: 0, w: 1, h: 1 })
const selectedId = ref<string | null>(null)

const tool = ref<ToolId>('crop')
const color = ref(COLORS[0])
const rectStyle = ref<RectStyle>('outline')
const COLOR_NAMES = ['红', '橙', '黄', '绿', '蓝', '紫', '白', '黑']
const colorOptions = COLORS.map((c, i) => ({ id: c, color: c, label: COLOR_NAMES[i] ?? c }))
const rectStyleOptions = RECT_STYLES
const selectedIsRect = computed(() =>
  anns.value.some((a) => a.id === selectedId.value && a.type === 'rect')
)
const currentRectStyle = computed<RectStyle>(() => {
  const a = anns.value.find((x) => x.id === selectedId.value)
  return a?.type === 'rect' && a.style ? a.style : rectStyle.value
})
const stroke = ref(4)
const fontSize = ref(26)
const mosaicBlock = ref(12)
const numberStart = ref(1)
const name = ref(props.item?.name ?? '')

const undoStack = ref<Array<{ anns: Annotation[]; crop: Rect }>>([])
const redoStack = ref<Array<{ anns: Annotation[]; crop: Rect }>>([])
const draft = ref<Annotation | null>(null)
const draftCrop = ref<Rect | null>(null)
const pointerStart = ref<[number, number] | null>(null)
const textInput = ref<{ x: number; y: number; value: string } | null>(null)
const textInputEl = ref<HTMLInputElement | null>(null)
const fitScale = ref(1)
const zoom = ref(1)
const busy = ref(false)
const notice = ref('')

const scale = computed(() => fitScale.value * zoom.value)
const natW = computed(() => base.value?.naturalWidth ?? 0)
const natH = computed(() => base.value?.naturalHeight ?? 0)
const cropInfo = computed(() =>
  base.value
    ? `${Math.round(crop.value.w)} × ${Math.round(crop.value.h)} px`
    : ''
)
const toolHint = computed(() => TOOLS.find((t) => t.id === tool.value)?.hint ?? '')

function pushHistory() {
  undoStack.value.push({
    anns: JSON.parse(JSON.stringify(anns.value)) as Annotation[],
    crop: { ...crop.value },
  })
  if (undoStack.value.length > 60) undoStack.value.shift()
  redoStack.value = []
}

function undo() {
  const prev = undoStack.value.pop()
  if (!prev) return
  redoStack.value.push({ anns: JSON.parse(JSON.stringify(anns.value)) as Annotation[], crop: { ...crop.value } })
  anns.value = prev.anns
  crop.value = prev.crop
  selectedId.value = null
  render()
}

function redo() {
  const next = redoStack.value.pop()
  if (!next) return
  undoStack.value.push({ anns: JSON.parse(JSON.stringify(anns.value)) as Annotation[], crop: { ...crop.value } })
  anns.value = next.anns
  crop.value = next.crop
  selectedId.value = null
  render()
}

function setTool(id: ToolId) {
  tool.value = id
  textInput.value = null
  if (id !== 'select') selectedId.value = null
  render()
}

function setColor(c: string) {
  color.value = c
  if (selectedId.value) {
    const a = anns.value.find((x) => x.id === selectedId.value)
    if (a && a.color !== c) {
      pushHistory()
      a.color = c
      render()
    }
  }
}

function setRectStyle(s: string) {
  const style: RectStyle = s === 'highlighter' ? 'highlighter' : 'outline'
  rectStyle.value = style
  const a = anns.value.find((x) => x.id === selectedId.value)
  if (a?.type === 'rect' && a.style !== style) {
    pushHistory()
    a.style = style
    render()
  }
}

function deleteSelected() {
  if (!selectedId.value) return
  pushHistory()
  anns.value = anns.value.filter((a) => a.id !== selectedId.value)
  selectedId.value = null
  render()
}

function clearAll() {
  if (!anns.value.length) return
  pushHistory()
  anns.value = []
  crop.value = { x: 0, y: 0, w: natW.value || 1, h: natH.value || 1 }
  selectedId.value = null
  render()
}

function resetCrop() {
  pushHistory()
  crop.value = { x: 0, y: 0, w: natW.value || 1, h: natH.value || 1 }
  render()
}

function recomputeFit() {
  const stage = stageEl.value
  if (!stage || !base.value) return
  const w = natW.value
  const h = natH.value
  if (!w || !h) return
  const availW = Math.max(240, stage.clientWidth - 48)
  const availH = Math.max(180, stage.clientHeight - 48)
  fitScale.value = Math.min(1, availW / w, availH / h)
}

function zoomBy(delta: number) {
  zoom.value = Math.min(3, Math.max(0.25, Number((zoom.value + delta).toFixed(2))))
}

function render() {
  const canvas = canvasEl.value
  const img = base.value
  if (!canvas || !img) return
  const w = img.naturalWidth || img.width
  const h = img.naturalHeight || img.height
  if (canvas.width !== w) canvas.width = w
  if (canvas.height !== h) canvas.height = h
  const ctx = canvas.getContext('2d')
  if (!ctx) return
  const list = draft.value ? [...anns.value, draft.value] : anns.value
  drawAnnotations(ctx, img, list, draftCrop.value ?? crop.value, {
    showCropMask: tool.value === 'crop' || draftCrop.value !== null,
    selectedId: selectedId.value,
  })
}

function imagePos(e: PointerEvent): [number, number] {
  const rect = canvasEl.value!.getBoundingClientRect()
  return [
    (e.clientX - rect.left) / scale.value,
    (e.clientY - rect.top) / scale.value,
  ]
}

function onPointerDown(e: PointerEvent) {
  if (!base.value || !canvasEl.value || textInput.value) return
  const [x, y] = imagePos(e)
  canvasEl.value.setPointerCapture(e.pointerId)
  pointerStart.value = [x, y]

  if (tool.value === 'crop') {
    draftCrop.value = { x, y, w: 0, h: 0 }
    render()
    return
  }
  if (tool.value === 'select') {
    const hit = hitTest(anns.value, x, y, 10 / scale.value)
    selectedId.value = hit?.id ?? null
    render()
    return
  }
  if (tool.value === 'text') {
    textInput.value = { x, y, value: '' }
    void nextTick(() => textInputEl.value?.focus())
    return
  }
  if (tool.value === 'number') {
    pushHistory()
    const used = anns.value.filter((a): a is NumberAnn => a.type === 'number').map((a) => a.num)
    const num = used.length ? Math.max(...used) + 1 : numberStart.value
    anns.value.push({
      id: nextAnnId(),
      type: 'number',
      x,
      y,
      num,
      radius: Math.max(12, Math.round(fontSize.value * 0.7)),
      color: color.value,
      stroke: stroke.value,
    })
    render()
    return
  }
  const common = { id: nextAnnId(), color: color.value, stroke: stroke.value }
  if (tool.value === 'arrow') {
    draft.value = { ...common, type: 'arrow', x1: x, y1: y, x2: x, y2: y } as ArrowAnn
  } else if (tool.value === 'rect') {
    draft.value = { ...common, type: 'rect', x, y, w: 0, h: 0, style: rectStyle.value } as RectAnn
  } else if (tool.value === 'mosaic') {
    draft.value = { ...common, type: 'mosaic', x, y, w: 0, h: 0, block: mosaicBlock.value } as MosaicAnn
  } else if (tool.value === 'brush') {
    draft.value = { ...common, type: 'brush', points: [[x, y]] } as BrushAnn
  }
  render()
}

function onPointerMove(e: PointerEvent) {
  if (!pointerStart.value || !base.value) return
  const [x, y] = imagePos(e)
  const [sx, sy] = pointerStart.value
  if (draftCrop.value) {
    draftCrop.value = normalizeRect(sx, sy, x, y)
    render()
    return
  }
  const d = draft.value
  if (!d) return
  if (d.type === 'arrow') {
    d.x2 = x
    d.y2 = y
  } else if (d.type === 'rect' || d.type === 'mosaic') {
    const r = normalizeRect(sx, sy, x, y)
    d.x = r.x
    d.y = r.y
    d.w = r.w
    d.h = r.h
  } else if (d.type === 'brush') {
    d.points.push([x, y])
  }
  render()
}

function onPointerUp() {
  pointerStart.value = null
  if (draftCrop.value) {
    const r = draftCrop.value
    draftCrop.value = null
    if (r.w > 12 && r.h > 12) {
      pushHistory()
      crop.value = clampCrop(r, natW.value, natH.value)
      setTool('select')
    }
    render()
    return
  }
  const d = draft.value
  draft.value = null
  if (!d) return
  const valid =
    (d.type === 'arrow' && Math.hypot(d.x2 - d.x1, d.y2 - d.y1) > 6) ||
    ((d.type === 'rect' || d.type === 'mosaic') && d.w > 4 && d.h > 4) ||
    (d.type === 'brush' && d.points.length > 1)
  if (valid) {
    pushHistory()
    anns.value.push(d)
  }
  render()
}

function commitText() {
  const input = textInput.value
  if (!input) return
  const value = input.value.trim()
  textInput.value = null
  if (!value) return
  pushHistory()
  const a: TextAnn = {
    id: nextAnnId(),
    type: 'text',
    x: input.x,
    y: input.y,
    text: value,
    fontSize: fontSize.value,
    color: color.value,
    stroke: stroke.value,
  }
  anns.value.push(a)
  selectedId.value = a.id
  render()
}

function cancelText() {
  textInput.value = null
}

function currentPng(): string {
  if (!base.value) throw new Error('图片尚未加载')
  return exportAnnotated(base.value, anns.value, crop.value)
}

async function save() {
  if (!props.item || busy.value) return
  busy.value = true
  notice.value = ''
  try {
    const png = currentPng()
    const store = useScreenshotStore()
    const updated = await store.saveEdit(
      props.item.id,
      png,
      name.value.trim() || props.item.name,
      anns.value,
      crop.value
    )
    emit('saved', updated)
    notice.value = '已保存到历史'
    setTimeout(() => (notice.value = ''), 2000)
  } catch (e) {
    notice.value = `保存失败：${String((e as { message?: string })?.message ?? e)}`
  } finally {
    busy.value = false
  }
}

async function saveAsNew() {
  if (busy.value) return
  busy.value = true
  try {
    const png = currentPng()
    const nm = (name.value.trim() || props.item?.name || '截图') + ' 副本'
    emit('importAsNew', png, nm)
  } catch (e) {
    notice.value = `导出失败：${String((e as { message?: string })?.message ?? e)}`
  } finally {
    busy.value = false
  }
}

async function pin() {
  if (busy.value) return
  busy.value = true
  try {
    const png = currentPng()
    await shellPinShow(name.value.trim() || '钉图', png, Math.round(crop.value.w), Math.round(crop.value.h))
    if (props.item) {
      const store = useScreenshotStore()
      await store.setPinned(props.item.id, true)
    }
    emit('pin', png)
    notice.value = '已钉在桌面最前'
    setTimeout(() => (notice.value = ''), 2000)
  } catch (e) {
    notice.value = `钉图失败：${String((e as { message?: string })?.message ?? e)}`
  } finally {
    busy.value = false
  }
}

async function copyImage() {
  try {
    const blob = await (await fetch(currentPng())).blob()
    await navigator.clipboard.write([new ClipboardItem({ 'image/png': blob })])
    notice.value = '已复制到剪贴板'
    setTimeout(() => (notice.value = ''), 2000)
  } catch (e) {
    notice.value = `复制失败：${String((e as { message?: string })?.message ?? e)}`
  }
}

async function exportPng() {
  try {
    const out = await shellSavePng('导出截图 PNG', 'png', `${name.value.trim() || 'screenshot'}.png`, currentPng())
    if (out) notice.value = `已导出到 ${out}`
  } catch (e) {
    notice.value = `导出失败：${String((e as { message?: string })?.message ?? e)}`
  }
}

function onKey(e: KeyboardEvent) {
  if (e.key === 'Escape') {
    e.preventDefault()
    e.stopPropagation()
    if (textInput.value) cancelText()
    else emit('close')
    return
  }
  const el = e.target as HTMLElement | null
  if (el && (el.tagName === 'INPUT' || el.tagName === 'TEXTAREA')) return
  if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === 'z') {
    e.preventDefault()
    if (e.shiftKey) redo()
    else undo()
    return
  }
  if (e.key === 'Delete' || e.key === 'Backspace') {
    if (selectedId.value) {
      e.preventDefault()
      deleteSelected()
    }
    return
  }
  if (e.metaKey || e.ctrlKey || e.altKey) return
  const hit = TOOLS.find((t) => t.key.toLowerCase() === e.key.toLowerCase())
  if (hit) setTool(hit.id)
}

async function loadBase() {
  const img = new Image()
  await new Promise<void>((resolve, reject) => {
    img.onload = () => resolve()
    img.onerror = () => reject(new Error('图片加载失败'))
    img.src = props.dataUrl
  })
  base.value = img
  const w = img.naturalWidth
  const h = img.naturalHeight
  const savedCrop = props.initialCrop
  crop.value = savedCrop && savedCrop.w > 0 && savedCrop.h > 0
    ? clampCrop(savedCrop, w, h)
    : { x: 0, y: 0, w, h }
  // 恢复上次保存的矢量标注，实现非破坏性二次编辑
  anns.value = Array.isArray(props.initialAnnotations) ? props.initialAnnotations : []
  undoStack.value = []
  redoStack.value = []
  selectedId.value = null
  await nextTick()
  recomputeFit()
  render()
}

watch(() => props.dataUrl, () => void loadBase())
watch([fitScale, zoom], () => void nextTick(render))

onMounted(() => {
  window.addEventListener('keydown', onKey, true)
  window.addEventListener('resize', recomputeFit)
  escStack.push('full-editor', () => {
    if (textInput.value) cancelText()
    else emit('close')
    return true
  })
  void loadBase()
})

onBeforeUnmount(() => {
  escStack.pop('full-editor')
  window.removeEventListener('keydown', onKey, true)
  window.removeEventListener('resize', recomputeFit)
})
</script>

<template>
  <!-- 挂到 body：脱离壳层 isolation / 布局上下文，确保全屏遮住工作台与导航 -->
  <Teleport to="body">
  <div class="ed-mask">
    <!-- 顶栏：工具 + 颜色 + 参数 -->
    <div class="ed-top">
      <div class="ed-row">
        <input v-model="name" class="ed-name" type="text" placeholder="截图名称" spellcheck="false" />
        <span class="ed-sep" />
        <button
          v-for="t in TOOLS"
          :key="t.id"
          class="ed-tool ico"
          :class="{ active: tool === t.id }"
          type="button"
          :title="`${t.label}（${t.key}）— ${t.hint}`"
          :aria-label="t.label"
          @click="setTool(t.id)"
        >
          <span class="ic" v-html="shotIcon(t.id, 17)"></span>
        </button>
        <span class="ed-sep" />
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
        <span class="ed-sep" />
        <label class="ed-field" title="标注粗细">
          <span class="ic" v-html="shotIcon('stroke', 15)"></span>
          <input v-model.number="stroke" type="range" min="1" max="18" aria-label="粗细" />
        </label>
        <label class="ed-field" title="字号">
          <span class="ic" v-html="shotIcon('fontSize', 15)"></span>
          <input v-model.number="fontSize" type="range" min="12" max="60" aria-label="字号" />
        </label>
        <label class="ed-field" title="马赛克块大小">
          <span class="ic" v-html="shotIcon('mosaic', 15)"></span>
          <input v-model.number="mosaicBlock" type="range" min="4" max="36" aria-label="马赛克" />
        </label>
        <label class="ed-field" title="序号起始值">
          <span class="ic" v-html="shotIcon('number', 15)"></span>
          <input v-model.number="numberStart" class="ed-num" type="number" min="1" max="999" aria-label="序号起始" />
        </label>
        <span class="ed-spacer" />
        <span class="ed-hint" :title="toolHint">{{ cropInfo }}</span>
      </div>
    </div>

    <!-- 画布区 -->
    <div ref="stageEl" class="ed-stage">
      <div class="ed-canvas-wrap" :style="{ width: `${natW * scale}px`, height: `${natH * scale}px` }">
        <canvas
          ref="canvasEl"
          class="ed-canvas"
          :class="{ [`tool-${tool}`]: true }"
          :style="{ width: `${natW * scale}px`, height: `${natH * scale}px` }"
          @pointerdown="onPointerDown"
          @pointermove="onPointerMove"
          @pointerup="onPointerUp"
          @pointercancel="onPointerUp"
        />
        <input
          v-if="textInput"
          ref="textInputEl"
          v-model="textInput.value"
          class="ed-text-input"
          :style="{ left: `${textInput.x * scale}px`, top: `${textInput.y * scale}px`, fontSize: `${fontSize * scale}px` }"
          type="text"
          placeholder="输入文字，Enter 确认"
          spellcheck="false"
          @keydown.enter.prevent="commitText"
          @keydown.esc.prevent="cancelText"
          @blur="commitText"
        />
      </div>
      <div v-if="notice" class="ed-notice">{{ notice }}</div>
    </div>

    <!-- 底栏：历史 / 视图 / 输出 -->
    <div class="ed-bottom">
      <button class="ed-btn ico" type="button" :disabled="!undoStack.length" title="撤销 (Ctrl+Z)" aria-label="撤销" @click="undo">
        <span class="ic" v-html="shotIcon('undo', 16)"></span>
      </button>
      <button class="ed-btn ico" type="button" :disabled="!redoStack.length" title="重做 (Ctrl+Shift+Z)" aria-label="重做" @click="redo">
        <span class="ic" v-html="shotIcon('redo', 16)"></span>
      </button>
      <button class="ed-btn ico" type="button" :disabled="!anns.length" title="删除选中标注 (Del)" aria-label="删除选中" @click="deleteSelected">
        <span class="ic" v-html="shotIcon('trash', 16)"></span>
      </button>
      <button class="ed-btn ico" type="button" title="清空标注" aria-label="清空标注" @click="clearAll">
        <span class="ic" v-html="shotIcon('eraser', 16)"></span>
      </button>
      <button class="ed-btn ico" type="button" title="重置裁剪" aria-label="重置裁剪" @click="resetCrop">
        <span class="ic" v-html="shotIcon('crop', 16)"></span>
      </button>
      <span class="ed-sep" />
      <button class="ed-btn ico" type="button" title="缩小" aria-label="缩小" @click="zoomBy(-0.15)">
        <span class="ic" v-html="shotIcon('zoomOut', 16)"></span>
      </button>
      <button class="ed-btn ico" type="button" title="适应窗口" aria-label="适应窗口" @click="zoom = 1; recomputeFit()">
        <span class="ic" v-html="shotIcon('fit', 16)"></span>
      </button>
      <button class="ed-btn ico" type="button" title="放大" aria-label="放大" @click="zoomBy(0.15)">
        <span class="ic" v-html="shotIcon('zoomIn', 16)"></span>
      </button>
      <span class="ed-spacer" />
      <button class="ed-btn ico" type="button" :disabled="busy" title="复制到剪贴板" aria-label="复制" @click="copyImage">
        <span class="ic" v-html="shotIcon('copy', 16)"></span>
      </button>
      <button class="ed-btn ico" type="button" :disabled="busy" title="导出 PNG" aria-label="导出 PNG" @click="exportPng">
        <span class="ic" v-html="shotIcon('download', 16)"></span>
      </button>
      <button class="ed-btn ico" type="button" :disabled="busy" title="另存为新图" aria-label="另存为新图" @click="saveAsNew">
        <span class="ic" v-html="shotIcon('saveAs', 16)"></span>
      </button>
      <button class="ed-btn accent ico" type="button" :disabled="busy" title="钉图到桌面" aria-label="钉图" @click="pin">
        <span class="ic" v-html="shotIcon('pin', 16)"></span>
      </button>
      <button class="ed-btn primary ico" type="button" :disabled="busy || !item" :title="busy ? '处理中…' : '保存 (Ctrl+S)'" aria-label="保存" @click="save">
        <span class="ic" v-html="shotIcon('save', 16)"></span>
      </button>
      <button class="ed-btn ico" type="button" title="取消并关闭 (Esc)" aria-label="取消" @click="emit('close')">
        <span class="ic" v-html="shotIcon('x', 16)"></span>
      </button>
    </div>
  </div>
  </Teleport>
</template>

<style scoped>
.ed-mask {
  position: fixed;
  inset: 0;
  z-index: 9999;
  display: flex;
  flex-direction: column;
  background: #171622;
  color: #f0ecfa;
}
.ed-top {
  position: relative;
  z-index: 10;
  flex: none;
  background: var(--ck-panel);
  color: var(--ck-on-surface);
  border-bottom: 1px solid var(--ck-line);
  padding: 6px 12px;
  display: flex;
  flex-direction: column;
  gap: 5px;
}
.ed-row {
  display: flex;
  align-items: center;
  gap: 5px;
  flex-wrap: wrap;
}
.ed-name {
  width: 150px;
  height: 28px;
  padding: 0 9px;
  border: 1px solid var(--ck-line);
  border-radius: 7px;
  background: var(--ck-panel-sunken);
  color: var(--ck-on-surface);
  font-size: 12px;
  outline: none;
}
.ed-name:focus {
  border-color: var(--ck-accent);
}
.ed-sep {
  width: 1px;
  height: 20px;
  background: var(--ck-line);
  margin: 0 4px;
}
.ed-spacer {
  flex: 1;
}
.ed-tool {
  height: 28px;
  padding: 0 11px;
  border: 1px solid transparent;
  border-radius: 7px;
  background: transparent;
  color: var(--ck-on-surface-2);
  font-size: 12px;
  font-family: var(--ck-font);
  cursor: pointer;
}
.ed-tool.ico {
  width: 28px;
  padding: 0;
  display: inline-flex;
  align-items: center;
  justify-content: center;
}
.ic {
  display: inline-flex;
  align-items: center;
  justify-content: center;
  line-height: 0;
}
.ed-tool:hover {
  background: var(--ck-panel-sunken);
  color: var(--ck-on-surface);
}
.ed-tool.active {
  background: var(--ck-accent-soft);
  border-color: var(--ck-accent);
  color: var(--ck-accent);
  font-weight: 600;
}
.ed-field {
  display: flex;
  align-items: center;
  gap: 6px;
  font-size: 11px;
  color: var(--ck-on-surface-3);
}
.ed-field input[type='range'] {
  width: 64px;
  accent-color: var(--ck-accent);
}
.ed-num {
  width: 46px;
  height: 24px;
  border: 1px solid var(--ck-line);
  border-radius: 6px;
  background: var(--ck-panel-sunken);
  color: var(--ck-on-surface);
  font-size: 11px;
  padding: 0 5px;
}
.ed-hint {
  font-size: 11px;
  color: var(--ck-on-surface-3);
}
.ed-stage {
  flex: 1;
  min-height: 0;
  overflow: auto;
  display: grid;
  place-items: center;
  position: relative;
  background: repeating-conic-gradient(#221f2e 0% 25%, #1b1925 0% 50%) 50% / 20px 20px;
}
.ed-canvas-wrap {
  position: relative;
  flex: none;
  box-shadow: 0 12px 40px rgba(0, 0, 0, 0.45);
}
.ed-canvas {
  display: block;
  touch-action: none;
  cursor: crosshair;
}
.ed-canvas.tool-select {
  cursor: default;
}
.ed-canvas.tool-crop {
  cursor: crosshair;
}
.ed-text-input {
  position: absolute;
  z-index: 5;
  min-width: 140px;
  height: 1.7em;
  padding: 0 6px;
  border: 2px solid var(--ck-accent);
  border-radius: 6px;
  background: rgba(15, 17, 28, 0.86);
  color: #fff;
  outline: none;
}
.ed-notice {
  position: absolute;
  left: 50%;
  bottom: 16px;
  transform: translateX(-50%);
  padding: 8px 16px;
  border-radius: 10px;
  background: var(--ck-panel);
  color: var(--ck-on-surface);
  font-size: 12px;
  box-shadow: var(--ck-shadow-e3);
}
.ed-bottom {
  flex: none;
  display: flex;
  align-items: center;
  gap: 6px;
  padding: 9px 14px;
  background: var(--ck-panel);
  color: var(--ck-on-surface);
  border-top: 1px solid var(--ck-line);
  flex-wrap: wrap;
}
.ed-btn {
  height: 30px;
  padding: 0 12px;
  border: 1px solid var(--ck-line);
  border-radius: 8px;
  background: var(--ck-panel-sunken);
  color: var(--ck-on-surface);
  font-size: 12px;
  font-family: var(--ck-font);
  cursor: pointer;
}
.ed-btn.ico {
  width: 30px;
  padding: 0;
  display: inline-flex;
  align-items: center;
  justify-content: center;
}
.ed-btn:hover:not(:disabled) {
  border-color: var(--ck-line-strong);
  background: var(--ck-panel-hover);
}
.ed-btn:disabled {
  opacity: 0.45;
  cursor: default;
}
.ed-btn.primary {
  background: var(--ck-accent);
  border-color: var(--ck-accent);
  color: var(--ck-accent-contrast);
  font-weight: 600;
}
.ed-btn.accent {
  border-color: var(--ck-accent);
  color: var(--ck-accent);
}
</style>
