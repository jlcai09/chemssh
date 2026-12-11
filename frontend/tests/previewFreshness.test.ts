import assert from 'node:assert/strict'
import { test } from 'node:test'
import { hasPreviewFileChanged } from '../src/utils/previewFreshness.ts'

test('detects preview changes by mtime or size', () => {
  assert.equal(hasPreviewFileChanged({ mtime: '2026-01-01', size: 10 }, { mtime: '2026-01-02', size: 10 }), true)
  assert.equal(hasPreviewFileChanged({ mtime: '2026-01-01', size: 10 }, { mtime: '2026-01-01', size: 11 }), true)
  assert.equal(hasPreviewFileChanged({ mtime: '2026-01-01', size: 10 }, { mtime: '2026-01-01', size: 10 }), false)
})

test('does not report changed when no comparable file metadata is available', () => {
  assert.equal(hasPreviewFileChanged(null, { mtime: '2026-01-02', size: 10 }), false)
  assert.equal(hasPreviewFileChanged({}, {}), false)
})
