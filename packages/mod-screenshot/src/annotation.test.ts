import { describe, expect, it } from 'vitest'
import {
  annBounds,
  clampCrop,
  contrastText,
  hitTest,
  normalizeRect,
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
})
