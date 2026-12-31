import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import { createRequire } from 'node:module'
import { test } from 'node:test'
import { runInNewContext } from 'node:vm'
import { withLauncherAuthScope } from '../src/api/apiBase.ts'
import type { StructureBinaryStreamOptions } from '../src/api/structures.ts'
import type { AseFrame, AseFrameChunk, AsePreviewResponse } from '../src/types/structure.ts'
import {
  adaptiveStreamPolicy, estimateServerStreamChunkFrames, estimateTrajectoryRawBytes,
  MIN_SAMPLE_BYTES, PROBE_STALL_MS
} from '../src/viewer/adaptiveStreamPolicy.ts'
import * as cacheHelpers from '../src/viewer/trajectoryCacheBudget.ts'
import * as pbcCellHelpers from '../src/viewer/pbcCell.ts'
import * as displayRuleHelpers from '../src/viewer/displayRules.ts'

const require = createRequire(import.meta.url)
const ts = require('typescript')
const componentSource = readFileSync(new URL('../src/components/MoleculeViewer.vue', import.meta.url), 'utf8')
const apiSource = readFileSync(new URL('../src/api/structures.ts', import.meta.url), 'utf8')
const transpile = (source: string) => ts.transpileModule(source, {
  compilerOptions: { module: ts.ModuleKind.CommonJS, target: ts.ScriptTarget.ES2020 }
}).outputText

class MockApiError extends Error {
  code: string
  status?: number
  constructor(code: string, message: string, status?: number) {
    super(message)
    this.code = code
    this.status = status
  }
}

function loadApi(http: Record<string, unknown> = {}, globals: Record<string, unknown> = {}) {
  const exports: Record<string, any> = {}
  runInNewContext(transpile(apiSource), {
    exports, URLSearchParams, AbortController, DataView, TextDecoder, Uint8Array, Float32Array, Int32Array, Int16Array, performance,
    ...globals,
    require: (name: string) => name === './http'
      ? { ApiError: MockApiError, API_BASE: '', ...http }
      : name === './apiBase' ? { withLauncherAuthScope } : { elementFromNumber: () => 'H' }
  })
  return exports
}
const actualApi = loadApi()

function frame(index: number): AseFrame {
  return { frame_index: index, positions: [[index, 1, 2]], cell: [[1, 0, 0], [0, 1, 0], [0, 0, 1]],
    pbc: [true, true, true], tags: [index], fixed_indices: [], symbols: ['H'], numbers: [1], energy: index, fmax: index / 2 }
}

function preview(transport: 'json' | 'binary-available' = 'binary-available'): AsePreviewResponse {
  return { path: '/same.traj', name: 'same.traj', transport, n_frames: 100, n_atoms: 1,
    is_trajectory: true, topology_stable: true, initial_frame_index: 0, frame: frame(0) }
}

function chunk(index: number): AseFrameChunk {
  return {
    header: { version: 1, dtype: 'float32-le', int_dtype: 'int32-le', start: index, count: 1,
      n_frames_total: 100, n_atoms: 1, topology_stable: true, symbols: ['H'], numbers: [1], pbc: [true, true, true], arrays: {} },
    buffer: new ArrayBuffer(0), dataStart: 0, positions: new Float32Array([index, 1, 2]),
    cells: new Float32Array([1, 0, 0, 0, 1, 0, 0, 0, 1]), tags: new Int32Array([index]),
    energy: new Float32Array([index]), fmax: new Float32Array([index / 2])
  }
}

function deferred<T>() {
  let resolve!: (value: T) => void
  const promise = new Promise<T>(done => { resolve = done })
  return { promise, resolve }
}
const flush = () => new Promise<void>(resolve => setImmediate(resolve))

type Tier = 'raw' | 'qdelta16' | 'weak'
interface MockPolicy {
  preferredTier: (totalRawBytes?: number) => Tier
  recordSample: (bytes: number, elapsedMs: number, options?: { compressed?: boolean; totalRawBytes?: number }) => Tier
}

function viewerHarness(
  budget: cacheHelpers.TrajectoryCacheBudget,
  api: Record<string, any> = {},
  initial = preview(),
  policy: MockPolicy = { preferredTier: () => 'raw', recordSample: () => 'raw' }
) {
  let unmount = () => {}
  const props = { asePreview: initial, active: true, styleMode: 'stick', backgroundColor: '#fff' }
  const vue = {
    ref: (value: unknown) => ({ value }), shallowRef: (value: unknown) => ({ value }),
    reactive: (value: unknown) => value,
    computed: (fn: any) => ({ get value() { return typeof fn === 'function' ? fn() : fn.get() } }),
    defineComponent: (value: unknown) => value, h: () => null, nextTick: () => Promise.resolve(),
    watch: () => {}, watchEffect: () => {}, onMounted: () => {}, onBeforeUnmount: (fn: () => void) => { unmount = fn }
  }
  const script = componentSource.match(/<script setup lang="ts">([\s\S]*?)<\/script>/)![1]
  const timers = new Map<number, { cb: () => void, delay: number }>()
  let nextTimerId = 1
  const context: Record<string, any> = {
    exports: {}, console, AbortController, DOMException, Float32Array, Int32Array, Uint8Array, performance,
    defineProps: () => props, withDefaults: (value: unknown) => value, defineEmits: () => () => {},
    window: {
      setTimeout: (cb: () => void, delay: number) => {
        const id = nextTimerId++
        timers.set(id, { cb, delay })
        return id
      },
      clearTimeout: (id: number) => { timers.delete(id) },
      cancelAnimationFrame: () => {}
    },
    require: (name: string) => {
      if (name === 'vue') return vue
      if (name === '../api/structures') return { ...actualApi, ...api }
      if (name === '../viewer/trajectoryCacheBudget') return { ...cacheHelpers, trajectoryCacheBudget: budget }
      if (name === '../viewer/pbcCell') return pbcCellHelpers
      if (name === '../viewer/displayRules') return displayRuleHelpers
      if (name === '../viewer/adaptiveStreamPolicy') return { adaptiveStreamPolicy: { ...policy, computeSkeletonStride: adaptiveStreamPolicy.computeSkeletonStride }, estimateServerStreamChunkFrames, estimateTrajectoryRawBytes, MIN_SAMPLE_BYTES, PROBE_STALL_MS }
      if (name === '../i18n') return { t: (value: string) => value }
      return {}
    }
  }
  runInNewContext(transpile(`${script}\n;(globalThis as any).viewer = {
    resetAseState, resetStructureSwitchState, renderStructure, setFrame, pauseTrajectoryPreload, preloadTrajectoryFrames, streamBinaryTrajectoryFrames, closeActiveEventSource,
    writeChunkToStore, frameCache, jumpToMetricMinFrame, wrapMode, viewerDisplayOptions,
    dynamicRules, maybePrefetchDynamicDisplay,
    get current() { return currentFrame.value }, get store() { return trajectoryStore },
    get revision() { return cacheRevision.value }, get count() { return cachedFrameCount.value },
    get status() { return cacheStatus.value }, get onDemand() { return isOnDemandTrajectory.value },
    get preloadVersion() { return preloadVersion }, get chart() { return trajectoryMetricsChart.value },
    get globalMetrics() { return globalMetrics.value },
    setContainer(value: any) { container.value = value },
    setRenderer(value: any) { chemsshViewer = value }
  }`), context)
  const flushTimers = () => {
    const callbacks = [...timers.values()]
    timers.clear()
    for (const { cb } of callbacks) cb()
  }
  return { viewer: context.viewer, props, unmount: () => unmount(), flushTimers,
    pendingTimerCount: () => timers.size, timerDelays: () => [...timers.values()].map(({ delay }) => delay) }
}

test('atom wrap defaults to usable cells and resets only on structure switch', () => {
  const { viewer, props } = viewerHarness(new cacheHelpers.TrajectoryCacheBudget(0, 0))
  assert.equal(viewer.viewerDisplayOptions().wrapMode, 'atom')
  viewer.wrapMode.value = 'off'
  viewer.resetAseState({ deferPreload: true })
  assert.equal(viewer.viewerDisplayOptions().wrap, false)
  props.asePreview = preview()
  viewer.resetStructureSwitchState()
  assert.equal(viewer.viewerDisplayOptions().wrapMode, 'atom')
  props.asePreview.frame.cell = [[0, 0, 0], [0, 0, 0], [0, 0, 0]]
  viewer.resetStructureSwitchState()
  assert.equal(viewer.viewerDisplayOptions().wrapMode, 'off')
  props.asePreview.frame.cell = [[10, 0, 0], [0, 10, 0], [0, 0, 10]]
  props.asePreview.frame.pbc = [false, false, false]
  viewer.resetStructureSwitchState()
  assert.equal(viewer.viewerDisplayOptions().wrapMode, 'off')
  props.asePreview.frame.cell = [[10, 0, 0], [9, 1, 0], [0, 0, 0]]
  props.asePreview.frame.pbc = [true, true, false]
  viewer.resetStructureSwitchState()
  assert.equal(viewer.viewerDisplayOptions().wrapMode, 'atom')
})

test('fixed binary without dense reads the unaligned target as compact frame and prefetches bidirectionally', async () => {
  const budget = new cacheHelpers.TrajectoryCacheBudget(0, 0)
  const requests: Array<{ start: number, count: number, signal: AbortSignal }> = []
  const harness = viewerHarness(budget, {
    readStructureFrameChunk: async (_source: unknown, _path: string, start: number, count: number, _format: unknown, _force: boolean, options: { signal: AbortSignal }) => {
      requests.push({ start, count, signal: options.signal })
      return chunk(start)
    }
  })
  harness.props.active = false
  harness.viewer.resetAseState()
  harness.props.active = true
  await harness.viewer.setFrame(47)
  await flush()
  assert.equal(harness.viewer.store, null)
  assert.equal(harness.viewer.onDemand, true)
  assert.equal(harness.viewer.status, 'viewer.onDemandCachedFrames')
  assert.equal(harness.viewer.current.frame_index, 47)
  assert.equal(cacheHelpers.isCompactAseFrame(harness.viewer.current), true)
  assert.equal((harness.viewer.current.positions as Float32Array)[0], 47)
  assert.equal(harness.viewer.frameCache.size, 0)
  assert.equal(budget.totalBytes, 0)
  assert.deepEqual(
    requests.map(({ start, count }) => ({ start, count })),
    [{ start: 47, count: 53 }, { start: 48, count: 52 }, { start: 0, count: 47 }]
  )
  harness.unmount()
})

test('JSON also advances by actual count and prefetches bidirectionally without scanning the whole trajectory', async () => {
  const requests: number[] = []
  const harness = viewerHarness(new cacheHelpers.TrajectoryCacheBudget(0, 0), {
    readStructureFrameJsonChunk: async (_source: unknown, _path: string, start: number) => {
      requests.push(start)
      return { start, count: 1, frames: [frame(start)] }
    }
  }, preview('json'))
  await harness.viewer.setFrame(47)
  await flush()
  assert.deepEqual(requests, [47, 48, 0])
  assert.equal(harness.viewer.current.positions[0][0], 47)
  harness.unmount()
})

test('on-demand trajectory starting at the last frame prefetches the preceding chunk backward', async () => {
  const budget = new cacheHelpers.TrajectoryCacheBudget(100000, 100000)
  const requests: Array<{ start: number, count: number }> = []
  const lastPreview: AsePreviewResponse = {
    ...preview(),
    n_frames: 5000,
    initial_frame_index: 4999,
    frame: frame(4999)
  }
  const harness = viewerHarness(budget, {
    readStructureFrameChunk: async (_source: unknown, _path: string, start: number, count: number) => {
      requests.push({ start, count })
      const positions = new Float32Array(count * 3)
      const cells = new Float32Array(count * 9)
      const tags = new Int32Array(count)
      const energy = new Float32Array(count)
      const fmax = new Float32Array(count)
      for (let i = 0; i < count; i += 1) {
        positions[i * 3] = start + i
        cells[i * 9] = 1
        cells[i * 9 + 4] = 1
        cells[i * 9 + 8] = 1
        tags[i] = start + i
        energy[i] = start + i
        fmax[i] = (start + i) / 2
      }
      return {
        header: {
          version: 1, dtype: 'float32-le', int_dtype: 'int32-le', start, count,
          n_frames_total: 5000, n_atoms: 1, topology_stable: true,
          symbols: ['H'], numbers: [1], pbc: [true, true, true], arrays: {}
        },
        buffer: new ArrayBuffer(0), dataStart: 0, positions, cells, tags, energy, fmax
      }
    }
  }, lastPreview)
  // Dense reservation for 5000 frames of 1 atom (~310KB) exceeds 100KB budget -> on-demand mode.
  harness.viewer.resetAseState()
  await flush()
  assert.equal(harness.viewer.store, null)
  assert.equal(harness.viewer.onDemand, true)
  assert.equal(harness.viewer.status, 'viewer.onDemandCachedFrames')
  assert.deepEqual(requests, [{ start: 4871, count: 128 }])
  assert.equal(harness.viewer.frameCache.has(4998), true)
  assert.equal(harness.viewer.frameCache.has(4871), true)
  // Stepping backward within the 127-frame runway should hit cache with zero extra requests.
  await harness.viewer.setFrame(4998)
  await flush()
  assert.equal(requests.length, 1)
  assert.equal(harness.viewer.current.frame_index, 4998)
  assert.equal(cacheHelpers.isCompactAseFrame(harness.viewer.current), true)
  harness.unmount()
})

test('both neighbors start together and a reverse slider step waits only for the preceding block', async () => {
  const requests: Array<{ start: number, count: number, signal: AbortSignal }> = []
  const forward = deferred<AseFrameChunk>()
  const backward = deferred<AseFrameChunk>()
  const more = deferred<AseFrameChunk>()
  const harness = viewerHarness(new cacheHelpers.TrajectoryCacheBudget(), {
    readStructureFrameChunk: (_source: unknown, _path: string, start: number, count: number, _format: unknown, _force: boolean, options: { signal: AbortSignal }) => {
      requests.push({ start, count, signal: options.signal })
      if (start === 501) return forward.promise
      if (start === 372) return backward.promise
      if (start === 244) return more.promise
      return Promise.resolve(chunk(start))
    }
  }, { ...preview(), topology_stable: false, n_frames: 1000, initial_frame_index: 500, frame: frame(500) })
  harness.viewer.resetAseState()
  await flush()
  assert.deepEqual(requests.map(r => [r.start, r.count]), [[501, 128], [372, 128]])
  const step = harness.viewer.setFrame(499, { preferSingleFrame: true })
  await flush()
  assert.equal(requests.length, 2)
  assert.ok(requests.every(r => !r.signal.aborted))
  backward.resolve(indexedChunk(Array.from({ length: 128 }, (_, i) => 372 + i)))
  await step
  assert.equal(harness.viewer.current.frame_index, 499)
  assert.equal(requests[0].signal.aborted, false)
  for (let i = 498; i >= 372; i--) await harness.viewer.setFrame(i, { preferSingleFrame: true })
  assert.deepEqual(requests.map(r => r.start), [501, 372, 244])
  const crossing = harness.viewer.setFrame(371, { preferSingleFrame: true })
  assert.equal(requests[2].signal.aborted, false)
  more.resolve(indexedChunk(Array.from({ length: 128 }, (_, i) => 244 + i)))
  await crossing
  assert.equal(harness.viewer.current.frame_index, 371)
  assert.equal(requests.length, 3)
  harness.unmount()
  forward.resolve(chunk(501))
  await flush()
})

test('a short response at the far end of a backward request is followed by a near-edge read', async () => {
  const requests: number[][] = []
  const harness = viewerHarness(new cacheHelpers.TrajectoryCacheBudget(), {
    readStructureFrameJsonChunk: async (_source: unknown, _path: string, start: number, count: number) => {
      requests.push([start, count])
      const actual = Math.min(24, count)
      return { start, count: actual, frames: Array.from({ length: actual }, (_, i) => frame(start + i)) }
    }
  }, { ...preview('json'), n_frames: 501, initial_frame_index: 500, frame: frame(500) })
  harness.viewer.resetAseState()
  await flush()
  assert.deepEqual(requests, [[372, 128], [476, 24]])
  assert.ok(harness.viewer.frameCache.has(499))
  for (let i = 499; i >= 476; i--) await harness.viewer.setFrame(i, { preferSingleFrame: true })
  await flush()
  assert.ok(harness.viewer.frameCache.has(475))
  assert.ok(requests.every(([, count]) => count > 1))
  harness.unmount()
})

test('a completed skeleton warms both sides of the latest playhead even if it moved during streaming', async () => {
  const mock = binaryStreamMock()
  const requests: number[][] = []
  const harness = viewerHarness(new cacheHelpers.TrajectoryCacheBudget(), {
    ...mock,
    readStructureFrameChunk: async (_source: unknown, _path: string, start: number, count: number) => {
      requests.push([start, count])
      return indexedChunk(Array.from({ length: count }, (_, i) => start + i))
    }
  }, { ...preview(), n_frames: 1000 }, { preferredTier: () => 'weak', recordSample: () => 'weak' })
  const pending = startBinaryTest(harness)
  mock.streams[0].onChunk(indexedChunk([0, 500, 999]))
  await harness.viewer.setFrame(500)
  assert.deepEqual(requests, [])
  mock.streams[0].done()
  await pending
  harness.flushTimers()
  await flush()
  assert.deepEqual(requests, [[501, 128], [372, 128]])
  assert.equal(harness.viewer.store.availableFrames[499], 1)
  assert.equal(harness.viewer.store.availableFrames[501], 1)
  harness.unmount()
})

test('single-frame reverse misses in a sparse store warm both sides without waiting for scrub debounce', async () => {
  const requests: number[][] = []
  const harness = viewerHarness(new cacheHelpers.TrajectoryCacheBudget(), {
    readStructureFrameChunk: async (_source: unknown, _path: string, start: number, count: number) => {
      requests.push([start, count])
      return indexedChunk(Array.from({ length: count }, (_, i) => start + i))
    }
  }, { ...preview(), n_frames: 1000, initial_frame_index: 500, frame: frame(500) })
  harness.viewer.resetAseState({ deferPreload: true })
  assert.ok(harness.viewer.store)
  await harness.viewer.setFrame(499, { preferSingleFrame: true })
  await flush()
  assert.deepEqual(requests, [[499, 1], [501, 128], [371, 128]])
  assert.equal(harness.viewer.store.availableFrames[498], 1)
  assert.equal(harness.pendingTimerCount(), 0)
  harness.unmount()
})

test('dynamic rules share the batch equally between nearest missing frames on both sides', async () => {
  const batches: number[][] = []
  const harness = viewerHarness(new cacheHelpers.TrajectoryCacheBudget(), {
    evaluateStructureDynamicDisplayBatch: async (_source: unknown, payload: { frame_indices: number[] }) => {
      batches.push([...payload.frame_indices])
      return { frames: [] }
    }
  })
  harness.viewer.dynamicRules.value = [{ enabled: true, type: 'slice', expand_fragments: true }]
  harness.viewer.maybePrefetchDynamicDisplay(50)
  await flush()
  assert.deepEqual(batches[0].sort((a, b) => a - b), [42, 43, 44, 45, 46, 47, 48, 49, 51, 52, 53, 54, 55, 56, 57, 58])
  harness.unmount()
})

test('new foreground aborts old foreground and same-path reset prevents stale cache writes', async () => {
  const requests: Array<{ start: number, signal: AbortSignal, result: ReturnType<typeof deferred<AseFrameChunk>> }> = []
  const harness = viewerHarness(new cacheHelpers.TrajectoryCacheBudget(3000, 3000), {
    readStructureFrameChunk: (_source: unknown, _path: string, start: number, _count: number, _format: unknown, _force: boolean, options: { signal: AbortSignal }) => {
      const result = deferred<AseFrameChunk>()
      requests.push({ start, signal: options.signal, result })
      return result.promise
    }
  })
  const first = harness.viewer.setFrame(47)
  const second = harness.viewer.setFrame(60)
  assert.equal(requests[0].signal.aborted, true)
  requests[0].result.resolve(chunk(47))
  await first
  assert.equal(harness.viewer.current.frame_index, 0)
  harness.props.asePreview = preview()
  harness.props.active = false
  harness.viewer.resetAseState()
  assert.equal(requests[1].signal.aborted, true)
  harness.props.active = true
  requests[1].result.resolve(chunk(60))
  await second
  assert.equal(harness.viewer.current.frame_index, 0)
  assert.equal(harness.viewer.frameCache.has(60), false)
  harness.unmount()
})

test('unmount aborts background neighbor reads and unregisters all bytes', async () => {
  let backgroundSignal: AbortSignal | undefined
  const background = deferred<AseFrameChunk>()
  const budget = new cacheHelpers.TrajectoryCacheBudget(0, 0)
  const harness = viewerHarness(budget, {
    readStructureFrameChunk: async (_source: unknown, _path: string, start: number, _count: number, _format: unknown, _force: boolean, options: { signal: AbortSignal }) => {
      if (start === 47) return chunk(start)
      backgroundSignal = options.signal
      return background.promise
    }
  })
  await harness.viewer.setFrame(47)
  assert.ok(backgroundSignal)
  harness.unmount()
  assert.equal(backgroundSignal.aborted, true)
  background.resolve(chunk(48))
  await flush()
  assert.equal(budget.viewerCount, 0)
  assert.equal(budget.totalBytes, 0)
})

test('dense applies full coordinates and unrelated chunks do not rerender the current frame', async () => {
  const budget = new cacheHelpers.TrajectoryCacheBudget()
  const harness = viewerHarness(budget)
  harness.props.active = false
  harness.viewer.resetAseState()
  harness.props.active = true
  assert.ok(harness.viewer.store)
  const rendered: number[] = []
  harness.viewer.setRenderer({ setFrame: (index: number) => rendered.push(index), dispose: () => {} })
  harness.viewer.writeChunkToStore(chunk(47))
  assert.deepEqual(rendered, [])
  await harness.viewer.setFrame(47)
  assert.equal(cacheHelpers.isCompactAseFrame(harness.viewer.current), true)
  assert.equal((harness.viewer.current.positions as Float32Array).buffer, harness.viewer.store.positions.buffer)
  assert.equal((harness.viewer.current.positions as Float32Array)[0], 47)
  assert.equal((harness.viewer.current.tags as Int32Array)[0], 47)
  assert.equal(harness.viewer.current.energy, 47)
  assert.deepEqual(rendered, [47])
  harness.viewer.writeChunkToStore(chunk(48))
  assert.deepEqual(rendered, [47])
  harness.unmount()
  assert.equal(budget.totalBytes, 0)
})

function indexedChunk(indices: number[], { bytes = 0, compressed = false } = {}): AseFrameChunk {
  return {
    ...chunk(indices[0]),
    header: { ...chunk(indices[0]).header, count: indices.length,
      positions_encoding: compressed ? 'qdelta16-split-v1' : undefined },
    buffer: new ArrayBuffer(bytes),
    frameIndices: Int32Array.from(indices),
    positions: Float32Array.from(indices.flatMap(index => [index, 1, 2])),
    cells: Float32Array.from(indices.flatMap(index => [index, 0, 0, 0, 1, 0, 0, 0, 1])),
    tags: Int32Array.from(indices),
    fixedMask: Uint8Array.from(indices, () => 1),
    energy: Float32Array.from(indices, index => -index),
    fmax: Float32Array.from(indices, index => index / 2)
  }
}

function binaryStreamMock() {
  const streams: Array<{
    options: StructureBinaryStreamOptions
    onChunk: (chunk: AseFrameChunk) => void
    done: () => void
    closes: number
  }> = []
  const streamStructureFramesBinary = (
    _source: unknown, _path: string, onChunk: (chunk: AseFrameChunk) => void, done: () => void,
    _error: unknown, _format: unknown, _force: unknown, _size: number, options: StructureBinaryStreamOptions
  ) => {
    const stream = { options, onChunk, done, closes: 0 }
    streams.push(stream)
    return { close: () => { stream.closes += 1 } }
  }
  return { streams, streamStructureFramesBinary }
}

function startBinaryTest(harness: ReturnType<typeof viewerHarness>) {
  harness.props.active = false
  harness.viewer.resetAseState()
  harness.props.active = true
  return harness.viewer.streamBinaryTrajectoryFrames(harness.viewer.preloadVersion, harness.props.asePreview)
}

test('dense sparse chunks write exact slots, ignore duplicate availability, and do not reapply the current frame', async () => {
  const mock = binaryStreamMock()
  const harness = viewerHarness(new cacheHelpers.TrajectoryCacheBudget(), mock)
  const pending = startBinaryTest(harness)
  const applied: number[] = []
  harness.viewer.setRenderer({ setFrame: (index: number) => applied.push(index), dispose: () => {} })
  const initial = harness.viewer.current
  mock.streams[0].onChunk(indexedChunk([0, 47, 13, 47]))
  const store = harness.viewer.store
  assert.equal(harness.viewer.current, initial)
  assert.equal(harness.viewer.count, 3)
  assert.deepEqual(Array.from(store.availableFrames as Uint8Array).flatMap((available, index) => available ? [index] : []), [0, 13, 47])
  assert.deepEqual(applied, [])
  for (const index of [13, 47]) {
    assert.equal(store.positions[index * 3], index)
    assert.equal(store.cells[index * 9], index)
    assert.equal(store.tags[index], index)
    assert.equal(store.fixedMask[index], 1)
    assert.equal(store.energy[index], -index)
    assert.equal(store.fmax[index], index / 2)
  }
  assert.equal(store.positions[3], 0)
  assert.ok(Number.isNaN(store.energy[1]))
  await harness.viewer.setFrame(13)
  assert.equal(harness.viewer.current.positions[0], 13)
  assert.deepEqual(applied, [13])
  mock.streams[0].done()
  await pending
  harness.unmount()
})

test('dense streaming retains in-range frames when the response exceeds the preview capacity', async () => {
  const mock = binaryStreamMock()
  const harness = viewerHarness(new cacheHelpers.TrajectoryCacheBudget(), mock)
  const pending = startBinaryTest(harness)
  const [stream] = mock.streams
  stream.onChunk({ ...indexedChunk([97, 98, 99, 100, 101]), frameIndices: undefined })
  stream.onChunk({ ...indexedChunk([102, 103]), frameIndices: undefined })
  stream.onChunk(indexedChunk([25, 104]))
  const store = harness.viewer.store
  assert.equal(harness.viewer.count, 5)
  assert.deepEqual(Array.from(store.availableFrames).flatMap((available, index) => available ? [index] : []), [0, 25, 97, 98, 99])
  assert.equal(store.positions[99 * 3], 99)
  assert.equal(store.cells[99 * 9], 99)
  assert.equal(store.tags[99], 99)
  assert.equal(store.fixedMask[99], 1)
  assert.equal(store.energy[99], -99)
  assert.equal(store.fmax[99], 49.5)
  stream.done()
  await pending
  harness.unmount()
})

test('slow raw probe switches once to qdelta16, resumes at the first missing frame, and samples compressed completion', async () => {
  const mock = binaryStreamMock()
  const samples: Array<{ bytes: number; elapsedMs: number; compressed?: boolean }> = []
  const harness = viewerHarness(new cacheHelpers.TrajectoryCacheBudget(), mock, { ...preview(), n_frames: 1024 }, {
    preferredTier: () => 'raw',
    recordSample: (bytes, elapsedMs, options) => { samples.push({ bytes, elapsedMs, compressed: options?.compressed }); return 'qdelta16' }
  })
  const pending = startBinaryTest(harness)
  const [raw] = mock.streams
  assert.equal(raw.options.codec, 'raw')
  assert.deepEqual(harness.timerDelays(), [PROBE_STALL_MS])
  raw.options.onWireChunk?.({ bytes: MIN_SAMPLE_BYTES / 2, elapsedMs: 100 })
  raw.onChunk(indexedChunk([0, 1, 2], { bytes: MIN_SAMPLE_BYTES / 2 }))
  assert.equal(harness.pendingTimerCount(), 0)
  assert.equal(mock.streams.length, 1)
  raw.options.onWireChunk?.({ bytes: MIN_SAMPLE_BYTES, elapsedMs: 650 })
  raw.onChunk(indexedChunk([3, 4, 17], { bytes: MIN_SAMPLE_BYTES }))
  const compressed = mock.streams[1]
  assert.equal(raw.closes, 1)
  assert.equal(compressed.options.codec, 'qdelta16')
  assert.equal(compressed.options.start, 5)
  assert.equal(compressed.options.stride, undefined)
  assert.equal(harness.pendingTimerCount(), 0)
  raw.onChunk(chunk(6))
  raw.done()
  assert.equal(harness.viewer.store.availableFrames[6], 0)
  compressed.options.onWireChunk?.({ bytes: 100, elapsedMs: 50 })
  compressed.onChunk(indexedChunk([5, 6], { compressed: true }))
  compressed.done()
  await pending
  assert.equal(compressed.closes, 1)
  assert.equal(harness.viewer.count, 8)
  assert.deepEqual(samples[0], { bytes: MIN_SAMPLE_BYTES, elapsedMs: 650, compressed: undefined })
  assert.equal(samples[1].bytes, 24)
  assert.equal(samples[1].compressed, true)
  harness.unmount()
})

test('remembered qdelta16 starts compressed with no raw probe and counts raw-encoded positions too', async () => {
  const mock = binaryStreamMock()
  const samples: Array<{ bytes: number; compressed?: boolean }> = []
  const harness = viewerHarness(new cacheHelpers.TrajectoryCacheBudget(), mock, { ...preview(), n_frames: 1024 }, {
    preferredTier: () => 'qdelta16',
    recordSample: (bytes, _elapsedMs, options) => { samples.push({ bytes, compressed: options?.compressed }); return 'raw' }
  })
  const pending = startBinaryTest(harness)
  const [compressed] = mock.streams
  assert.equal(compressed.options.codec, 'qdelta16')
  assert.equal(harness.pendingTimerCount(), 0)
  compressed.options.onWireChunk?.({ bytes: 100, elapsedMs: 50 })
  compressed.onChunk(indexedChunk([1], { compressed: true }))
  compressed.onChunk(chunk(2))
  assert.deepEqual(samples, [])
  compressed.done()
  await pending
  assert.deepEqual(samples, [{ bytes: 24, compressed: true }])
  assert.equal(mock.streams.length, 1)
  assert.equal(compressed.closes, 1)
  harness.unmount()
})

test('fast raw retains its connection and small raw never switches even if it measures a weak link', async () => {
  for (const n_frames of [100, 1024]) {
    const mock = binaryStreamMock()
    let samples = 0
    const harness = viewerHarness(new cacheHelpers.TrajectoryCacheBudget(), mock, { ...preview(), n_frames }, {
      preferredTier: () => 'raw',
      recordSample: () => { samples += 1; return n_frames === 100 ? 'weak' : 'raw' }
    })
    const pending = startBinaryTest(harness)
    const [raw] = mock.streams
    assert.deepEqual(harness.timerDelays(), n_frames === 100 ? [] : [PROBE_STALL_MS])
    for (let index = 1; index < 3; index += 1) {
      raw.options.onWireChunk?.({ bytes: MIN_SAMPLE_BYTES, elapsedMs: index * 3 })
      raw.onChunk(indexedChunk([index], { bytes: MIN_SAMPLE_BYTES }))
    }
    assert.equal(samples, 1)
    assert.equal(mock.streams.length, 1)
    assert.equal(raw.closes, 0)
    assert.equal(harness.pendingTimerCount(), 0)
    raw.done()
    await pending
    assert.equal(raw.closes, 1)
    assert.equal(harness.viewer.count, 3)
    harness.unmount()
  }
})

test('weak policy decision or stalled chunk zero uses one sparse skeleton and leaves gaps on demand', async () => {
  for (const method of ['probe', 'watchdog', 'remembered']) {
    const mock = binaryStreamMock()
    const reads: Array<{ start: number; count: number }> = []
    const initial = { ...preview(), n_frames: 1024 }
    const harness = viewerHarness(new cacheHelpers.TrajectoryCacheBudget(), {
      ...mock,
      readStructureFrameChunk: async (_source: unknown, _path: string, start: number, count: number) => {
        reads.push({ start, count })
        return chunk(start)
      }
    }, initial, {
      preferredTier: () => method === 'remembered' ? 'weak' : 'raw',
      recordSample: () => 'weak'
    })
    const pending = startBinaryTest(harness)
    if (method !== 'remembered') {
      const [raw] = mock.streams
      assert.equal(raw.options.codec, 'raw')
      if (method === 'probe') {
        raw.options.onWireChunk?.({ bytes: MIN_SAMPLE_BYTES, elapsedMs: 850 })
        raw.onChunk(indexedChunk([0], { bytes: MIN_SAMPLE_BYTES }))
      } else {
        assert.deepEqual(harness.timerDelays(), [PROBE_STALL_MS])
        harness.flushTimers()
      }
      assert.equal(raw.closes, 1)
    }
    const skeleton = mock.streams.at(-1)!
    const stride = adaptiveStreamPolicy.computeSkeletonStride(initial.n_frames)
    assert.equal(skeleton.options.codec, 'qdelta16')
    assert.equal(skeleton.options.stride, stride)
    assert.equal(harness.pendingTimerCount(), 0)
    skeleton.onChunk(indexedChunk([0, stride, 2 * stride, initial.n_frames - 1], { compressed: true }))
    skeleton.done()
    await pending
    assert.equal(skeleton.closes, 1)
    assert.equal(harness.viewer.onDemand, true)
    assert.equal(harness.viewer.count, 4)
    assert.equal(harness.viewer.store.availableFrames[1], 0)
    assert.deepEqual(reads, [])
    await harness.viewer.setFrame(1, { preferSingleFrame: true })
    // A one-frame step (unlike a distant scrub) starts warming the next gap immediately.
    assert.deepEqual(reads, [{ start: 1, count: 1 }, { start: 2, count: 128 }])
    assert.equal(harness.viewer.current.frame_index, 1)
    await harness.viewer.preloadTrajectoryFrames(harness.viewer.preloadVersion)
    assert.equal(mock.streams.length, method === 'remembered' ? 1 : 2)
    harness.unmount()
  }
})

test('watchdog samples partial wire throughput and switches to full qdelta16 instead of weak when link is viable', async () => {
  const mock = binaryStreamMock()
  const preferredArgs: Array<number | undefined> = []
  const samples: Array<{ bytes: number; elapsedMs: number; totalRawBytes?: number }> = []
  const initial = { ...preview(), n_frames: 1000 }
  const expectedTotalRawBytes = 1000 * initial.n_atoms * 12
  const harness = viewerHarness(new cacheHelpers.TrajectoryCacheBudget(), mock, initial, {
    preferredTier: (totalRawBytes) => { preferredArgs.push(totalRawBytes); return 'raw' },
    recordSample: (bytes, elapsedMs, options) => {
      samples.push({ bytes, elapsedMs, totalRawBytes: options?.totalRawBytes })
      return 'qdelta16'
    }
  })
  const pending = startBinaryTest(harness)
  const [raw] = mock.streams
  assert.deepEqual(preferredArgs, [expectedTotalRawBytes])
  assert.deepEqual(harness.timerDelays(), [PROBE_STALL_MS])
  // Simulate a large chunk zero still in flight at 900ms with 2 MiB already received on the wire.
  raw.options.onWireChunk?.({ bytes: 1024 * 1024, elapsedMs: 420 })
  raw.options.onWireChunk?.({ bytes: 1024 * 1024, elapsedMs: 850 })
  harness.flushTimers()
  assert.equal(raw.closes, 1)
  assert.deepEqual(samples, [{ bytes: 2 * 1024 * 1024, elapsedMs: 850, totalRawBytes: expectedTotalRawBytes }])
  const compressed = mock.streams[1]
  assert.equal(compressed.options.codec, 'qdelta16')
  assert.equal(compressed.options.stride, undefined)
  assert.equal(compressed.options.start, 1)
  assert.equal(harness.viewer.onDemand, false)
  compressed.onChunk(indexedChunk([1, 2], { compressed: true }))
  compressed.done()
  await pending
  assert.equal(compressed.closes, 1)
  assert.equal(harness.viewer.onDemand, false)
  assert.equal(harness.viewer.count, 3)
  harness.unmount()
})

test('watchdog keeps raw connection when wire throughput sample classifies as raw, and falls back to weak below MIN_SAMPLE_BYTES', async () => {
  // Case 1: >= MIN_SAMPLE_BYTES received and policy classifies as raw -> keep raw stream open.
  {
    const mock = binaryStreamMock()
    const initial = { ...preview(), n_frames: 1000 }
    const harness = viewerHarness(new cacheHelpers.TrajectoryCacheBudget(), mock, initial, {
      preferredTier: () => 'raw',
      recordSample: () => 'raw'
    })
    const pending = startBinaryTest(harness)
    const [raw] = mock.streams
    raw.options.onWireChunk?.({ bytes: MIN_SAMPLE_BYTES, elapsedMs: 2 })
    harness.flushTimers()
    assert.equal(mock.streams.length, 1)
    assert.equal(raw.closes, 0)
    assert.equal(harness.viewer.onDemand, false)
    raw.onChunk(indexedChunk([1], { bytes: MIN_SAMPLE_BYTES }))
    raw.done()
    await pending
    assert.equal(raw.closes, 1)
    harness.unmount()
  }

  // Case 2: < MIN_SAMPLE_BYTES received before watchdog fires -> fallback to weak skeleton.
  {
    const mock = binaryStreamMock()
    let sampleCalls = 0
    const initial = { ...preview(), n_frames: 1000 }
    const harness = viewerHarness(new cacheHelpers.TrajectoryCacheBudget(), mock, initial, {
      preferredTier: () => 'raw',
      recordSample: () => { sampleCalls += 1; return 'qdelta16' }
    })
    const pending = startBinaryTest(harness)
    const [raw] = mock.streams
    raw.options.onWireChunk?.({ bytes: MIN_SAMPLE_BYTES - 1, elapsedMs: 850 })
    harness.flushTimers()
    assert.equal(sampleCalls, 0)
    assert.equal(raw.closes, 1)
    const skeleton = mock.streams[1]
    assert.equal(skeleton.options.codec, 'qdelta16')
    assert.ok((skeleton.options.stride ?? 0) > 1)
    assert.equal(harness.viewer.onDemand, true)
    skeleton.done()
    await pending
    harness.unmount()
  }
})

test('high-atom-count trajectory with <=256 frames still enables watchdog and switches when backend splits by byte budget', async () => {
  // 200 frames x 2592 atoms -> backend stream_binary_chunk_count is 178 < 200 (multi-chunk).
  const mock = binaryStreamMock()
  const atoms = 2592
  const positions = Array.from({ length: atoms }, () => [0, 0, 0])
  const numbers = Array.from({ length: atoms }, () => 1)
  const symbols = Array.from({ length: atoms }, () => 'H')
  const bigFrame: AseFrame = {
    frame_index: 0, positions, cell: [[1, 0, 0], [0, 1, 0], [0, 0, 1]],
    pbc: [true, true, true], tags: [], fixed_indices: [], symbols, numbers, energy: 0, fmax: 0
  }
  const initial: AsePreviewResponse = { ...preview(), n_frames: 200, n_atoms: atoms, frame: bigFrame }
  const harness = viewerHarness(new cacheHelpers.TrajectoryCacheBudget(), mock, initial, {
    preferredTier: () => 'raw',
    recordSample: () => 'qdelta16'
  })
  const pending = startBinaryTest(harness)
  const [raw] = mock.streams
  assert.deepEqual(harness.timerDelays(), [PROBE_STALL_MS])
  raw.options.onWireChunk?.({ bytes: MIN_SAMPLE_BYTES, elapsedMs: 400 })
  harness.flushTimers()
  assert.equal(raw.closes, 1)
  const compressed = mock.streams[1]
  assert.equal(compressed.options.codec, 'qdelta16')
  assert.equal(compressed.options.stride, undefined)
  assert.equal(harness.viewer.onDemand, false)
  compressed.done()
  await pending
  harness.unmount()
})

test('SSE done, error, explicit close, reset and unmount all settle without polling', async () => {
  for (const reason of ['done', 'error', 'close', 'reset', 'unmount']) {
    let starts = 0
    let callbacks: { done: () => void, error: () => void } | undefined
    let closes = 0
    const harness = viewerHarness(new cacheHelpers.TrajectoryCacheBudget(), {
      streamStructureFramesBinary: (_source: unknown, _path: string, _chunk: unknown, done: () => void, error: () => void) => {
        starts += 1
        callbacks = { done, error }
        return { close: () => { closes += 1 } }
      }
    })
    harness.props.active = false
    harness.viewer.resetAseState()
    harness.props.active = true
    const pending = harness.viewer.streamBinaryTrajectoryFrames(harness.viewer.preloadVersion, harness.props.asePreview)
    assert.ok(callbacks)
    assert.equal(harness.pendingTimerCount(), 0)
    if (reason === 'done') callbacks.done()
    else if (reason === 'error') callbacks.error()
    else if (reason === 'reset') { harness.props.active = false; harness.viewer.resetAseState() }
    else if (reason === 'unmount') harness.unmount()
    else harness.viewer.closeActiveEventSource()
    await pending
    callbacks.done()
    assert.equal(closes, 1)
    assert.equal(starts, 1)
    assert.equal(harness.pendingTimerCount(), 0)
    if (reason !== 'unmount') harness.unmount()
  }
})

test('single, JSON and binary API wrappers forward optional AbortSignal', async () => {
  const signals: AbortSignal[] = []
  const api = loadApi({
    request: async (_url: string, options: { signal: AbortSignal }) => { signals.push(options.signal); return frame(0) },
    authHeaders: () => ({}), API_BASE: '',
    fetchWithAuthRetry: async (_url: string, options: { signal: AbortSignal }) => {
      signals.push(options.signal)
      throw new DOMException('Cancelled', 'AbortError')
    }
  })
  const signal = new AbortController().signal
  await api.readStructureFrame(null, '/test', 0, null, false, { signal })
  await api.readStructureFrameJsonChunk(null, '/test', 0, 32, null, false, { signal })
  await assert.rejects(api.readStructureFrameChunk(null, '/test', 0, 32, null, false, { signal }))
  await api.readAseFrame('/test', 0, null, false, { signal })
  await api.readAseFrameJsonChunk('/test', 0, 32, null, false, { signal })
  await assert.rejects(api.readAseFrameChunk('/test', 0, 32, null, false, { signal }))
  await api.readStructureMetrics(null, '/test', 'flashtraj', false, 256, { signal })
  await api.readAseMetrics('/test', 'flashtraj', false, 256, { signal })
  assert.equal(signals.length, 8)
  assert.ok(signals.every(value => value === signal))
})

test('scrubbing in on-demand mode requests a single frame first and defers neighbor prefetch until settled', async () => {
  const budget = new cacheHelpers.TrajectoryCacheBudget(0, 0)
  const requests: Array<{ start: number, count: number }> = []
  const harness = viewerHarness(budget, {
    readStructureFrameChunk: async (_source: unknown, _path: string, start: number, count: number) => {
      requests.push({ start, count })
      return chunk(start)
    }
  })
  harness.props.active = false
  harness.viewer.resetAseState()
  harness.props.active = true
  await harness.viewer.setFrame(47, { preferSingleFrame: true })
  await flush()
  // Only the lightweight single-frame fetch ran before the debounce timer settles.
  assert.deepEqual(requests, [{ start: 47, count: 1 }])
  assert.equal(harness.viewer.current.frame_index, 47)
  assert.equal(harness.pendingTimerCount(), 1)
  // Once settled, bidirectional neighbor warm-up triggers automatically.
  harness.flushTimers()
  await flush()
  assert.deepEqual(requests, [
    { start: 47, count: 1 },
    { start: 48, count: 52 },
    { start: 0, count: 47 }
  ])
  harness.unmount()
})

test('stepping through cached frames near the boundary keeps the in-flight forward prefetch alive', async () => {
  const budget = new cacheHelpers.TrajectoryCacheBudget(200000, 200000)
  const makeChunk = (start: number, count: number): AseFrameChunk => {
    const positions = new Float32Array(count * 3)
    const cells = new Float32Array(count * 9)
    const tags = new Int32Array(count)
    const energy = new Float32Array(count)
    const fmax = new Float32Array(count)
    for (let i = 0; i < count; i += 1) {
      positions[i * 3] = start + i
      cells[i * 9] = 1
      cells[i * 9 + 4] = 1
      cells[i * 9 + 8] = 1
      tags[i] = start + i
      energy[i] = start + i
      fmax[i] = (start + i) / 2
    }
    return {
      header: {
        version: 1, dtype: 'float32-le', int_dtype: 'int32-le', start, count,
        n_frames_total: 1000, n_atoms: 1, topology_stable: true,
        symbols: ['H'], numbers: [1], pbc: [true, true, true], arrays: {}
      },
      buffer: new ArrayBuffer(0), dataStart: 0, positions, cells, tags, energy, fmax
    }
  }
  const bigPreview: AsePreviewResponse = {
    ...preview(),
    n_frames: 1000,
    initial_frame_index: 0,
    topology_stable: false,
    frame: frame(0)
  }
  const pendingNext = deferred<AseFrameChunk>()
  const requests: Array<{ start: number, count: number, signal: AbortSignal }> = []
  const harness = viewerHarness(budget, {
    readStructureFrameChunk: async (_source: unknown, _path: string, start: number, count: number, _format: unknown, _force: boolean, options: { signal: AbortSignal }) => {
      requests.push({ start, count, signal: options.signal })
      if (start === 129) return pendingNext.promise
      return makeChunk(start, count)
    }
  }, bigPreview)
  harness.viewer.resetAseState()
  await flush()
  // Opening frame 0 prefetches [1..128] (128 frames forward).
  assert.deepEqual(requests.map(({ start, count }) => ({ start, count })), [{ start: 1, count: 128 }])
  // Step to frame 65: forward runway is 63 (< lowWatermark 64), triggering prefetch [129..256].
  await harness.viewer.setFrame(65)
  await flush()
  assert.deepEqual(requests.map(({ start, count }) => ({ start, count })), [
    { start: 1, count: 128 },
    { start: 129, count: 128 }
  ])
  const prefetchSignal = requests[1].signal
  // Stepping forward through cached frames 66..68 must NOT abort or duplicate the in-flight prefetch.
  await harness.viewer.setFrame(66)
  await harness.viewer.setFrame(67)
  await harness.viewer.setFrame(68)
  await flush()
  assert.equal(prefetchSignal.aborted, false)
  assert.equal(requests.length, 2)
  // Once the prefetch resolves, frame 129 is already cached for zero-latency stepping.
  pendingNext.resolve(makeChunk(129, 128))
  await flush()
  assert.equal(harness.viewer.frameCache.has(129), true)
  assert.equal(harness.viewer.frameCache.has(256), true)
  await harness.viewer.setFrame(129)
  await flush()
  assert.equal(harness.viewer.current.frame_index, 129)
  assert.equal(requests.length, 2)
  harness.unmount()
})

test('global metrics drive full-trajectory chart in on-demand mode and jumpToMetricMinFrame uses count=1', async () => {
  const budget = new cacheHelpers.TrajectoryCacheBudget(0, 0)
  const chunkRequests: Array<{ start: number, count: number }> = []
  let metricsRequested = 0
  const ftrajPreview: AsePreviewResponse = {
    ...preview(),
    path: '/md.ftraj',
    name: 'md.ftraj',
    format: 'flashtraj',
    n_frames: 10000,
    initial_frame_index: 9999,
    has_global_metrics: true,
    preferred_chunk_frames: 64,
    frame: frame(9999)
  }
  const harness = viewerHarness(budget, {
    readStructureMetrics: async () => {
      metricsRequested += 1
      return {
        path: '/md.ftraj',
        format: 'flashtraj',
        n_frames: 10000,
        available: true,
        sampled: true,
        energy: {
          indices: [0, 3210, 6000, 9999],
          values: [-10.0, -25.5, -18.0, -12.0],
          min_frame: 3210,
          min_value: -25.5,
          max_frame: 0,
          max_value: -10.0
        },
        fmax: null
      }
    },
    readStructureFrameChunk: async (_source: unknown, _path: string, start: number, count: number) => {
      chunkRequests.push({ start, count })
      return chunk(start)
    }
  }, ftrajPreview)
  harness.viewer.resetAseState()
  await flush()
  assert.equal(metricsRequested, 1)
  assert.equal(harness.viewer.status, 'viewer.onDemandCachedFramesWithMetrics')
  assert.equal(harness.viewer.chart?.isGlobal, true)
  assert.equal(harness.viewer.chart?.sampled, true)
  assert.equal(harness.viewer.chart?.curves[0].min.index, 3210)
  assert.notEqual(harness.viewer.chart?.currentX, null)
  // Clicking min frame badge jumps immediately with count=1.
  chunkRequests.length = 0
  harness.viewer.jumpToMetricMinFrame(3210)
  await flush()
  assert.deepEqual(chunkRequests, [{ start: 3210, count: 1 }])
  assert.equal(harness.viewer.current.frame_index, 3210)
  harness.unmount()
})

test('mid-trajectory variable-atoms-v1 chunk gracefully downgrades dense store to on-demand LRU', async () => {
  const budget = new cacheHelpers.TrajectoryCacheBudget()
  let onChunkCb: ((c: AseFrameChunk) => void) | undefined
  let closes = 0
  const harness = viewerHarness(budget, {
    streamStructureFramesBinary: (_source: unknown, _path: string, onChunk: (c: AseFrameChunk) => void, _done: () => void, _err: () => void) => {
      onChunkCb = onChunk
      return { close: () => { closes += 1 } }
    }
  })
  harness.props.active = false
  harness.viewer.resetAseState()
  harness.props.active = true
  assert.ok(harness.viewer.store)
  assert.ok(budget.totalBytes > 0)
  const pending = harness.viewer.streamBinaryTrajectoryFrames(harness.viewer.preloadVersion, harness.props.asePreview)
  assert.ok(onChunkCb)
  const variableChunk: AseFrameChunk = {
    header: {
      version: 1, dtype: 'float32-le', int_dtype: 'int32-le', start: 1, count: 1,
      n_frames_total: 100, n_atoms: 0, topology_stable: false, frame_encoding: 'variable-atoms-v1',
      symbols: [], numbers: [], pbc: [false, false, false], arrays: {}
    },
    buffer: new ArrayBuffer(0), dataStart: 0,
    positions: new Float32Array([1, 2, 3, 4, 5, 6]),
    cells: new Float32Array(9),
    frameAtomCounts: new Int32Array([2]),
    frameIndices: new Int32Array([17]),
    numbers: new Int32Array([1, 8]),
    pbc: new Uint8Array([0, 0, 0]),
    energy: new Float32Array([-5.0]),
    fmax: new Float32Array([0.1])
  }
  onChunkCb(variableChunk)
  await pending
  assert.equal(closes, 1)
  assert.equal(harness.viewer.store, null)
  assert.equal(harness.viewer.onDemand, true)
  assert.equal(harness.viewer.frameCache.denseBytes, 0)
  assert.equal(harness.viewer.frameCache.has(1), false)
  assert.equal(harness.viewer.frameCache.has(17), true)
  harness.unmount()
  assert.equal(budget.totalBytes, 0)
})

test('CWS1 binary stream parser handles arbitrary byte fragmentation, DONE and ERROR records', () => {
  const chunks: number[][] = []
  let doneFrames = -1
  let errorMsg = ''
  const parser = actualApi.createCws1StreamParser({
    onChunk: (buf: ArrayBuffer) => chunks.push(Array.from(new Uint8Array(buf))),
    onDone: (n: number) => { doneFrames = n },
    onError: (err: Error) => { errorMsg = err.message }
  })

  const makeRec = (type: number, bytes: Uint8Array) => {
    const out = new Uint8Array(5 + bytes.length)
    out[0] = type
    new DataView(out.buffer).setUint32(1, bytes.length, true)
    out.set(bytes, 5)
    return out
  }

  const magic = new Uint8Array([0x43, 0x57, 0x53, 0x31]) // CWS1
  const rec1 = makeRec(1, new Uint8Array([10, 20, 30, 40]))
  const rec2 = makeRec(1, new Uint8Array([50, 60]))
  const doneBytes = new TextEncoder().encode(JSON.stringify({ n_frames: 42 }))
  const recDone = makeRec(2, doneBytes)
  const full = new Uint8Array(magic.length + rec1.length + rec2.length + recDone.length)
  let off = 0
  for (const part of [magic, rec1, rec2, recDone]) {
    full.set(part, off)
    off += part.length
  }

  // Feed 1 byte at a time to stress state transitions.
  for (let i = 0; i < full.length; i += 1) {
    parser.push(full.subarray(i, i + 1))
  }
  assert.equal(parser.finished, true)
  assert.deepEqual(chunks, [[10, 20, 30, 40], [50, 60]])
  assert.equal(doneFrames, 42)
  assert.equal(errorMsg, '')

  // Error record propagation.
  let gotErr = ''
  const errParser = actualApi.createCws1StreamParser({
    onChunk: () => {},
    onDone: () => {},
    onError: (err: Error) => { gotErr = err.message }
  })
  const errRec = makeRec(3, new TextEncoder().encode(JSON.stringify({ code: 'CHUNK_FAILED', message: 'boom' })))
  errParser.push(magic)
  errParser.push(errRec)
  assert.equal(errParser.finished, true)
  assert.equal(gotErr, 'boom')
})

test('dense TrajectoryStore lazily omits tags and fixedMask when initial frame has none', () => {
  const budget = new cacheHelpers.TrajectoryCacheBudget()
  const harness = viewerHarness(budget)
  harness.props.active = false
  harness.viewer.resetAseState()
  assert.ok(harness.viewer.store)
  // frame(0) has tags=[0] and fixed_indices=[] -> neither array allocated up front.
  assert.equal(harness.viewer.store.tags, undefined)
  assert.equal(harness.viewer.store.fixedMask, undefined)
  // Writing a chunk that carries non-empty tags lazily allocates store.tags.
  harness.viewer.writeChunkToStore(chunk(47))
  assert.ok(harness.viewer.store.tags instanceof Int32Array)
  assert.equal(harness.viewer.store.tags[47], 47)
  assert.equal(harness.viewer.store.fixedMask, undefined)
  harness.unmount()
})

test('streamStructureFramesBinary falls back to SSE when frames.bin-stream returns 404', async () => {
  const openedUrls: string[] = []
  let closed = 0
  let sseListeners: Record<string, (ev: any) => void> = {}
  class FakeEventSource {
    onerror: (() => void) | null = null
    constructor(url: string) {
      openedUrls.push(url)
    }
    addEventListener(name: string, fn: (ev: any) => void) {
      sseListeners[name] = fn
    }
    close() {
      closed += 1
    }
  }
  const api = loadApi(
    {
      authHeaders: (extra: Record<string, string>) => extra,
      applyAuthQuery: () => {},
      getAuthToken: () => null,
      fetchWithAuthRetry: async () => ({ status: 404, ok: false, body: null })
    },
    { EventSource: FakeEventSource }
  )
  let doneFrames = -1
  const handle = api.streamStructureFramesBinary(
    { id: 'custom', parser: 'ase', apiBase: '/api/plugins/foo/api/structures' },
    '/a.traj',
    () => {},
    (n: number) => { doneFrames = n },
    (err: Error) => { throw err }
  )
  await flush()
  assert.equal(openedUrls.length, 1)
  assert.match(openedUrls[0], /\/api\/plugins\/foo\/api\/structures\/frames\.stream\?/)
  assert.match(openedUrls[0], /chunk=32/)
  sseListeners.done({ data: JSON.stringify({ n_frames: 7 }) })
  assert.equal(doneFrames, 7)
  assert.equal(closed, 1)
  handle.close()
})

test('SSE fallback carries the same adaptive request options as the binary stream', async () => {
  const openedUrls: string[] = []
  const measured: Array<{ bytes: number; elapsedMs: number }> = []
  let chunkListener: ((event: { data: string }) => void) | undefined
  class FakeEventSource {
    constructor(url: string) { openedUrls.push(url) }
    addEventListener(name: string, listener: (event: { data: string }) => void) {
      if (name === 'chunk') chunkListener = listener
    }
    close() {}
  }
  const api = loadApi({
    authHeaders: (extra: Record<string, string>) => extra,
    applyAuthQuery: () => {},
    fetchWithAuthRetry: async (url: string) => {
      openedUrls.push(url)
      return new Response(null, { status: 405 })
    }
  }, { EventSource: FakeEventSource, atob: globalThis.atob })
  const handle = api.streamStructureFramesBinary(null, '/a.traj', () => {}, () => {}, () => {},
    'traj', true, 256, { start: 7, stride: 3, codec: 'qdelta16', onWireChunk: info => measured.push(info) })
  await flush()
  assert.equal(openedUrls.length, 2)
  const urls = openedUrls.map(url => new URL(url, 'http://localhost'))
  assert.ok(urls[0].pathname.endsWith('/frames.bin-stream'))
  assert.ok(urls[1].pathname.endsWith('/frames.stream'))
  for (const { searchParams } of urls) {
    assert.equal(searchParams.get('start'), '7')
    assert.equal(searchParams.get('stride'), '3')
    assert.equal(searchParams.get('codec'), 'qdelta16')
    assert.equal(searchParams.get('path'), '/a.traj')
  }
  assert.equal(urls[1].searchParams.get('chunk'), '32')
  assert.ok(chunkListener)
  chunkListener({ data: btoa('x') })
  assert.equal(measured.length, 1)
  assert.ok(measured[0]!.bytes > 0)
  assert.ok(measured[0]!.elapsedMs >= 0)
  handle.close()
})

test('switching structures reuses WebGL viewer without disposing and defers stream preload until after first render', async () => {
  const budget = new cacheHelpers.TrajectoryCacheBudget()
  let streamStarts = 0
  let onChunkCb: ((c: AseFrameChunk) => void) | undefined
  let onDoneCb: ((n: number) => void) | undefined
  let prepareCalls = 0
  let disposeCalls = 0
  let renderNowCalls = 0
  let setTrajectoryCalls = 0
  let setFrameCalls = 0
  const harness = viewerHarness(budget, {
    streamStructureFramesBinary: (_src: unknown, _path: string, onChunk: (c: AseFrameChunk) => void, onDone: (n: number) => void) => {
      streamStarts += 1
      onChunkCb = onChunk
      onDoneCb = onDone
      return { close: () => {} }
    }
  })
  harness.viewer.setContainer({ innerHTML: '' })
  harness.viewer.setRenderer({
    prepareForStructureSwitch: () => { prepareCalls += 1 },
    resize: () => {},
    setStyle: () => {},
    setLabelOptions: () => {},
    setDisplayOptions: () => {},
    setTrajectory: () => { setTrajectoryCalls += 1 },
    setStructure: () => {},
    renderNow: () => { renderNowCalls += 1 },
    setFrame: () => { setFrameCalls += 1 },
    dispose: () => { disposeCalls += 1 }
  })

  // Simulate switching to a new trajectory preview.
  harness.viewer.resetStructureSwitchState()
  harness.viewer.resetAseState({ deferPreload: true })
  assert.equal(prepareCalls, 1)
  assert.equal(disposeCalls, 0)
  assert.equal(streamStarts, 0)

  await harness.viewer.renderStructure(false, { startPreloadAfterRender: true })
  assert.equal(setTrajectoryCalls, 1)
  assert.equal(renderNowCalls, 1)
  assert.equal(disposeCalls, 0)
  // Preload is still deferred until the post-render macrotask fires so the first frame paints unblocked.
  assert.equal(streamStarts, 0)
  assert.equal(harness.pendingTimerCount(), 1)
  harness.flushTimers()
  await flush()
  assert.equal(streamStarts, 1)
  assert.ok(onChunkCb && onDoneCb)

  // Overlapping chunk covering already-rendered frame 0 should NOT redundantly call setFrame().
  onChunkCb(chunk(0))
  assert.equal(setFrameCalls, 0)
  assert.equal(harness.viewer.count, 1)
  onChunkCb(chunk(1))
  assert.equal(harness.viewer.count, 2)
  onDoneCb(100)
  await flush()

  // Only unmount disposes the WebGL viewer.
  harness.unmount()
  assert.equal(disposeCalls, 1)
})

test('weak skeleton dense store prefetches next chunk before boundary during stepping and slider input', async () => {
  const mock = binaryStreamMock()
  const makeRangeChunk = (start: number, count: number): AseFrameChunk => {
    const positions = new Float32Array(count * 3)
    const cells = new Float32Array(count * 9)
    const tags = new Int32Array(count)
    const energy = new Float32Array(count)
    const fmax = new Float32Array(count)
    for (let i = 0; i < count; i += 1) {
      positions[i * 3] = start + i
      cells[i * 9] = 1
      cells[i * 9 + 4] = 1
      cells[i * 9 + 8] = 1
      tags[i] = start + i
      energy[i] = start + i
      fmax[i] = (start + i) / 2
    }
    return {
      header: {
        version: 1, dtype: 'float32-le', int_dtype: 'int32-le', start, count,
        n_frames_total: 1024, n_atoms: 1, topology_stable: true,
        symbols: ['H'], numbers: [1], pbc: [true, true, true], arrays: {}
      },
      buffer: new ArrayBuffer(0), dataStart: 0, positions, cells, tags, energy, fmax
    }
  }
  const initial = { ...preview(), n_frames: 1024 }
  const pendingNext = deferred<AseFrameChunk>()
  const requests: Array<{ start: number, count: number, signal: AbortSignal }> = []
  const harness = viewerHarness(new cacheHelpers.TrajectoryCacheBudget(), {
    ...mock,
    readStructureFrameChunk: async (_source: unknown, _path: string, start: number, count: number, _format: unknown, _force: boolean, options: { signal: AbortSignal }) => {
      requests.push({ start, count, signal: options.signal })
      if (start === 129) return pendingNext.promise
      return makeRangeChunk(start, count)
    }
  }, initial, {
    preferredTier: () => 'weak',
    recordSample: () => 'weak'
  })
  const pending = startBinaryTest(harness)
  const skeleton = mock.streams[0]!
  skeleton.onChunk(indexedChunk([0, 500, 1023], { compressed: true }))
  skeleton.done()
  await pending
  assert.equal(harness.viewer.onDemand, true)
  assert.ok(harness.viewer.store)
  assert.deepEqual(requests, [])

  // Step into frame 1: loads chunk [1..128] into the dense store.
  await harness.viewer.setFrame(1)
  await flush()
  assert.deepEqual(requests.map(({ start, count }) => ({ start, count })), [{ start: 1, count: 128 }])
  assert.equal(harness.viewer.store.availableFrames[128], 1)
  assert.equal(harness.viewer.store.availableFrames[129], 0)

  // Continuous slider input through cached frames near the boundary must warm ahead immediately
  // without waiting for the 140ms scrub debounce.
  await harness.viewer.setFrame(65, { preferSingleFrame: true })
  await flush()
  assert.deepEqual(requests.map(({ start, count }) => ({ start, count })), [
    { start: 1, count: 128 },
    { start: 129, count: 128 }
  ])
  assert.equal(harness.pendingTimerCount(), 0)
  const prefetchSignal = requests[1]!.signal
  await harness.viewer.setFrame(66, { preferSingleFrame: true })
  await harness.viewer.setFrame(67, { preferSingleFrame: true })
  await flush()
  assert.equal(prefetchSignal.aborted, false)
  assert.equal(requests.length, 2)

  // Once the background chunk arrives, crossing to 129 is an instant dense-store hit.
  pendingNext.resolve(makeRangeChunk(129, 128))
  await flush()
  assert.equal(harness.viewer.store.availableFrames[129], 1)
  assert.equal(harness.viewer.store.availableFrames[256], 1)
  await harness.viewer.setFrame(129, { preferSingleFrame: true })
  await flush()
  assert.equal(harness.viewer.current.frame_index, 129)
  assert.equal(requests.length, 2)

  // Wild jump onto an isolated skeleton frame (500, with 499 and 501 uncached) still debounces.
  await harness.viewer.setFrame(500, { preferSingleFrame: true })
  await flush()
  assert.equal(harness.viewer.current.frame_index, 500)
  assert.equal(requests.length, 2)
  assert.equal(harness.pendingTimerCount(), 1)
  harness.unmount()
})

test('crossing into an in-flight background chunk awaits it instead of aborting and re-requesting', async () => {
  const budget = new cacheHelpers.TrajectoryCacheBudget(200000, 200000)
  const makeRangeChunk = (start: number, count: number): AseFrameChunk => {
    const positions = new Float32Array(count * 3)
    const cells = new Float32Array(count * 9)
    const tags = new Int32Array(count)
    const energy = new Float32Array(count)
    const fmax = new Float32Array(count)
    for (let i = 0; i < count; i += 1) {
      positions[i * 3] = start + i
      cells[i * 9] = 1
      cells[i * 9 + 4] = 1
      cells[i * 9 + 8] = 1
      tags[i] = start + i
      energy[i] = start + i
      fmax[i] = (start + i) / 2
    }
    return {
      header: {
        version: 1, dtype: 'float32-le', int_dtype: 'int32-le', start, count,
        n_frames_total: 1000, n_atoms: 1, topology_stable: true,
        symbols: ['H'], numbers: [1], pbc: [true, true, true], arrays: {}
      },
      buffer: new ArrayBuffer(0), dataStart: 0, positions, cells, tags, energy, fmax
    }
  }
  const bigPreview: AsePreviewResponse = {
    ...preview(),
    n_frames: 1000,
    initial_frame_index: 0,
    topology_stable: false,
    frame: frame(0)
  }
  const pendingNext = deferred<AseFrameChunk>()
  const pendingSecond = deferred<AseFrameChunk>()
  const requests: Array<{ start: number, count: number, signal: AbortSignal }> = []
  const harness = viewerHarness(budget, {
    readStructureFrameChunk: async (_source: unknown, _path: string, start: number, count: number, _format: unknown, _force: boolean, options: { signal: AbortSignal }) => {
      requests.push({ start, count, signal: options.signal })
      if (start === 129) return pendingNext.promise
      if (start === 257) return pendingSecond.promise
      return makeRangeChunk(start, count)
    }
  }, bigPreview)
  harness.viewer.resetAseState()
  await flush()
  assert.deepEqual(requests.map(({ start, count }) => ({ start, count })), [{ start: 1, count: 128 }])

  // Continuous slider input at 65 launches [129..256] immediately (not starved by 140ms debounce).
  await harness.viewer.setFrame(65, { preferSingleFrame: true })
  await flush()
  assert.equal(requests.length, 2)
  assert.deepEqual({ start: requests[1]!.start, count: requests[1]!.count }, { start: 129, count: 128 })
  const prefetchSignal = requests[1]!.signal

  // User reaches missing frame 129 before [129..256] finishes: await it instead of aborting!
  const stepIntoBoundary = harness.viewer.setFrame(129, { preferSingleFrame: true })
  await flush()
  assert.equal(prefetchSignal.aborted, false)
  assert.equal(requests.length, 2)
  pendingNext.resolve(makeRangeChunk(129, 128))
  await stepIntoBoundary
  await flush()
  assert.equal(harness.viewer.current.frame_index, 129)
  assert.equal(harness.viewer.frameCache.has(256), true)
  assert.equal(requests.length, 2)

  // Trigger another in-flight prefetch [257..384], then jump far away to 600: unrelated prefetch aborts.
  await harness.viewer.setFrame(193, { preferSingleFrame: true })
  await flush()
  assert.equal(requests.length, 3)
  const secondSignal = requests[2]!.signal
  await harness.viewer.setFrame(600, { preferSingleFrame: true })
  await flush()
  assert.equal(secondSignal.aborted, true)
  assert.equal(harness.viewer.current.frame_index, 600)
  assert.deepEqual({ start: requests[3]!.start, count: requests[3]!.count }, { start: 600, count: 1 })
  harness.unmount()
})
