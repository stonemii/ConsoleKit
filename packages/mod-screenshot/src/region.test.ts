import { describe, expect, it } from 'vitest'
import {
  clampRect,
  cssToFrame,
  detectContentRegion,
  findWindowAt,
  framePointInBoxCss,
  frameToCssRect,
  normalizeRect,
  windowRect,
  type DetectedWindow,
} from './region'

function win(over: Partial<DetectedWindow> & Pick<DetectedWindow, 'x' | 'y' | 'width' | 'height'>): DetectedWindow {
  return { title: '', appName: '', z: 0, focused: false, ...over }
}

function fakeImage(w: number, h: number, paint: (x: number, y: number) => [number, number, number]): ImageData {
  const data = new Uint8ClampedArray(w * h * 4)
  for (let y = 0; y < h; y++) {
    for (let x = 0; x < w; x++) {
      const [r, g, b] = paint(x, y)
      const i = (y * w + x) * 4
      data[i] = r; data[i + 1] = g; data[i + 2] = b; data[i + 3] = 255
    }
  }
  return { width: w, height: h, data } as ImageData
}

describe('选区几何', () => {
  it('反向拖拽得到正向矩形', () => {
    expect(normalizeRect(80, 90, 20, 30)).toEqual({ x: 20, y: 30, width: 60, height: 60 })
  })

  it('矩形裁到屏幕边界内', () => {
    expect(clampRect({ x: -10, y: 5, width: 100, height: 20 }, 60, 40)).toEqual({
      x: 0, y: 5, width: 60, height: 20,
    })
    expect(clampRect({ x: 50, y: 30, width: 80, height: 80 }, 60, 40)).toEqual({
      x: 50, y: 30, width: 10, height: 10,
    })
  })

  it('Retina 与负坐标副屏下，鼠标坐标与选区框严格可逆', () => {
    // 主屏 1440x900 逻辑 / 2880x1800 物理；副屏在左侧 offsetX=1440
    const layout = { frameW: 2880, frameH: 1800, displayW: 1440, displayH: 900, offsetX: 1440, offsetY: 0 }
    const framePt = cssToFrame(1440 + 360, 225, layout)
    expect(framePt).toEqual({ x: 720, y: 450 })
    const cssBox = frameToCssRect({ x: 720, y: 450, width: 400, height: 200 }, layout)
    expect(cssBox).toEqual({ left: 1800, top: 225, width: 200, height: 100 })
    // 再映射回去应与原帧矩形一致
    const back = {
      x: cssToFrame(cssBox.left, cssBox.top, layout).x,
      y: cssToFrame(cssBox.left, cssBox.top, layout).y,
    }
    expect(back).toEqual({ x: 720, y: 450 })
  })

  it('Windows 150% 缩放下 CSS 与冻结帧物理像素严格可逆', () => {
    // 2560x1440 物理屏 @150%：CSS 视口 1706.67x960，覆盖层固定在 (0,0) 铺满
    const layout = { frameW: 2560, frameH: 1440, displayW: 2560 / 1.5, displayH: 960, offsetX: 0, offsetY: 0 }
    const pt = cssToFrame(853.3333, 480, layout)
    expect(pt.x).toBeCloseTo(1280, 2)
    expect(pt.y).toBeCloseTo(720, 2)
    const box = frameToCssRect({ x: 1280, y: 720, width: 400, height: 200 }, layout)
    expect(box.left).toBeCloseTo(853.3333, 2)
    expect(box.top).toBeCloseTo(480, 2)
    expect(box.width).toBeCloseTo(266.6667, 2)
    expect(box.height).toBeCloseTo(133.3333, 2)
  })
})

describe('自动识别窗口', () => {
  it('命中指针所在的最内层窗口，不被桌面背景吞掉', () => {
    const windows = [
      win({ x: 0, y: 0, width: 1000, height: 600, title: '桌面', z: 1 }),
      win({ x: 100, y: 80, width: 600, height: 400, title: '编辑器', z: 2 }),
      win({ x: 250, y: 180, width: 200, height: 120, title: '弹窗', z: 3 }),
    ]
    const hit = findWindowAt(windows, 300, 200, 1000, 600)
    expect(hit?.title).toBe('弹窗')
    expect(windowRect(hit!)).toEqual({ x: 250, y: 180, width: 200, height: 120 })
    expect(findWindowAt(windows, 120, 100, 1000, 600)?.title).toBe('编辑器')
    expect(findWindowAt(windows, 900, 500, 1000, 600)?.title).toBe('桌面')
    expect(findWindowAt(windows, 1200, 500, 1000, 600)).toBeNull()
  })
})

describe('智能识别内容区域', () => {
  it('白底中央有色块时框出内容区域', () => {
    const img = fakeImage(120, 80, (x, y) =>
      x >= 30 && x <= 90 && y >= 20 && y <= 60 ? [220, 40, 60] : [255, 255, 255]
    )
    const rect = detectContentRegion(img)
    expect(rect).not.toBeNull()
    // 允许外扩留白
    expect(rect!.x).toBeLessThanOrEqual(30)
    expect(rect!.y).toBeLessThanOrEqual(20)
    expect(rect!.x + rect!.width).toBeGreaterThanOrEqual(90)
    expect(rect!.y + rect!.height).toBeGreaterThanOrEqual(60)
    expect(rect!.x).toBeGreaterThanOrEqual(0)
    expect(rect!.y).toBeGreaterThanOrEqual(0)
  })

  it('纯色屏幕不产生候选区域', () => {
    const img = fakeImage(64, 64, () => [20, 20, 20])
    expect(detectContentRegion(img)).toBeNull()
  })

  it('内容贴近边缘且放大倍率非整数时仍不越出帧外', () => {
    const img = fakeImage(40, 40, (x, y) =>
      x >= 3 && x <= 36 && y >= 3 && y <= 36 ? [30, 40, 200] : [255, 255, 255]
    )
    const rect = detectContentRegion(img, 2.5, 2.5)
    expect(rect).not.toBeNull()
    expect(rect!.x + rect!.width).toBeLessThanOrEqual(Math.round(40 * 2.5))
    expect(rect!.y + rect!.height).toBeLessThanOrEqual(Math.round(40 * 2.5))
  })

  it('盒内手柄使用相对坐标，不叠加选中框左上角造成二次偏移', () => {
    const layout = { frameW: 2000, frameH: 1000, displayW: 1000, displayH: 500, offsetX: 0, offsetY: 0 }
    const box = frameToCssRect({ x: 600, y: 300, width: 200, height: 100 }, layout)
    expect(box).toEqual({ left: 300, top: 150, width: 100, height: 50 })
    const start = framePointInBoxCss({ x: 600, y: 300 }, box.left, box.top, layout)
    const end = framePointInBoxCss({ x: 800, y: 400 }, box.left, box.top, layout)
    expect(start).toEqual({ left: 0, top: 0 })
    expect(end).toEqual({ left: 100, top: 50 })
  })
})
