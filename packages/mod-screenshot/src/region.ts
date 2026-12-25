/**
 * 选区几何与「自动识别区域」算法（纯函数，可单测）。
 * 坐标一律使用冻结帧的物理像素。
 */
export interface Rect {
  x: number
  y: number
  width: number
  height: number
}

export interface DetectedWindow {
  title: string
  appName: string
  x: number
  y: number
  width: number
  height: number
  z: number
  focused: boolean
}

export function normalizeRect(x1: number, y1: number, x2: number, y2: number): Rect {
  return {
    x: Math.round(Math.min(x1, x2)),
    y: Math.round(Math.min(y1, y2)),
    width: Math.round(Math.abs(x2 - x1)),
    height: Math.round(Math.abs(y2 - y1)),
  }
}

export function clampRect(r: Rect, maxW: number, maxH: number): Rect {
  const x = Math.max(0, Math.min(Math.round(r.x), Math.max(0, maxW - 1)))
  const y = Math.max(0, Math.min(Math.round(r.y), Math.max(0, maxH - 1)))
  return {
    x,
    y,
    width: Math.max(1, Math.min(Math.round(r.width), maxW - x)),
    height: Math.max(1, Math.min(Math.round(r.height), maxH - y)),
  }
}

export function pointInRect(px: number, py: number, r: Rect): boolean {
  return px >= r.x && px < r.x + r.width && py >= r.y && py < r.y + r.height
}

export function rectArea(r: Rect): number {
  return Math.max(0, r.width) * Math.max(0, r.height)
}

export function windowRect(w: DetectedWindow): Rect {
  return { x: w.x, y: w.y, width: w.width, height: w.height }
}

/**
 * 自动识别窗口：命中指针所在的最内层可见窗口。
 * 先排除占满整屏的背景/桌面窗口（除非没有其它候选），再按面积从小到大、z 序优先。
 */
export function findWindowAt(
  windows: DetectedWindow[],
  px: number,
  py: number,
  frameW: number,
  frameH: number
): DetectedWindow | null {
  const screenArea = frameW * frameH
  const hits = windows.filter((w) =>
    pointInRect(px, py, { x: w.x, y: w.y, width: w.width, height: w.height })
  )
  if (!hits.length) return null
  const foreground = hits.filter((w) => rectArea(windowRect(w)) < screenArea * 0.94)
  const pool = foreground.length ? foreground : hits
  return pool.sort((a, b) => {
    const diff = rectArea(windowRect(a)) - rectArea(windowRect(b))
    return diff !== 0 ? diff : a.z - b.z
  })[0]
}

/**
 * 自动识别内容区域：估计外圈背景色，按色差得到前景投影，取最大的连续内容带。
 * 适用于「大片纯色/留白背景 + 中央内容」的窗口或文档。
 * image 为降采样后的 ImageData，scaleX/scaleY 为采样像素对应原图像素的倍率。
 */
export function detectContentRegion(
  image: ImageData,
  scaleX = 1,
  scaleY = 1
): Rect | null {
  const { width: w, height: h, data } = image
  if (w < 8 || h < 8) return null

  // 1. 外圈像素量化统计，取众数桶的平均色作为背景色
  const border = Math.max(1, Math.min(3, Math.floor(Math.min(w, h) / 20)))
  const buckets = new Map<number, { r: number; g: number; b: number; n: number }>()
  const sampleBorder = (x: number, y: number) => {
    const i = (y * w + x) * 4
    const r = data[i], g = data[i + 1], b = data[i + 2]
    const key = ((r >> 4) << 8) | ((g >> 4) << 4) | (b >> 4)
    const acc = buckets.get(key) ?? { r: 0, g: 0, b: 0, n: 0 }
    acc.r += r; acc.g += g; acc.b += b; acc.n += 1
    buckets.set(key, acc)
  }
  for (let x = 0; x < w; x++) {
    for (let t = 0; t < border; t++) { sampleBorder(x, t); sampleBorder(x, h - 1 - t) }
  }
  for (let y = 0; y < h; y++) {
    for (let t = 0; t < border; t++) { sampleBorder(t, y); sampleBorder(w - 1 - t, y) }
  }
  let bg = { r: 0, g: 0, b: 0, n: 1 }
  for (const acc of buckets.values()) if (acc.n > bg.n) bg = acc
  const bgR = bg.r / bg.n, bgG = bg.g / bg.n, bgB = bg.b / bg.n

  // 2. 前景二值化 + 行列投影
  const THRESHOLD = 42
  const rowHits = new Uint32Array(h)
  const colHits = new Uint32Array(w)
  let fgTotal = 0
  for (let y = 0; y < h; y++) {
    for (let x = 0; x < w; x++) {
      const i = (y * w + x) * 4
      const d = Math.abs(data[i] - bgR) + Math.abs(data[i + 1] - bgG) + Math.abs(data[i + 2] - bgB)
      if (d > THRESHOLD) {
        rowHits[y] += 1
        colHits[x] += 1
        fgTotal += 1
      }
    }
  }
  if (fgTotal < w * h * 0.002) return null

  const rowMin = Math.max(2, Math.round(w * 0.012))
  const colMin = Math.max(2, Math.round(h * 0.012))
  const ry = longestRun(rowHits, rowMin, 2)
  const rx = longestRun(colHits, colMin, 2)
  if (!ry || !rx) return null

  // 3. 外扩留白并映射回原图坐标，确保矩形完整落在帧内（内容贴边时不会越界）
  const frameW = Math.max(1, Math.round(w * scaleX))
  const frameH = Math.max(1, Math.round(h * scaleY))
  const padX = Math.max(2, Math.round(3 * scaleX))
  const padY = Math.max(2, Math.round(3 * scaleY))
  const x0 = Math.max(0, Math.round(rx[0] * scaleX) - padX)
  const y0 = Math.max(0, Math.round(ry[0] * scaleY) - padY)
  const x1 = Math.min(frameW, Math.round((rx[1] + 1) * scaleX) + padX)
  const y1 = Math.min(frameH, Math.round((ry[1] + 1) * scaleY) + padY)
  return {
    x: x0,
    y: y0,
    width: Math.max(1, x1 - x0),
    height: Math.max(1, y1 - y0),
  }
}

/** 找最长的连续命中段，允许跨越 <= gap 个未命中像素（抗文字行间空隙） */
function longestRun(hits: Uint32Array, min: number, gap: number): [number, number] | null {
  const n = hits.length
  let best: [number, number] | null = null
  let bestLen = 0
  let start = -1
  let lastHit = -1
  for (let i = 0; i < n; i++) {
    if (hits[i] >= min) {
      if (start < 0) start = i
      lastHit = i
    } else if (start >= 0 && i - lastHit > gap) {
      const len = lastHit - start + 1
      if (len > bestLen) { bestLen = len; best = [start, lastHit] }
      start = -1
      lastHit = -1
    }
  }
  if (start >= 0) {
    const len = lastHit - start + 1
    if (len > bestLen) { bestLen = len; best = [start, lastHit] }
  }
  return best
}

/** 覆盖层坐标换算：frame 前缀为冻结帧物理像素，display/offset 前缀为屏幕逻辑（CSS）像素 */
export interface OverlayLayout {
  frameW: number
  frameH: number
  displayW: number
  displayH: number
  offsetX: number
  offsetY: number
}

/** 覆盖层内鼠标位置（相对覆盖层根元素）→ 冻结帧物理像素坐标 */
export function cssToFrame(
  x: number,
  y: number,
  layout: OverlayLayout
): { x: number; y: number } {
  return {
    x: ((x - layout.offsetX) / Math.max(1, layout.displayW)) * layout.frameW,
    y: ((y - layout.offsetY) / Math.max(1, layout.displayH)) * layout.frameH,
  }
}

/** 冻结帧物理矩形 → 覆盖层内 CSS 矩形 */
export function frameToCssRect(q: Rect, layout: OverlayLayout) {
  return {
    left: layout.offsetX + (q.x / Math.max(1, layout.frameW)) * layout.displayW,
    top: layout.offsetY + (q.y / Math.max(1, layout.frameH)) * layout.displayH,
    width: (q.width / Math.max(1, layout.frameW)) * layout.displayW,
    height: (q.height / Math.max(1, layout.frameH)) * layout.displayH,
  }
}

/** 冻结帧物理点 → 相对某个绝对定位 CSS 包围盒左上角的位置（用于盒内手柄，避免二次偏移） */
export function framePointInBoxCss(
  point: { x: number; y: number },
  boxLeft: number,
  boxTop: number,
  layout: OverlayLayout
): { left: number; top: number } {
  const p = frameToCssRect({ x: point.x, y: point.y, width: 0, height: 0 }, layout)
  return { left: p.left - boxLeft, top: p.top - boxTop }
}
