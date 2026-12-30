/**
 * 画布标注模型与绘制内核（纯 Canvas 2D，不依赖任何 UI 框架）。
 *
 * 所有标注用原图像素坐标保存，显示在画布上按 CSS 缩放映射到指针坐标；
 * 裁剪只是最终导出时的取景框，调整裁剪不会破坏已有标注。
 */

export type ToolId = 'select' | 'crop' | 'text' | 'number' | 'arrow' | 'rect' | 'mosaic' | 'brush'

export interface Rect {
  x: number
  y: number
  w: number
  h: number
}

interface BaseAnn {
  id: string
  color: string
  stroke: number
}

export interface TextAnn extends BaseAnn {
  type: 'text'
  x: number
  y: number
  text: string
  fontSize: number
}

export interface NumberAnn extends BaseAnn {
  type: 'number'
  x: number
  y: number
  num: number
  radius: number
}

export interface ArrowAnn extends BaseAnn {
  type: 'arrow'
  x1: number
  y1: number
  x2: number
  y2: number
}

export type RectStyle = 'outline' | 'highlighter'

export interface RectAnn extends BaseAnn {
  type: 'rect'
  x: number
  y: number
  w: number
  h: number
  /** 描边方框或半透明荧光笔高亮（缺省按描边处理，兼容历史标注） */
  style?: RectStyle
}

export const RECT_STYLES: Array<{ id: RectStyle; label: string; hint: string }> = [
  { id: 'outline', label: '描边方框', hint: '只画方框轮廓' },
  { id: 'highlighter', label: '荧光笔高亮', hint: '半透明色块高亮选中区域' },
]

export interface MosaicAnn extends BaseAnn {
  type: 'mosaic'
  x: number
  y: number
  w: number
  h: number
  block: number
}

export interface BrushAnn extends BaseAnn {
  type: 'brush'
  points: Array<[number, number]>
}

export type Annotation = TextAnn | NumberAnn | ArrowAnn | RectAnn | MosaicAnn | BrushAnn

export const COLORS = [
  '#e5484d', // 红
  '#f76b15', // 橙
  '#f5c518', // 黄
  '#30a46c', // 绿
  '#3b82f6', // 蓝
  '#8b5cf6', // 紫
  '#ffffff', // 白
  '#18181b', // 黑
]

export const TOOLS: Array<{ id: ToolId; label: string; hint: string; key: string }> = [
  { id: 'select', label: '选择', hint: '点选标注后拖动 / 缩放 / 换色 / Del 删除', key: 'V' },
  { id: 'crop', label: '重选', hint: '重新框选截图区域', key: 'C' },
  { id: 'text', label: '文字', hint: '点击放置并输入文字（Enter 完成）', key: 'T' },
  { id: 'number', label: '序号', hint: '点击放置 1、2、3… 圆形序号', key: 'N' },
  { id: 'arrow', label: '箭头', hint: '拖拽画指示箭头', key: 'A' },
  { id: 'rect', label: '框选', hint: '拖拽画高亮矩形框', key: 'R' },
  { id: 'mosaic', label: '马赛克', hint: '拖拽涂抹要打码的区域', key: 'M' },
  { id: 'brush', label: '画笔', hint: '自由手绘', key: 'B' },
]

let seq = 0
export function nextAnnId(): string {
  seq += 1
  return `a${Date.now().toString(36)}${seq.toString(36)}`
}

/** 将标注整体平移（导出裁剪时把全帧坐标换算成输出 PNG 坐标） */
export function shiftAnnotation(a: Annotation, dx: number, dy: number): Annotation {
  if (a.type === 'arrow') {
    return { ...a, x1: a.x1 + dx, y1: a.y1 + dy, x2: a.x2 + dx, y2: a.y2 + dy }
  }
  if (a.type === 'brush') {
    return { ...a, points: a.points.map(([x, y]) => [x + dx, y + dy]) }
  }
  return { ...a, x: a.x + dx, y: a.y + dy }
}

export function normalizeRect(x1: number, y1: number, x2: number, y2: number): Rect {
  return {
    x: Math.min(x1, x2),
    y: Math.min(y1, y2),
    w: Math.abs(x2 - x1),
    h: Math.abs(y2 - y1),
  }
}

export function clampCrop(rect: Rect, width: number, height: number): Rect {
  if (width <= 0 || height <= 0) return { x: 0, y: 0, w: 0, h: 0 }
  const x = Math.max(0, Math.min(rect.x, width - 1))
  const y = Math.max(0, Math.min(rect.y, height - 1))
  return {
    x,
    y,
    w: Math.max(0, Math.min(rect.w, width - x)),
    h: Math.max(0, Math.min(rect.h, height - y)),
  }
}

/** 按颜色亮度选黑/白前景，保证序号在浅色（如黄/白）上也清晰 */
export function contrastText(color: string): string {
  const m = /^#([0-9a-f]{6})$/i.exec(color)
  if (!m) return '#ffffff'
  const n = parseInt(m[1], 16)
  const r = (n >> 16) & 255
  const g = (n >> 8) & 255
  const b = n & 255
  const lum = (0.299 * r + 0.587 * g + 0.114 * b) / 255
  return lum > 0.62 ? '#18181b' : '#ffffff'
}

/** 马赛克取样的未标注底图缓存（按 img 元素弱引用，避免拖动时反复复制 4K 图） */
const SOURCE_BASE_CACHE = new WeakMap<HTMLImageElement, HTMLCanvasElement>()

export interface DrawOptions {
  /** 预览时给裁剪区外盖一层暗色并显示虚线框；导出时传 false */
  showCropMask?: boolean
  /** 覆盖层预览时底层已有冻结帧 <img>，设 false 只画标注，省去每帧重绘 4K 底图 */
  drawBase?: boolean
  selectedId?: string | null
}

export function drawAnnotations(
  ctx: CanvasRenderingContext2D,
  base: HTMLImageElement,
  anns: Annotation[],
  crop: Rect,
  opts: DrawOptions = {}
): void {
  const w = base.naturalWidth || base.width
  const h = base.naturalHeight || base.height
  ctx.clearRect(0, 0, w, h)
  if (opts.drawBase !== false) {
    ctx.drawImage(base, 0, 0, w, h)
  }

  // 马赛克始终取「未标注底图」的像素，后加马赛克不会把之前画的文字/箭头一起糊掉。
  // 按底图元素缓存离屏 canvas：拖动马赛克时不必每帧重建并复制整张 4K 底图。
  const sourceBase = (): HTMLCanvasElement => {
    let c = SOURCE_BASE_CACHE.get(base)
    if (!c) {
      c = document.createElement('canvas')
      c.width = w
      c.height = h
      c.getContext('2d')?.drawImage(base, 0, 0, w, h)
      SOURCE_BASE_CACHE.set(base, c)
    }
    return c
  }

  for (const a of anns) {
    ctx.save()
    if (a.type === 'mosaic') {
      drawMosaic(ctx, a, sourceBase())
    } else if (a.type === 'text') {
      drawText(ctx, a)
    } else if (a.type === 'number') {
      drawNumber(ctx, a)
    } else if (a.type === 'arrow') {
      drawArrow(ctx, a)
    } else if (a.type === 'rect') {
      drawRect(ctx, a)
    } else if (a.type === 'brush') {
      drawBrush(ctx, a)
    }
    if (opts.selectedId === a.id) {
      ctx.strokeStyle = '#3b82f6'
      ctx.lineWidth = 1.5
      ctx.setLineDash([5, 4])
      const b = annBounds(a)
      ctx.strokeRect(b.x - 5, b.y - 5, b.w + 10, b.h + 10)
      ctx.setLineDash([])
    }
    ctx.restore()
  }

  if (opts.showCropMask && (crop.x > 0 || crop.y > 0 || crop.w < w || crop.h < h)) {
    ctx.save()
    ctx.fillStyle = 'rgba(10, 10, 20, 0.55)'
    ctx.beginPath()
    ctx.rect(0, 0, w, h)
    ctx.rect(crop.x, crop.y, crop.w, crop.h)
    ctx.fill('evenodd')
    ctx.strokeStyle = '#ffffff'
    ctx.lineWidth = 2
    ctx.setLineDash([8, 6])
    ctx.strokeRect(crop.x, crop.y, crop.w, crop.h)
    ctx.setLineDash([])
    ctx.restore()
  }
}

function drawMosaic(ctx: CanvasRenderingContext2D, a: MosaicAnn, source: HTMLCanvasElement): void {
  const r = normalizeRect(a.x, a.y, a.x + a.w, a.y + a.h)
  if (r.w < 2 || r.h < 2) return
  const block = Math.max(4, Math.round(a.block))
  const sw = Math.max(1, Math.ceil(r.w / block))
  const sh = Math.max(1, Math.ceil(r.h / block))
  const small = document.createElement('canvas')
  small.width = sw
  small.height = sh
  const sctx = small.getContext('2d')
  if (!sctx) return
  sctx.imageSmoothingEnabled = true
  sctx.drawImage(source, r.x, r.y, r.w, r.h, 0, 0, sw, sh)
  ctx.imageSmoothingEnabled = false
  ctx.drawImage(small, 0, 0, sw, sh, r.x, r.y, r.w, r.h)
  ctx.imageSmoothingEnabled = true
}

function drawText(ctx: CanvasRenderingContext2D, a: TextAnn): void {
  const lines = a.text.split('\n').filter((l) => l.length > 0)
  if (!lines.length) return
  const size = Math.max(10, a.fontSize)
  ctx.font = `600 ${size}px -apple-system, BlinkMacSystemFont, "PingFang SC", "Microsoft YaHei", sans-serif`
  ctx.textBaseline = 'top'
  const pad = Math.max(4, Math.round(size * 0.28))
  const lineH = Math.round(size * 1.35)
  const tw = Math.max(...lines.map((l) => ctx.measureText(l).width))
  const boxW = tw + pad * 2
  const boxH = lineH * lines.length + pad * 2
  // 半透明底衬保证在任何背景上可读，文字本身用所选颜色
  ctx.fillStyle = 'rgba(15, 17, 28, 0.68)'
  roundRect(ctx, a.x - pad, a.y - pad, boxW, boxH, Math.min(8, pad + 2))
  ctx.fill()
  ctx.strokeStyle = a.color
  ctx.lineWidth = Math.max(1, a.stroke * 0.5)
  ctx.stroke()
  ctx.fillStyle = a.color
  lines.forEach((line, i) => {
    ctx.fillText(line, a.x, a.y + i * lineH)
  })
}

function drawNumber(ctx: CanvasRenderingContext2D, a: NumberAnn): void {
  const r = Math.max(10, a.radius)
  ctx.beginPath()
  ctx.arc(a.x, a.y, r, 0, Math.PI * 2)
  ctx.fillStyle = a.color
  ctx.fill()
  ctx.lineWidth = Math.max(1.5, a.stroke * 0.7)
  ctx.strokeStyle = 'rgba(0,0,0,0.25)'
  ctx.stroke()
  ctx.fillStyle = contrastText(a.color)
  ctx.font = `700 ${Math.round(r * 1.15)}px -apple-system, BlinkMacSystemFont, sans-serif`
  ctx.textAlign = 'center'
  ctx.textBaseline = 'middle'
  ctx.fillText(String(a.num), a.x, a.y + 1)
}

function drawArrow(ctx: CanvasRenderingContext2D, a: ArrowAnn): void {
  const dx = a.x2 - a.x1
  const dy = a.y2 - a.y1
  const len = Math.hypot(dx, dy)
  if (len < 2) return
  const head = Math.min(22, Math.max(10, a.stroke * 4.2))
  const angle = Math.atan2(dy, dx)
  const stopX = a.x2 - Math.cos(angle) * head * 0.7
  const stopY = a.y2 - Math.sin(angle) * head * 0.7
  ctx.strokeStyle = a.color
  ctx.lineWidth = a.stroke
  ctx.lineCap = 'round'
  ctx.lineJoin = 'round'
  ctx.beginPath()
  ctx.moveTo(a.x1, a.y1)
  ctx.lineTo(stopX, stopY)
  ctx.stroke()
  ctx.fillStyle = a.color
  ctx.beginPath()
  ctx.moveTo(a.x2, a.y2)
  ctx.lineTo(a.x2 - Math.cos(angle - 0.42) * head, a.y2 - Math.sin(angle - 0.42) * head)
  ctx.lineTo(a.x2 - Math.cos(angle + 0.42) * head, a.y2 - Math.sin(angle + 0.42) * head)
  ctx.closePath()
  ctx.fill()
}

function drawRect(ctx: CanvasRenderingContext2D, a: RectAnn): void {
  const r = normalizeRect(a.x, a.y, a.x + a.w, a.y + a.h)
  if (r.w < 1 || r.h < 1) return
  if (a.style === 'highlighter') {
    // 荧光笔：半透明填充 + 极淡同色描边，保留底图细节又突出高亮区域
    ctx.save()
    ctx.globalAlpha = 0.34
    ctx.fillStyle = a.color
    ctx.fillRect(r.x, r.y, r.w, r.h)
    ctx.globalAlpha = 0.55
    ctx.strokeStyle = a.color
    ctx.lineWidth = Math.min(2, Math.max(1, a.stroke / 2))
    ctx.lineJoin = 'round'
    ctx.strokeRect(r.x, r.y, r.w, r.h)
    ctx.restore()
    return
  }
  ctx.strokeStyle = a.color
  ctx.lineWidth = a.stroke
  ctx.lineJoin = 'round'
  ctx.strokeRect(r.x, r.y, r.w, r.h)
}

function drawBrush(ctx: CanvasRenderingContext2D, a: BrushAnn): void {
  if (a.points.length < 2) return
  ctx.strokeStyle = a.color
  ctx.lineWidth = a.stroke
  ctx.lineCap = 'round'
  ctx.lineJoin = 'round'
  ctx.beginPath()
  ctx.moveTo(a.points[0][0], a.points[0][1])
  for (let i = 1; i < a.points.length; i++) {
    ctx.lineTo(a.points[i][0], a.points[i][1])
  }
  ctx.stroke()
}

function roundRect(ctx: CanvasRenderingContext2D, x: number, y: number, w: number, h: number, r: number): void {
  ctx.beginPath()
  ctx.moveTo(x + r, y)
  ctx.arcTo(x + w, y, x + w, y + h, r)
  ctx.arcTo(x + w, y + h, x, y + h, r)
  ctx.arcTo(x, y + h, x, y, r)
  ctx.arcTo(x, y, x + w, y, r)
  ctx.closePath()
}

export function annBounds(a: Annotation): Rect {
  if (a.type === 'text') {
    const lines = a.text.split('\n').length || 1
    const width = Array.from(a.text).reduce(
      (sum, ch) => sum + (ch.charCodeAt(0) > 255 ? 1 : 0.62),
      0
    ) * a.fontSize
    return {
      x: a.x,
      y: a.y,
      w: Math.max(48, width + a.fontSize * 0.6),
      h: lines * a.fontSize * 1.35 + a.fontSize * 0.6,
    }
  }
  if (a.type === 'number') {
    return { x: a.x - a.radius, y: a.y - a.radius, w: a.radius * 2, h: a.radius * 2 }
  }
  if (a.type === 'arrow') {
    return normalizeRect(a.x1, a.y1, a.x2, a.y2)
  }
  if (a.type === 'brush') {
    if (!a.points.length) return { x: 0, y: 0, w: 0, h: 0 }
    let minX = a.points[0][0]
    let minY = a.points[0][1]
    let maxX = minX
    let maxY = minY
    for (const [px, py] of a.points) {
      minX = Math.min(minX, px)
      minY = Math.min(minY, py)
      maxX = Math.max(maxX, px)
      maxY = Math.max(maxY, py)
    }
    return { x: minX, y: minY, w: maxX - minX, h: maxY - minY }
  }
  return normalizeRect(a.x, a.y, a.x + a.w, a.y + a.h)
}

export function hitTest(anns: Annotation[], x: number, y: number, pad = 8): Annotation | null {
  for (let i = anns.length - 1; i >= 0; i--) {
    const a = anns[i]
    if (a.type === 'arrow' || a.type === 'brush') {
      const pts: Array<[number, number]> = a.type === 'arrow' ? [[a.x1, a.y1], [a.x2, a.y2]] : a.points
      if (pts.length === 1) {
        if (Math.hypot(x - pts[0][0], y - pts[0][1]) <= a.stroke + pad) return a
      }
      for (let j = 1; j < pts.length; j++) {
        if (distToSegment(x, y, pts[j - 1], pts[j]) <= a.stroke + pad) return a
      }
    } else {
      const b = annBounds(a)
      if (x >= b.x - pad && x <= b.x + b.w + pad && y >= b.y - pad && y <= b.y + b.h + pad) {
        return a
      }
    }
  }
  return null
}

export type AnnHandleId =
  | 'nw' | 'n' | 'ne' | 'e' | 'se' | 's' | 'sw' | 'w'
  | 'start' | 'end'

export interface AnnHandlePoint {
  id: AnnHandleId
  x: number
  y: number
}

const BOX_HANDLES: Array<{ id: AnnHandleId; fx: number; fy: number }> = [
  { id: 'nw', fx: 0, fy: 0 },
  { id: 'n', fx: 0.5, fy: 0 },
  { id: 'ne', fx: 1, fy: 0 },
  { id: 'e', fx: 1, fy: 0.5 },
  { id: 'se', fx: 1, fy: 1 },
  { id: 's', fx: 0.5, fy: 1 },
  { id: 'sw', fx: 0, fy: 1 },
  { id: 'w', fx: 0, fy: 0.5 },
]

/** 选中标注后可调的控制点：箭头为双端点，矩形/马赛克/画笔为包围框 8 点，序号为圆周四正点，文字为右下字号点 */
export function annHandles(a: Annotation): AnnHandlePoint[] {
  if (a.type === 'arrow') {
    return [
      { id: 'start', x: a.x1, y: a.y1 },
      { id: 'end', x: a.x2, y: a.y2 },
    ]
  }
  const b = annBounds(a)
  if (a.type === 'number') {
    return BOX_HANDLES.filter((h) => h.id === 'n' || h.id === 'e' || h.id === 's' || h.id === 'w')
      .map((h) => ({ id: h.id, x: b.x + b.w * h.fx, y: b.y + b.h * h.fy }))
  }
  if (a.type === 'text') {
    return [{ id: 'se', x: b.x + b.w, y: b.y + b.h }]
  }
  return BOX_HANDLES.map((h) => ({ id: h.id, x: b.x + b.w * h.fx, y: b.y + b.h * h.fy }))
}

export function hitTestAnnHandle(
  a: Annotation,
  x: number,
  y: number,
  tol: number
): AnnHandleId | null {
  for (const h of annHandles(a)) {
    if (Math.abs(x - h.x) <= tol && Math.abs(y - h.y) <= tol) return h.id
  }
  return null
}

/** 按控制点缩放标注，返回新对象（orig 不变，便于撤销栈与响应式替换） */
export function resizeAnnotation(
  orig: Annotation,
  handle: AnnHandleId,
  dx: number,
  dy: number
): Annotation {
  const minBox = 4
  if (orig.type === 'arrow') {
    if (handle === 'start') return { ...orig, x1: orig.x1 + dx, y1: orig.y1 + dy }
    if (handle === 'end') return { ...orig, x2: orig.x2 + dx, y2: orig.y2 + dy }
    return orig
  }
  if (orig.type === 'number') {
    if (handle === 'start' || handle === 'end') return orig
    const h = annHandles(orig).find((v) => v.id === handle)
    if (!h) return orig
    const radius = Math.hypot(h.x + dx - orig.x, h.y + dy - orig.y)
    return { ...orig, radius: Math.max(8, Math.min(120, radius)) }
  }
  if (orig.type === 'text') {
    if (handle !== 'se') return orig
    return {
      ...orig,
      fontSize: Math.max(10, Math.min(96, Math.round(orig.fontSize + (dx + dy) / 4))),
    }
  }
  const b = annBounds(orig)
  let x1 = b.x
  let y1 = b.y
  let x2 = b.x + b.w
  let y2 = b.y + b.h
  if (handle.includes('w')) x1 = Math.min(Math.max(0, x1 + dx), x2 - minBox)
  if (handle.includes('e')) x2 = Math.max(x1 + minBox, x2 + dx)
  if (handle.includes('n')) y1 = Math.min(Math.max(0, y1 + dy), y2 - minBox)
  if (handle.includes('s')) y2 = Math.max(y1 + minBox, y2 + dy)
  const w = Math.max(minBox, x2 - x1)
  const h = Math.max(minBox, y2 - y1)
  if (orig.type === 'brush') {
    const sx = b.w > 0 ? w / b.w : 1
    const sy = b.h > 0 ? h / b.h : 1
    return {
      ...orig,
      points: orig.points.map(([px, py]) => [x1 + (px - b.x) * sx, y1 + (py - b.y) * sy]),
    }
  }
  return { ...orig, x: x1, y: y1, w, h }
}

function distToSegment(px: number, py: number, a: [number, number], b: [number, number]): number {
  const dx = b[0] - a[0]
  const dy = b[1] - a[1]
  const l2 = dx * dx + dy * dy
  if (l2 === 0) return Math.hypot(px - a[0], py - a[1])
  let t = ((px - a[0]) * dx + (py - a[1]) * dy) / l2
  t = Math.max(0, Math.min(1, t))
  return Math.hypot(px - (a[0] + t * dx), py - (a[1] + t * dy))
}

/** 按裁剪框输出最终 PNG dataUrl：先在全尺寸画布合成（马赛克取源不会越界），再裁切 */
export function exportAnnotated(
  base: HTMLImageElement,
  anns: Annotation[],
  crop: Rect
): string {
  const w = base.naturalWidth || base.width
  const h = base.naturalHeight || base.height
  const full = document.createElement('canvas')
  full.width = w
  full.height = h
  const fctx = full.getContext('2d')
  if (!fctx) throw new Error('无法创建画布')
  drawAnnotations(fctx, base, anns, crop, { showCropMask: false })

  const out = document.createElement('canvas')
  out.width = Math.max(1, Math.round(crop.w))
  out.height = Math.max(1, Math.round(crop.h))
  const octx = out.getContext('2d')
  if (!octx) throw new Error('无法创建画布')
  octx.drawImage(full, crop.x, crop.y, crop.w, crop.h, 0, 0, out.width, out.height)
  return out.toDataURL('image/png')
}
