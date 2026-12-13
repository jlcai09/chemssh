import assert from 'node:assert/strict'
import test from 'node:test'

import { clampContextMenuPosition, positionContextSubmenu } from '../src/utils/contextMenuPosition.ts'

test('context menu near bottom edge is clamped to fit measured height', () => {
  const position = clampContextMenuPosition(300, 620, 220, 400, 1280, 679)
  assert.deepEqual(position, { left: 300, top: 271, maxHeight: 400 })
})

test('tall context menu stays in viewport and receives available scroll height', () => {
  const position = clampContextMenuPosition(300, 620, 220, 800, 1280, 679)
  assert.deepEqual(position, { left: 300, top: 8, maxHeight: 663 })
})

test('context menu is clamped on narrow viewports', () => {
  const position = clampContextMenuPosition(900, 900, 220, 400, 320, 240)
  assert.deepEqual(position, { left: 92, top: 8, maxHeight: 224 })
})

test('submenu opens left at the right edge and moves up at the bottom', () => {
  assert.deepEqual(positionContextSubmenu({ left: 800, right: 1000 }, 550, 140, 180, 1024, 600), {
    left: 660, top: 412, maxHeight: 180
  })
})

test('submenu remains reachable when neither side has enough space', () => {
  assert.deepEqual(positionContextSubmenu({ left: 48, right: 248 }, 200, 150, 300, 320, 240), {
    left: 162, top: 8, maxHeight: 224
  })
})
