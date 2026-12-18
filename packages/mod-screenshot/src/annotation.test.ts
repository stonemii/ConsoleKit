import { describe, expect, it } from 'vitest'
import {
  annBounds,
  clampCrop,
  contrastText,
  hitTest,
  normalizeRect,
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
})
