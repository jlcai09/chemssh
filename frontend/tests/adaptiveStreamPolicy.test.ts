import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import { createRequire } from 'node:module'
import { test } from 'node:test'
import { runInNewContext } from 'node:vm'
import {
  AdaptiveStreamPolicy, COMPRESSED_MIN_BYTES_PER_SEC, estimateServerStreamChunkFrames,
  estimateTrajectoryRawBytes, MAX_FULL_COMPRESSED_DOWNLOAD_SEC, RAW_MIN_BYTES_PER_SEC,
  SAMPLE_MAX_AGE_MS, WEAK_LINK_FLOOR_BYTES_PER_SEC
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

test('estimateTrajectoryRawBytes validates counts and computes fixed-topology raw bytes', () => {
  assert.equal(estimateTrajectoryRawBytes(1000, 2592), 1000 * 2592 * 12)
  assert.equal(estimateTrajectoryRawBytes(0, 2592), undefined)
  assert.equal(estimateTrajectoryRawBytes(1000, 0), undefined)
  assert.equal(estimateTrajectoryRawBytes(-1, 10), undefined)
  assert.equal(estimateTrajectoryRawBytes(1.5, 10), undefined)
})

test('estimateServerStreamChunkFrames mirrors backend 8 MiB per-chunk budget', () => {
  assert.equal(estimateServerStreamChunkFrames(1, 256), 256)
  assert.equal(estimateServerStreamChunkFrames(2592, 256), 178)
  assert.equal(estimateServerStreamChunkFrames(9999, 256), 46)
  assert.equal(estimateServerStreamChunkFrames(1_000_000, 256), 1)
  assert.equal(estimateServerStreamChunkFrames(0, 256), 256)
  assert.equal(estimateServerStreamChunkFrames(2592, 64), 64)
})

test('keeps compact trajectories on full qdelta16 when compressed download ETA is short', () => {
  const compactRawBytes = estimateTrajectoryRawBytes(1000, 2592)! // ~29.7 MiB raw, ~7.4 MiB compressed
  const largeRawBytes = estimateTrajectoryRawBytes(10_000, 2592)! // ~297 MiB raw, ~74.2 MiB compressed
  const policy = new AdaptiveStreamPolicy()
  // 2 MiB/s is below COMPRESSED_MIN_BYTES_PER_SEC (5 MiB/s), but ~7.4 MiB finishes in ~3.7s <= 10s.
  assert.equal(policy.recordSample(2 * MiB, 1000, { totalRawBytes: compactRawBytes }), 'qdelta16')
  assert.equal(policy.preferredTier(compactRawBytes), 'qdelta16')
  assert.equal(policy.preferredTier(largeRawBytes), 'weak')
  assert.equal(policy.preferredTier(), 'weak')

  // Below ETA budget (0.5 MiB/s -> ~14.8s > 10s) downgrades to weak even for compact trajectories.
  policy.reset()
  assert.equal(policy.recordSample(512 * 1024, 1000, { totalRawBytes: compactRawBytes }), 'weak')

  // Below the floor rate (< 256 KiB/s), even tiny trajectories downgrade to weak.
  const tinyRawBytes = estimateTrajectoryRawBytes(300, 50)!
  policy.reset()
  // 256 KiB in 1500 ms (~171 KiB/s) clears MIN_SAMPLE_BYTES while staying below WEAK_LINK_FLOOR_BYTES_PER_SEC.
  assert.equal(policy.recordSample(WEAK_LINK_FLOOR_BYTES_PER_SEC, 1500, { totalRawBytes: tinyRawBytes }), 'weak')

  // Exact boundary check: estimated compressed size == rate * MAX_FULL_COMPRESSED_DOWNLOAD_SEC stays qdelta16.
  policy.reset()
  const boundaryRawBytes = 1 * MiB * 4 * MAX_FULL_COMPRESSED_DOWNLOAD_SEC
  assert.equal(policy.recordSample(1 * MiB, 1000, { totalRawBytes: boundaryRawBytes }), 'qdelta16')
  assert.equal(policy.preferredTier(boundaryRawBytes + 4096), 'weak')
})

function loadStructureApi(http: Record<string, unknown> = {}) {
  const ts = createRequire(import.meta.url)('typescript')
  const source = readFileSync(new URL('../src/api/structures.ts', import.meta.url), 'utf8')
  const { outputText } = ts.transpileModule(source, {
    compilerOptions: { module: ts.ModuleKind.CommonJS, target: ts.ScriptTarget.ES2020 }
  })
  const exports: Record<string, any> = {}
  const MockApiError = class ApiError extends Error {
    code: string
    constructor(code: string, message: string) {
      super(message)
      this.code = code
    }
  }
  runInNewContext(outputText, {
    exports, DataView, TextDecoder, Uint8Array, Float32Array, Int32Array, AbortController, URLSearchParams, performance,
    require: (name: string) => name === './http' ? { ApiError: MockApiError, API_BASE: '', ...http } : {}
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

function qdeltaV2Chunk(options?: { omitEscapes?: boolean; extraEscapes?: number[]; truncateEscapes?: boolean }) {
  const q0 = [52500, 10000, 20000, 1000, 2000, 3000]
  // 2 atoms x 3 frames => planeLen = 12.
  // Frame 1 atom 0 x wraps to 100 (sentinel -32768); frame 2 atom 0 x moves +40 normally;
  // frame 2 atom 1 z wraps to 62990 (sentinel -32768).
  const deltas = [
    -32768, 50, -20, 20, 10, -10,
    40, 30, -30, 10, 5, -32768,
  ]
  const escapes = options?.truncateEscapes
    ? [100]
    : [100, 62990, ...(options?.extraEscapes ?? [])]
  const arrays: Record<string, { offset: number; byte_length: number; shape: number[] }> = {
    positions_q0: { offset: 0, byte_length: 24, shape: [2, 3] },
    positions_qdelta_split: { offset: 24, byte_length: 24, shape: [2, 2, 2, 3] },
  }
  if (!options?.omitEscapes) {
    arrays.positions_qdelta_escapes = { offset: 48, byte_length: escapes.length * 4, shape: [escapes.length] }
  }
  const header = new TextEncoder().encode(JSON.stringify({
    version: 1, dtype: 'float32-le', int_dtype: 'int32-le', positions_encoding: 'qdelta16-split-v2',
    positions_scale: 1000, topology_stable: true, n_atoms: 2, count: 3, start: 0, n_frames_total: 3,
    arrays,
  }))
  const dataStart = 8 + Math.ceil(header.length / 4) * 4
  const bodyLen = 48 + (options?.omitEscapes ? 0 : escapes.length * 4)
  const payload = new ArrayBuffer(dataStart + bodyLen)
  const bytes = new Uint8Array(payload)
  const view = new DataView(payload)
  bytes.set(new TextEncoder().encode('CWB1'))
  view.setUint32(4, header.length, true)
  bytes.set(header, 8)
  q0.forEach((q, i) => view.setInt32(dataStart + 4 * i, q, true))
  deltas.forEach((d, i) => {
    bytes[dataStart + 24 + i] = d & 0xff
    bytes[dataStart + 36 + i] = (d >> 8) & 0xff
  })
  if (!options?.omitEscapes) {
    escapes.forEach((v, i) => view.setInt32(dataStart + 48 + 4 * i, v, true))
  }
  return payload
}

test('decodes qdelta16-split-v2 escape table for PBC jumps and resumes delta accumulation', () => {
  const { parseStructureBinaryChunk } = loadStructureApi()
  const chunk = parseStructureBinaryChunk(qdeltaV2Chunk())
  const expected = [
    52.5, 10.0, 20.0, 1.0, 2.0, 3.0,
    0.1, 10.05, 19.98, 1.02, 2.01, 2.99,
    0.14, 10.08, 19.95, 1.03, 2.015, 62.99,
  ]
  assert.deepEqual(chunk.positions, Float32Array.from(expected))
})

test('rejects malformed qdelta16-split-v2 payloads with missing, truncated, or trailing escapes', () => {
  const { parseStructureBinaryChunk } = loadStructureApi()
  assert.throws(() => parseStructureBinaryChunk(qdeltaV2Chunk({ omitEscapes: true })), /Missing quantized positions escape array/)
  assert.throws(() => parseStructureBinaryChunk(qdeltaV2Chunk({ truncateEscapes: true })), /escape array is truncated/)
  assert.throws(() => parseStructureBinaryChunk(qdeltaV2Chunk({ extraEscapes: [999] })), /trailing entries/)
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

test('parseStructureBinaryChunk rejects truncated, out-of-bounds, and malformed headers with ApiError', () => {
  const { parseStructureBinaryChunk } = loadStructureApi()
  assert.throws(() => parseStructureBinaryChunk(new ArrayBuffer(4)), /Truncated structure binary payload/)

  const oob = new ArrayBuffer(12)
  const oobBytes = new Uint8Array(oob)
  oobBytes.set(new TextEncoder().encode('CWB1'))
  new DataView(oob).setUint32(4, 999, true)
  assert.throws(() => parseStructureBinaryChunk(oob), /header is out of bounds/)

  const badJson = new ArrayBuffer(12)
  const badBytes = new Uint8Array(badJson)
  badBytes.set(new TextEncoder().encode('CWB1'))
  new DataView(badJson).setUint32(4, 4, true)
  badBytes.set(new TextEncoder().encode('{bad'), 8)
  assert.throws(() => parseStructureBinaryChunk(badJson), /header JSON is malformed/)

  const makeHeaderChunk = (json: string) => {
    const encoded = new TextEncoder().encode(json)
    const pad = (4 - (encoded.length % 4)) % 4
    const buf = new ArrayBuffer(8 + encoded.length + pad)
    const bytes = new Uint8Array(buf)
    bytes.set(new TextEncoder().encode('CWB1'))
    new DataView(buf).setUint32(4, encoded.length, true)
    bytes.set(encoded, 8)
    return buf
  }
  assert.throws(() => parseStructureBinaryChunk(makeHeaderChunk('[]')), /header metadata is invalid/)
  assert.throws(() => parseStructureBinaryChunk(makeHeaderChunk('{}')), /arrays metadata is invalid/)
  assert.throws(() => parseStructureBinaryChunk(makeHeaderChunk('{"arrays":null}')), /arrays metadata is invalid/)
  assert.throws(() => parseStructureBinaryChunk(makeHeaderChunk('{"arrays":{"positions":"bad"}}')), /positions metadata is invalid/)
})

test('readStructureFrameChunk forwards codec=qdelta16 and omits default codec=raw', async () => {
  const seenUrls: string[] = []
  const { readStructureFrameChunk } = loadStructureApi({
    authHeaders: (headers: unknown) => headers,
    fetchWithAuthRetry: async (url: string) => {
      seenUrls.push(url)
      return new Response(qdeltaV2Chunk(), { status: 200 })
    }
  })
  await readStructureFrameChunk(null, '/water.ftraj', 10, 32, 'flashtraj', false, { codec: 'qdelta16' })
  await readStructureFrameChunk(null, '/water.ftraj', 10, 32, 'flashtraj', false, { codec: 'raw' })
  const p0 = new URL(seenUrls[0], 'http://localhost').searchParams
  const p1 = new URL(seenUrls[1], 'http://localhost').searchParams
  assert.equal(p0.get('codec'), 'qdelta16')
  assert.equal(p1.get('codec'), null)
})
