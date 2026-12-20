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

export interface RectAnn extends BaseAnn {
  type: 'rect'
  x: number
  y: number
  w: number
  h: number
}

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
  { id: 'select', label: '选择', hint: '点选标注后换色 / 删除', key: 'V' },
  { id: 'crop', label: '裁剪', hint: '框选保留区域，可反复调整', key: 'C' },
  { id: 'text', label: '文字', hint: '点击放置并输入文字', key: 'T' },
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

export interface DrawOptions {
  /** 预览时给裁剪区外盖一层暗色并显示虚线框；导出时传 false */
  showCropMask?: boolean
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
  ctx.drawImage(base, 0, 0, w, h)

  // 马赛克始终取「未标注底图」的像素，后加马赛克不会把之前画的文字/箭头一起糊掉
  let sourceCanvas: HTMLCanvasElement | null = null
  const sourceBase = (): HTMLCanvasElement => {
    if (!sourceCanvas) {
      sourceCanvas = document.createElement('canvas')
      sourceCanvas.width = w
      sourceCanvas.height = h
      sourceCanvas.getContext('2d')?.drawImage(base, 0, 0, w, h)
    }
    return sourceCanvas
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
    return { x: a.x, y: a.y, w: Math.max(48, a.text.length * a.fontSize * 0.7), h: lines * a.fontSize * 1.35 }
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
