import { describe, expect, it } from 'vitest'
import {
  annBounds,
  clampCrop,
  contrastText,
  annHandles,
  hitTest,
  hitTestAnnHandle,
  drawAnnotations,
  normalizeRect,
  resizeAnnotation,
  shiftAnnotation,
  type Annotation,
} from './annotation'

describe('annotation geometry', () => {
  it('normalizes reversed drag', () => {
    expect(normalizeRect(120, 80, 30, 10)).toEqual({ x: 30, y: 10, w: 90, h: 70 })
  })

  it('clamps crop inside image bounds', () => {
    expect(clampCrop({ x: -20, y: -10, w: 500, h: 500 }, 200, 100)).toEqual({
      x: 0,
      y: 0,
      w: 200,
      h: 100,
    })
    expect(clampCrop({ x: 180, y: 90, w: 80, h: 80 }, 200, 100)).toEqual({
      x: 180,
      y: 90,
      w: 20,
      h: 10,
    })
  })

  it('picks contrasting label color', () => {
    expect(contrastText('#f5c518')).toBe('#18181b')
    expect(contrastText('#e5484d')).toBe('#ffffff')
  })

  it('hit-tests topmost annotation and arrow segments', () => {
    const anns: Annotation[] = [
      {
        id: 'a1',
        type: 'rect',
        x: 10,
        y: 10,
        w: 60,
        h: 40,
        color: '#e5484d',
        stroke: 4,
      },
      {
        id: 'a2',
        type: 'arrow',
        x1: 100,
        y1: 100,
        x2: 200,
        y2: 100,
        color: '#3b82f6',
        stroke: 4,
      },
    ]
    expect(hitTest(anns, 40, 30)?.id).toBe('a1')
    expect(hitTest(anns, 150, 103)?.id).toBe('a2')
    expect(hitTest(anns, 400, 400)).toBeNull()
    expect(annBounds(anns[0])).toEqual({ x: 10, y: 10, w: 60, h: 40 })
  })

  it('handles empty and single-point brush safely', () => {
    const empty: Annotation = { id: 'b0', type: 'brush', points: [], color: '#e5484d', stroke: 4 }
    expect(annBounds(empty)).toEqual({ x: 0, y: 0, w: 0, h: 0 })
    expect(hitTest([empty], 5, 5)).toBeNull()
    const single: Annotation = { ...empty, id: 'b1', points: [[20, 30]] }
    expect(annBounds(single)).toEqual({ x: 20, y: 30, w: 0, h: 0 })
    expect(hitTest([single], 22, 30, 2)?.id).toBe('b1')
    expect(hitTest([single], 40, 40, 2)).toBeNull()
  })

  it('returns zero crop for a zero-sized image', () => {
    expect(clampCrop({ x: 0, y: 0, w: 10, h: 10 }, 0, 0)).toEqual({ x: 0, y: 0, w: 0, h: 0 })
  })

  it('shifts every annotation type by crop origin', () => {
    const base = { id: 'a', color: '#e5484d', stroke: 4 }
    const anns: Annotation[] = [
      { ...base, type: 'text', x: 10, y: 20, text: 'hi', fontSize: 12 },
      { ...base, type: 'number', x: 10, y: 20, num: 1, radius: 12 },
      { ...base, type: 'arrow', x1: 10, y1: 20, x2: 30, y2: 40 },
      { ...base, type: 'rect', x: 10, y: 20, w: 5, h: 6 },
      { ...base, type: 'mosaic', x: 10, y: 20, w: 5, h: 6, block: 8 },
      { ...base, type: 'brush', points: [[10, 20], [30, 40]] },
    ]
    const shifted = anns.map((a) => shiftAnnotation(a, -5, -10))
    expect(shifted[0]).toMatchObject({ x: 5, y: 10 })
    expect(shifted[1]).toMatchObject({ x: 5, y: 10 })
    expect(shifted[2]).toMatchObject({ x1: 5, y1: 10, x2: 25, y2: 30 })
    expect(shifted[3]).toMatchObject({ x: 5, y: 10, w: 5, h: 6 })
    expect(shifted[4]).toMatchObject({ x: 5, y: 10 })
    expect(shifted[5]).toMatchObject({ points: [[5, 10], [25, 30]] })
  })

  it('exposes resize handles for every annotation type', () => {
    const base = { id: 'a', color: '#e5484d', stroke: 4 }
    const arrow: Annotation = { ...base, type: 'arrow', x1: 10, y1: 20, x2: 60, y2: 70 }
    expect(annHandles(arrow).map((h) => [h.id, h.x, h.y])).toEqual([
      ['start', 10, 20],
      ['end', 60, 70],
    ])
    const rect: Annotation = { ...base, type: 'rect', x: 10, y: 20, w: 40, h: 30 }
    expect(annHandles(rect)).toHaveLength(8)
    expect(hitTestAnnHandle(rect, 50, 50, 4)).toBe('se')
    expect(hitTestAnnHandle(rect, 200, 200, 4)).toBeNull()
    const number = { ...base, type: 'number' as const, x: 50, y: 50, num: 1, radius: 10 }
    expect(annHandles(number).map((h) => [h.id, h.x, h.y])).toEqual([
      ['n', 50, 40], ['e', 60, 50], ['s', 50, 60], ['w', 40, 50],
    ])
    expect(annHandles({ ...base, type: 'text', x: 10, y: 20, text: 'hi', fontSize: 16 })).toHaveLength(1)
  })

  it('resizes arrow endpoints and rect corners without mutating source', () => {
    const arrow: Annotation = { id: 'a1', type: 'arrow', x1: 10, y1: 20, x2: 60, y2: 70, color: '#fff', stroke: 3 }
    expect(resizeAnnotation(arrow, 'end', 10, -5)).toMatchObject({ x1: 10, y1: 20, x2: 70, y2: 65 })
    expect(resizeAnnotation(arrow, 'start', 5, 5)).toMatchObject({ x1: 15, y1: 25, x2: 60, y2: 70 })
    expect(arrow).toMatchObject({ x1: 10, y1: 20, x2: 60, y2: 70 })

    const rect: Annotation = { id: 'r1', type: 'rect', x: 10, y: 20, w: 40, h: 30, color: '#fff', stroke: 3 }
    expect(resizeAnnotation(rect, 'se', 20, 10)).toMatchObject({ x: 10, y: 20, w: 60, h: 40 })
    expect(resizeAnnotation(rect, 'nw', 5, 5)).toMatchObject({ x: 15, y: 25, w: 35, h: 25 })
    // 不允许越过对边缩成负尺寸
    expect(resizeAnnotation(rect, 'nw', 500, 500)).toMatchObject({ w: 4, h: 4, x: 46, y: 46 })
    // 西/北边界夹在画布内，不产生负坐标
    expect(resizeAnnotation(rect, 'w', -20, 0)).toMatchObject({ x: 0, y: 20, w: 50, h: 30 })
  })

  it('resizes brush by scaling points and number/text by handle', () => {
    const brush: Annotation = {
      id: 'b1', type: 'brush', points: [[10, 20], [30, 40], [50, 60]], color: '#fff', stroke: 3,
    }
    expect(resizeAnnotation(brush, 'se', 40, 20)).toMatchObject({
      points: [[10, 20], [50, 50], [90, 80]],
    })

    const number: Annotation = { id: 'n1', type: 'number', x: 50, y: 50, num: 1, radius: 10, color: '#fff', stroke: 3 }
    expect(resizeAnnotation(number, 'e', 10, 0)).toMatchObject({ radius: 20 })
    expect(resizeAnnotation(number, 'n', 0, -5)).toMatchObject({ radius: 15 })

    const text: Annotation = { id: 't1', type: 'text', x: 10, y: 20, text: 'abc', fontSize: 16, color: '#fff', stroke: 3 }
    expect(resizeAnnotation(text, 'se', 20, 20)).toMatchObject({ fontSize: 26 })
  })
})

describe('rect highlighter style', () => {
  it('fills translucent highlight instead of only stroking outline', () => {
    const calls: string[] = []
    const ctx = {
      clearRect: () => calls.push('clearRect'),
      drawImage: () => calls.push('drawImage'),
      save: () => calls.push('save'),
      restore: () => calls.push('restore'),
      beginPath: () => {},
      rect: () => {},
      fill: () => {},
      fillRect: () => calls.push('fillRect'),
      strokeRect: () => calls.push('strokeRect'),
      setLineDash: () => {},
      globalAlpha: 1,
      fillStyle: '',
      strokeStyle: '',
      lineWidth: 1,
      lineJoin: 'round',
    } as unknown as CanvasRenderingContext2D
    const base = { naturalWidth: 100, naturalHeight: 100 } as unknown as HTMLImageElement
    const crop = { x: 0, y: 0, w: 100, h: 100 }

    drawAnnotations(ctx, base, [
      { id: 'h1', type: 'rect', x: 10, y: 20, w: 40, h: 30, color: '#f5c518', stroke: 4, style: 'highlighter' },
    ], crop)
    expect(calls).toContain('fillRect')
    expect(calls).toContain('strokeRect')

    calls.length = 0
    drawAnnotations(ctx, base, [
      { id: 'o1', type: 'rect', x: 10, y: 20, w: 40, h: 30, color: '#e5484d', stroke: 4 },
    ], crop)
    expect(calls).not.toContain('fillRect')
    expect(calls).toContain('strokeRect')
  })
})
