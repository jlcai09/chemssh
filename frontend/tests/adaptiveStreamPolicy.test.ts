import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import { createRequire } from 'node:module'
import { test } from 'node:test'
import { runInNewContext } from 'node:vm'
import {
  AdaptiveStreamPolicy, COMPRESSED_MIN_BYTES_PER_SEC, RAW_MIN_BYTES_PER_SEC, SAMPLE_MAX_AGE_MS
} from '../src/viewer/adaptiveStreamPolicy.ts'

const MiB = 1024 * 1024

test('classifies raw, compressed and weak links at tier boundaries', () => {
  const policy = new AdaptiveStreamPolicy()
  assert.equal(policy.preferredTier(), 'raw')
  assert.equal(policy.recordSample(128 * 1024, 2000), 'raw')
  assert.equal(policy.recordSample(MiB, 0), 'raw')
  assert.equal(policy.recordSample(RAW_MIN_BYTES_PER_SEC, 1000), 'raw')
  policy.reset()
  assert.equal(policy.recordSample(COMPRESSED_MIN_BYTES_PER_SEC, 1000), 'qdelta16')
  policy.reset()
  assert.equal(policy.recordSample(COMPRESSED_MIN_BYTES_PER_SEC - 1, 1000), 'weak')
})

test('smooths throughput across requests and normalizes compressed samples', () => {
  const policy = new AdaptiveStreamPolicy()
  assert.equal(policy.recordSample(MiB, 1000), 'weak')
  assert.equal(policy.recordSample(100 * MiB, 1000), 'qdelta16')
  for (let i = 0; i < 5; i++) policy.recordSample(100 * MiB, 1000)
  assert.equal(policy.preferredTier(), 'raw')
  policy.reset()
  assert.equal(policy.recordSample(100 * MiB, 1000, { compressed: true }), 'qdelta16')
})

test('computes a skeleton stride without thinning short trajectories', () => {
  const policy = new AdaptiveStreamPolicy()
  assert.equal(policy.computeSkeletonStride(0), 1)
  assert.equal(policy.computeSkeletonStride(256), 1)
  assert.equal(policy.computeSkeletonStride(257), 2)
  assert.equal(policy.computeSkeletonStride(10000), 40)
  assert.equal(policy.computeSkeletonStride(13, 4), 4)
})

test('reprobes raw after inactivity and replaces stale samples', () => {
  let now = 0
  const policy = new AdaptiveStreamPolicy(() => now)
  assert.equal(policy.recordSample(MiB, 1000), 'weak')
  now = SAMPLE_MAX_AGE_MS - 1
  assert.equal(policy.preferredTier(), 'weak')
  now += 1
  assert.equal(policy.preferredTier(), 'raw')
  assert.equal(policy.recordSample(100 * MiB, 1000), 'raw')
})

function loadStructureApi(http: Record<string, unknown> = {}) {
  const ts = createRequire(import.meta.url)('typescript')
  const source = readFileSync(new URL('../src/api/structures.ts', import.meta.url), 'utf8')
  const { outputText } = ts.transpileModule(source, {
    compilerOptions: { module: ts.ModuleKind.CommonJS, target: ts.ScriptTarget.ES2020 }
  })
  const exports: Record<string, any> = {}
  runInNewContext(outputText, {
    exports, DataView, TextDecoder, Uint8Array, Float32Array, Int32Array, AbortController, URLSearchParams, performance,
    require: (name: string) => name === './http' ? { ApiError: Error, API_BASE: '', ...http } : {}
  })
  return exports
}

function qdeltaChunk() {
  const q0 = [1000, -250, 2048]
  const deltas = [-25, 256, -257, 4, -12, 325]
  const frameIndices = [1, 4, 6]
  const header = new TextEncoder().encode(JSON.stringify({
    version: 1, dtype: 'float32-le', int_dtype: 'int32-le', positions_encoding: 'qdelta16-split-v1',
    positions_scale: 1000, topology_stable: true, n_atoms: 1, count: 3, start: 1, n_frames_total: 7,
    arrays: {
      positions_q0: { offset: 0, byte_length: 12, shape: [1, 3] },
      positions_qdelta_split: { offset: 12, byte_length: 12, shape: [2, 2, 1, 3] },
      frame_indices: { offset: 24, byte_length: 12, shape: [3] }
    }
  }))
  const dataStart = 8 + Math.ceil(header.length / 4) * 4
  const payload = new ArrayBuffer(dataStart + 36)
  const bytes = new Uint8Array(payload)
  const view = new DataView(payload)
  bytes.set(new TextEncoder().encode('CWB1'))
  view.setUint32(4, header.length, true)
  bytes.set(header, 8)
  q0.forEach((q, i) => view.setInt32(dataStart + 4 * i, q, true))
  deltas.forEach((d, i) => {
    bytes[dataStart + 12 + i] = d & 0xff
    bytes[dataStart + 18 + i] = (d >> 8) & 0xff
  })
  frameIndices.forEach((index, i) => view.setInt32(dataStart + 24 + 4 * i, index, true))
  return payload
}

test('decodes signed byte-split deltas, accumulates multiple frames, and exposes sparse indices', () => {
  const { parseStructureBinaryChunk, compactFrameFromStructureChunk } = loadStructureApi()
  const chunk = parseStructureBinaryChunk(qdeltaChunk())
  const expected = [1, -0.25, 2.048, 0.975, 0.006, 1.791, 0.979, -0.006, 2.116]
  assert.deepEqual(chunk.positions, Float32Array.from(expected))
  assert.deepEqual(chunk.frameIndices, Int32Array.of(1, 4, 6))
  assert.equal(compactFrameFromStructureChunk(chunk, 2).frame_index, 6)
})

test('CWS1 wrapper sends adaptive query options and reports read bytes and timings', async () => {
  const payload = new Uint8Array(qdeltaChunk())
  const donePayload = new TextEncoder().encode('{"n_frames":7}')
  const bytes = new Uint8Array(4 + 5 + payload.length + 5 + donePayload.length)
  const view = new DataView(bytes.buffer)
  bytes.set(new TextEncoder().encode('CWS1'))
  bytes[4] = 1
  view.setUint32(5, payload.length, true)
  bytes.set(payload, 9)
  bytes[9 + payload.length] = 2
  view.setUint32(10 + payload.length, donePayload.length, true)
  bytes.set(donePayload, 14 + payload.length)
  const { streamStructureFramesBinary } = loadStructureApi({
    authHeaders: (headers: unknown) => headers,
    fetchWithAuthRetry: async (url: string) => {
      const params = new URL(url, 'http://localhost').searchParams
      assert.equal(params.get('start'), '1')
      assert.equal(params.get('codec'), 'qdelta16')
      assert.equal(params.get('stride'), '3')
      return new Response(new ReadableStream({ start(controller) {
        controller.enqueue(bytes.subarray(0, 12))
        controller.enqueue(bytes.subarray(12))
        controller.close()
      } }))
    }
  })
  const reads: { bytes: number; elapsedMs: number }[] = []
  const frames = await new Promise<number>((resolve, reject) => {
    streamStructureFramesBinary(null, '/water.ftraj', () => {}, resolve, reject, null, false, 256, {
      start: 1, codec: 'qdelta16', stride: 3,
      onWireChunk: (info: { bytes: number; elapsedMs: number }) => reads.push(info)
    })
  })
  assert.equal(frames, 7)
  assert.deepEqual(reads.map(read => read.bytes), [12, bytes.length - 12])
  assert.ok(reads[0].elapsedMs >= 0 && reads[1].elapsedMs >= reads[0].elapsedMs)
})
