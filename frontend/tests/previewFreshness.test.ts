import assert from 'node:assert/strict'
import { test } from 'node:test'
import { checkPreviewOnOpen, createPreviewMonitor, hasPreviewFileChanged, loadedDraft, reconcileSavedDraft, recordPreviewVersion } from '../src/utils/previewFreshness.ts'

test('reopening a read-only tab retries failed reads and replaces the old draft only on success', () => {
  const saved = { mtime: 'old', size: 3 }
  const latest = { mtime: 'new', size: 3 }
  const tab = { path: '/a', fileVersion: saved, externalChanged: false, ...loadedDraft('old') }
  assert.equal(checkPreviewOnOpen(tab, latest), true)
  assert.equal(tab.fileVersion, saved)
  assert.equal(tab.draft, 'old')
  assert.equal(checkPreviewOnOpen(tab, latest), true)
  recordPreviewVersion(tab, latest)
  Object.assign(tab, loadedDraft('new'))
  assert.equal(tab.draft, 'new')
  assert.equal(tab.dirty, false)
  assert.equal(tab.editingEnabled, false)
  assert.equal(checkPreviewOnOpen(tab, latest), false)
  tab.dirty = true
  tab.draft = 'edited'
  assert.equal(checkPreviewOnOpen(tab, saved), false)
  assert.equal(tab.externalChanged, true)
  assert.equal(tab.draft, 'edited')
  assert.deepEqual(tab.fileVersion, latest)
})

test('detects preview changes by mtime or size', () => {
  assert.equal(hasPreviewFileChanged({ mtime: '2026-01-01', size: 10 }, { mtime: '2026-01-02', size: 10 }), true)
  assert.equal(hasPreviewFileChanged({ mtime: '2026-01-01', size: 10 }, { mtime: '2026-01-01', size: 11 }), true)
  assert.equal(hasPreviewFileChanged({ mtime: '2026-01-01', size: 10 }, { mtime: '2026-01-01', size: 10 }), false)
})

test('does not report changed when no comparable file metadata is available', () => {
  assert.equal(hasPreviewFileChanged(null, { mtime: '2026-01-02', size: 10 }), false)
  assert.equal(hasPreviewFileChanged({}, {}), false)
})

test('detects a size change even when the modification timestamp is unchanged', () => {
  assert.equal(hasPreviewFileChanged({ mtime: '2026-01-01', size: 10 }, { mtime: '2026-01-01', size: 11 }), true)
})

test('ten-second checks batch duplicate paths, notify without touching drafts and stop on disposal', async context => {
  context.mock.timers.enable({ apis: ['setInterval'] })
  const old = { mtime: 'old', size: 1 }
  const latest = { mtime: 'new', size: 1 }
  const tab = { path: '/text', fileVersion: old, externalChanged: false, draft: 'edited', dirty: true }
  const copy = { ...tab, dirty: false }
  const image = { path: '/image', fileVersion: old, externalChanged: false }
  const calls: string[][] = []
  const subscribe = createPreviewMonitor(async paths => {
    calls.push(paths)
    return { '/text': latest, '/image': null }
  })
  const stopTabs = subscribe(() => [tab, copy])
  const stopCanvas = subscribe(() => [image])
  context.mock.timers.tick(9999)
  assert.equal(calls.length, 0)
  context.mock.timers.tick(1)
  await Promise.resolve()
  assert.deepEqual(calls, [['/text', '/image']])
  assert.equal(tab.externalChanged, true)
  assert.equal(copy.externalChanged, true)
  assert.equal(copy.dirty, false)
  assert.equal(image.externalChanged, false)
  assert.equal(tab.draft, 'edited')
  assert.equal(tab.fileVersion, old)
  recordPreviewVersion(copy, latest)
  assert.equal(copy.externalChanged, false)
  stopTabs()
  stopCanvas()
  context.mock.timers.tick(10000)
  assert.equal(calls.length, 1)
})

test('slow probes do not overlap or overwrite a subsequent successful reload', async context => {
  context.mock.timers.enable({ apis: ['setInterval'] })
  const old = { mtime: 'old', size: 10 }
  const target = { path: '/a', fileVersion: old, externalChanged: false }
  const pending = Promise.withResolvers<Record<string, typeof old>>()
  let calls = 0
  const subscribe = createPreviewMonitor(() => {
    calls++
    return pending.promise
  })
  const stop = subscribe(() => [target])
  context.mock.timers.tick(20000)
  assert.equal(calls, 1)
  recordPreviewVersion(target, { mtime: 'new', size: 11 })
  pending.resolve({ '/a': { mtime: 'middle', size: 12 } })
  await Promise.resolve()
  assert.equal(target.externalChanged, false)
  stop()
})

test('failed probes preserve update notices and unsaved drafts and retry next tick', async context => {
  context.mock.timers.enable({ apis: ['setInterval'] })
  const tab = { path: '/a', fileVersion: { mtime: 'a', size: 1 }, externalChanged: true, draft: 'unsaved' }
  let calls = 0
  const subscribe = createPreviewMonitor(async () => {
    if (++calls === 1) throw new Error('offline')
    return { '/a': tab.fileVersion }
  })
  const stop = subscribe(() => [tab])
  context.mock.timers.tick(10000)
  await Promise.resolve()
  assert.equal(tab.externalChanged, true)
  assert.equal(tab.draft, 'unsaved')
  context.mock.timers.tick(10000)
  await Promise.resolve()
  assert.equal(tab.externalChanged, false)
  stop()
})


test('a save acknowledgment advances the baseline without discarding a concurrent undo', async () => {
  let draft = 'B'
  const submitted = draft
  const pending = Promise.withResolvers<string>()
  const apply = pending.promise.then(saved => reconcileSavedDraft(draft, submitted, saved))
  draft = 'A' // Undo to the old baseline, so the old dirty flag is now false.
  pending.resolve('B')
  assert.deepEqual(await apply, { draft: 'A', dirty: true })
  assert.deepEqual(reconcileSavedDraft('B\r\n', 'B\r\n', 'B\n'), { draft: 'B\n', dirty: false })
  assert.deepEqual(reconcileSavedDraft('other edit', 'other edit', 'B', true), { draft: 'other edit', dirty: true })
})
