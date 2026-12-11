import assert from 'node:assert/strict'
import test from 'node:test'

import { clampContextMenuPosition } from '../src/utils/contextMenuPosition.ts'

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
