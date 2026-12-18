import assert from 'node:assert/strict'
import { test } from 'node:test'
import type { FileItem } from '../src/api/files'
import { createDirectoryRefresh, restoreSelection } from '../src/utils/directoryRefresh.ts'

function entry(name: string, mtime = 'old'): FileItem {
  return { path: `/work/${name}`, name, type: 'file', mtime, size: 1, extension: '', preview_type: 'text' }
}

test('small listing interactions debounce and double-click bypasses recent results', async context => {
  context.mock.timers.enable({ apis: ['Date', 'setTimeout'] })
  const original = entry('a')
  let listing = { path: '/work', items: [original] }
  let calls = 0
  const refresh = createDirectoryRefresh(() => listing, async path => {
    calls++
    return { path, items: [entry('a', String(calls))] }
  }, result => { listing = result })
  refresh.schedule()
  context.mock.timers.tick(300)
  refresh.schedule()
  context.mock.timers.tick(399)
  assert.equal(calls, 0)
  context.mock.timers.tick(1)
  await Promise.resolve()
  assert.equal(listing.items[0].mtime, '1')
  refresh.schedule()
  context.mock.timers.tick(400)
  assert.equal(calls, 1)
  refresh.schedule()
  assert.equal((await refresh.beforeOpen(original))?.mtime, '2')
  context.mock.timers.tick(500)
  assert.equal(calls, 2)
})

test('100 entries skip background refresh but open still detects removal', async context => {
  context.mock.timers.enable({ apis: ['setTimeout'] })
  const listing = { path: '/work', items: Array.from({ length: 100 }, (_, index) => entry(String(index))) }
  let calls = 0
  const refresh = createDirectoryRefresh(() => listing, async path => {
    calls++
    return { path, items: [] }
  }, () => {})
  refresh.schedule()
  context.mock.timers.tick(500)
  assert.equal(calls, 0)
  assert.equal(await refresh.beforeOpen(listing.items[0]), undefined)
  assert.equal(calls, 1)
})

test('concurrent opens share one request; navigation invalidates late results', async () => {
  const listing = { path: '/work', items: [entry('a'), entry('b')] }
  let calls = 0
  let applied = 0
  const refresh = createDirectoryRefresh(() => listing, async () => {
    calls++
    return listing
  }, () => { applied++ })
  const first = refresh.beforeOpen(listing.items[0])
  const second = refresh.beforeOpen(listing.items[1])
  assert.equal(await first, null)
  assert.equal(await second, listing.items[1])
  assert.equal(calls, 1)
  const late = refresh.beforeOpen(listing.items[0])
  refresh.cancel()
  assert.equal(await late, null)
  assert.equal(applied, 1)
})

test('selection retains order and primary item using fresh metadata', () => {
  const updated = [entry('a', 'new'), entry('b', 'new')]
  const selected = [entry('b'), entry('deleted'), entry('a')]
  assert.deepEqual(restoreSelection(updated, selected, selected[0]), {
    items: [updated[1], updated[0]], primary: updated[1]
  })
})
