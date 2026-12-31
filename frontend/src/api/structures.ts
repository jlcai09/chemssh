import { withLauncherAuthScope } from './apiBase'
import { applyAuthQuery, authHeaders, fetchWithAuthRetry, request, requestBlob } from './http'
import { API_BASE, ApiError } from './http'
import type {
  AseDynamicDisplayBatchRequest,
  AseDynamicDisplayBatchResponse,
  AseDynamicDisplayRequest,
  AseDynamicDisplayResponse,
  AseFragmentRequest,
  AseFragmentResponse,
  AseFrame,
  AseFrameChunk,
  AseFrameChunkHeader,
  AseFrameJsonChunk,
  AseMetricsResponse,
  AsePreviewResponse,
  BinaryArraySpec,
  StructureSource
} from '../types/structure'
import { elementFromNumber } from '../viewer/elements'
import type { CompactAseFrame } from '../viewer/trajectoryCacheBudget'

export const ASE_STRUCTURE_SOURCE: StructureSource = {
  id: 'ase',
  parser: 'ase',
  apiBase: '/api/structures/ase'
}

export interface StructureRequestOptions {
  signal?: AbortSignal
}

export interface VibrationalMode {
  index: number
  imaginary: boolean
  thz: number
  cm: number
  mev: number
  positions?: number[][]
  vectors?: number[][]
}

export interface FrequencyPreview {
  modes: VibrationalMode[]
  symbols: string[]
  cell: number[][] | null
}

export interface VolumePreview {
  metadata: {
    format: string
    periodic: boolean
    source_shape: number[]
    shape: number[]
    axes: number[][]
    origin: number[]
    cell: number[][]
    symbols: string[]
    positions: number[][]
    min: number
    max: number
  }
  values: Float32Array
}

export function readFrequencyPreview(path: string, force = false, options: StructureRequestOptions = {}) {
  const query = aseQuery(path, null, force)
  return request<FrequencyPreview>(`/api/structures/frequencies?${query}`, { cache: 'no-store', signal: options.signal })
}

export async function readVolumePreview(path: string, force = false, options: StructureRequestOptions = {}): Promise<VolumePreview> {
  const query = aseQuery(path, null, force)
  const { blob } = await requestBlob(`/api/structures/volume?${query}`, { cache: 'no-store', signal: options.signal })
  const buffer = await blob.arrayBuffer()
  const view = new DataView(buffer)
  const metadataSize = view.getUint32(0, true)
  const metadata = JSON.parse(new TextDecoder().decode(new Uint8Array(buffer, 4, metadataSize)))
  return { metadata, values: new Float32Array(buffer.slice(4 + metadataSize)) }
}

function aseQuery(path: string, format?: string | null, force = false) {
  const params = new URLSearchParams({ path })
  if (format) params.set('format', format)
  if (force) params.set('force', 'true')
  return params
}

function sourceBase(source?: StructureSource | null) {
  return (source?.apiBase || ASE_STRUCTURE_SOURCE.apiBase).replace(/\/+$/, '')
}

export function readAsePreview(path: string, format?: string | null, force = false, options: StructureRequestOptions = {}) {
  return readStructurePreview(ASE_STRUCTURE_SOURCE, path, format, force, options)
}

export function readAseFrame(path: string, index: number, format?: string | null, force = false, options: StructureRequestOptions = {}) {
  return readStructureFrame(ASE_STRUCTURE_SOURCE, path, index, format, force, options)
}

export function readAseFrameJsonChunk(path: string, start: number, count: number, format?: string | null, force = false, options: StructureRequestOptions = {}) {
  return readStructureFrameJsonChunk(ASE_STRUCTURE_SOURCE, path, start, count, format, force, options)
}

export function readAseFrameChunk(path: string, start: number, count: number, format?: string | null, force = false, options: StructureRequestOptions = {}): Promise<AseFrameChunk> {
  return readStructureFrameChunk(ASE_STRUCTURE_SOURCE, path, start, count, format, force, options)
}

export function readAseMetrics(path: string, format?: string | null, force = false, points = 512, options: StructureRequestOptions = {}) {
  return readStructureMetrics(ASE_STRUCTURE_SOURCE, path, format, force, points, options)
}

export function readStructurePreview(
  source: StructureSource | null | undefined,
  path: string,
  format?: string | null,
  force = false,
  options: StructureRequestOptions = {}
) {
  const activeSource = source ?? ASE_STRUCTURE_SOURCE
  return request<AsePreviewResponse>(`${sourceBase(activeSource)}/preview?${aseQuery(path, format, force).toString()}`, {
    cache: 'no-store',
    signal: options.signal
  })
    .then(preview => ({ ...preview, source: activeSource }))
}

export function readStructureFrame(source: StructureSource | null | undefined, path: string, index: number, format?: string | null, force = false, options: StructureRequestOptions = {}) {
  const params = aseQuery(path, format, force)
  params.set('index', String(index))
  return request<AseFrame>(`${sourceBase(source)}/frame?${params.toString()}`, { signal: options.signal })
}

export function readStructureFrameJsonChunk(source: StructureSource | null | undefined, path: string, start: number, count: number, format?: string | null, force = false, options: StructureRequestOptions = {}) {
  const params = aseQuery(path, format, force)
  params.set('start', String(start))
  params.set('count', String(count))
  return request<AseFrameJsonChunk>(`${sourceBase(source)}/frames?${params.toString()}`, { signal: options.signal })
}

export function readStructureMetrics(
  source: StructureSource | null | undefined,
  path: string,
  format?: string | null,
  force = false,
  points = 512,
  options: StructureRequestOptions = {}
) {
  const params = aseQuery(path, format, force)
  params.set('points', String(points))
  return request<AseMetricsResponse>(`${sourceBase(source)}/metrics?${params.toString()}`, { signal: options.signal })
}

export function queryStructureFragments(
  source: StructureSource | null | undefined,
  payload: AseFragmentRequest,
  options: StructureRequestOptions = {}
) {
  return request<AseFragmentResponse>(`${sourceBase(source)}/fragments`, {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify(payload),
    signal: options.signal
  })
}

export function evaluateStructureDynamicDisplay(
  source: StructureSource | null | undefined,
  payload: AseDynamicDisplayRequest,
  options: StructureRequestOptions = {}
) {
  return request<AseDynamicDisplayResponse>(`${sourceBase(source)}/dynamic-display`, {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify(payload),
    signal: options.signal
  })
}

export function evaluateStructureDynamicDisplayBatch(
  source: StructureSource | null | undefined,
  payload: AseDynamicDisplayBatchRequest,
  options: StructureRequestOptions = {}
) {
  return request<AseDynamicDisplayBatchResponse>(`${sourceBase(source)}/dynamic-display-batch`, {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify(payload),
    signal: options.signal
  })
}

export interface StructureFrameChunkOptions extends StructureRequestOptions {
  codec?: 'raw' | 'qdelta16'
}

export async function readStructureFrameChunk(source: StructureSource | null | undefined, path: string, start: number, count: number, format?: string | null, force = false, options: StructureFrameChunkOptions = {}): Promise<AseFrameChunk> {
  const params = aseQuery(path, format, force)
  params.set('start', String(start))
  params.set('count', String(count))
  if (options.codec && options.codec !== 'raw') params.set('codec', options.codec)

  const response = await fetchWithAuthRetry(`${API_BASE}${sourceBase(source)}/frames.bin?${params.toString()}`, {
    credentials: 'include',
    signal: options.signal,
    headers: authHeaders({ Accept: 'application/vnd.chemssh.structure+bin' })
  }, replaceAuth => authHeaders({ Accept: 'application/vnd.chemssh.structure+bin' }, { replaceAuth }))

  if (!response.ok) {
    const text = await response.text()
    let code = 'HTTP_ERROR'
    let message = response.statusText
    if (text) {
      try {
        const data = JSON.parse(text)
        code = data?.error?.code ?? code
        message = data?.error?.message ?? message
      } catch {
        message = text
      }
    }
    throw new ApiError(code, message, response.status)
  }

  const buffer = await response.arrayBuffer()
  return parseStructureBinaryChunk(buffer)
}

const cwbTextDecoder = new TextDecoder()

/**
 * Parse a CWB1 binary structure chunk from an ArrayBuffer.
 * Shared by both the HTTP chunk endpoint and the SSE stream path.
 */
export function parseStructureBinaryChunk(buffer: ArrayBuffer): AseFrameChunk {
  if (buffer.byteLength < 8) {
    throw new ApiError('INVALID_STRUCTURE_BINARY', 'Truncated structure binary payload')
  }
  const view = new DataView(buffer)
  const magic = cwbTextDecoder.decode(new Uint8Array(buffer, 0, 4))
  if (magic !== 'CWB1') {
    throw new ApiError('INVALID_STRUCTURE_BINARY', 'Invalid structure binary payload')
  }

  const headerLength = view.getUint32(4, true)
  const headerStart = 8
  const headerEnd = headerStart + headerLength
  const padding = (4 - (headerLength % 4)) % 4
  const dataStart = headerEnd + padding
  if (headerLength === 0 || headerEnd > buffer.byteLength || dataStart > buffer.byteLength) {
    throw new ApiError('INVALID_STRUCTURE_BINARY', 'Structure binary header is out of bounds')
  }
  let parsedHeader: unknown
  try {
    parsedHeader = JSON.parse(cwbTextDecoder.decode(new Uint8Array(buffer, headerStart, headerLength)))
  } catch {
    throw new ApiError('INVALID_STRUCTURE_BINARY', 'Structure binary header JSON is malformed')
  }
  if (!parsedHeader || typeof parsedHeader !== 'object' || Array.isArray(parsedHeader)) {
    throw new ApiError('INVALID_STRUCTURE_BINARY', 'Structure binary header metadata is invalid')
  }
  const rawArrays = (parsedHeader as Record<string, unknown>).arrays
  if (!rawArrays || typeof rawArrays !== 'object' || Array.isArray(rawArrays)) {
    throw new ApiError('INVALID_STRUCTURE_BINARY', 'Structure binary header arrays metadata is invalid')
  }
  const header = parsedHeader as AseFrameChunkHeader

  function ensureArrayBounds(spec: BinaryArraySpec | undefined, elementSize: number, name: string) {
    if (spec === undefined || spec === null) return
    if (typeof spec !== 'object' || Array.isArray(spec)) {
      throw new ApiError('INVALID_STRUCTURE_BINARY', `Structure binary array ${name} metadata is invalid`)
    }
    if (!Number.isSafeInteger(spec.offset) || !Number.isSafeInteger(spec.byte_length) ||
        spec.offset < 0 || spec.byte_length < 0 || dataStart + spec.offset + spec.byte_length > buffer.byteLength) {
      throw new ApiError('INVALID_STRUCTURE_BINARY', `Structure binary array ${name} is out of bounds`)
    }
    if (spec.offset % elementSize !== 0) {
      throw new ApiError('INVALID_STRUCTURE_BINARY', `Structure binary array ${name} is misaligned`)
    }
    if (spec.byte_length % elementSize !== 0) {
      throw new ApiError('INVALID_STRUCTURE_BINARY', `Structure binary array ${name} has invalid byte length`)
    }
  }

  function floatArray(spec?: BinaryArraySpec, name = 'float') {
    if (spec === undefined || spec === null) return undefined
    ensureArrayBounds(spec, Float32Array.BYTES_PER_ELEMENT, name)
    return new Float32Array(buffer, dataStart + spec.offset, spec.byte_length / Float32Array.BYTES_PER_ELEMENT)
  }

  function intArray(spec?: BinaryArraySpec, name = 'int') {
    if (spec === undefined || spec === null) return undefined
    ensureArrayBounds(spec, Int32Array.BYTES_PER_ELEMENT, name)
    return new Int32Array(buffer, dataStart + spec.offset, spec.byte_length / Int32Array.BYTES_PER_ELEMENT)
  }

  function uint8Array(spec?: BinaryArraySpec, name = 'uint8') {
    if (spec === undefined || spec === null) return undefined
    ensureArrayBounds(spec, Uint8Array.BYTES_PER_ELEMENT, name)
    return new Uint8Array(buffer, dataStart + spec.offset, spec.byte_length)
  }

  function assertLength(name: string, actual: number | undefined, expected: number) {
    if (actual !== expected) {
      throw new ApiError('INVALID_STRUCTURE_BINARY', `Structure binary array ${name} has invalid length`)
    }
  }

  const frameIndices = intArray(header.arrays.frame_indices, 'frame_indices')
  if (frameIndices) assertLength('frame_indices', frameIndices.length, header.count)

  let positions: Float32Array
  if (header.positions_encoding === 'qdelta16-split-v1' || header.positions_encoding === 'qdelta16-split-v2') {
    const isV2 = header.positions_encoding === 'qdelta16-split-v2'
    const frameLen = header.n_atoms * 3
    const planeLen = (header.count - 1) * frameLen
    const scale = header.positions_scale || 1000
    if (header.frame_encoding || !Number.isSafeInteger(header.n_atoms) ||
        !Number.isSafeInteger(header.count) || frameLen <= 0 || header.count < 2 ||
        !Number.isFinite(scale) || scale <= 0) {
      throw new ApiError('INVALID_STRUCTURE_BINARY', 'Invalid quantized structure binary metadata')
    }
    const q0 = intArray(header.arrays.positions_q0, 'positions_q0')
    const split = uint8Array(header.arrays.positions_qdelta_split, 'positions_qdelta_split')
    assertLength('positions_q0', q0?.length, frameLen)
    assertLength('positions_qdelta_split', split?.length, 2 * planeLen)
    if (!q0 || !split) throw new ApiError('INVALID_STRUCTURE_BINARY', 'Missing quantized positions arrays')
    const escapes = isV2 ? intArray(header.arrays.positions_qdelta_escapes, 'positions_qdelta_escapes') : undefined
    if (isV2 && !escapes) {
      throw new ApiError('INVALID_STRUCTURE_BINARY', 'Missing quantized positions escape array')
    }

    positions = new Float32Array(header.count * frameLen)
    const acc = q0.slice()
    const invScale = 1 / scale
    for (let j = 0; j < frameLen; j++) positions[j] = acc[j] * invScale
    if (isV2 && escapes) {
      let escIdx = 0
      for (let f = 1; f < header.count; f++) {
        for (let j = 0; j < frameLen; j++) {
          const k = (f - 1) * frameLen + j
          const d = ((split[k] | (split[planeLen + k] << 8)) << 16) >> 16
          if (d === -32768) {
            if (escIdx >= escapes.length) {
              throw new ApiError('INVALID_STRUCTURE_BINARY', 'Quantized positions escape array is truncated')
            }
            acc[j] = escapes[escIdx++]
          } else {
            acc[j] += d
          }
          positions[f * frameLen + j] = acc[j] * invScale
        }
      }
      if (escIdx !== escapes.length) {
        throw new ApiError('INVALID_STRUCTURE_BINARY', 'Quantized positions escape array has trailing entries')
      }
    } else {
      for (let f = 1; f < header.count; f++) {
        for (let j = 0; j < frameLen; j++) {
          const k = (f - 1) * frameLen + j
          acc[j] += ((split[k] | (split[planeLen + k] << 8)) << 16) >> 16
          positions[f * frameLen + j] = acc[j] * invScale
        }
      }
    }
  } else {
    if (header.positions_encoding !== undefined) {
      throw new ApiError('INVALID_STRUCTURE_BINARY', `Unsupported structure binary positions encoding: ${header.positions_encoding}`)
    }
    const rawPositions = floatArray(header.arrays.positions, 'positions')
    if (!rawPositions) throw new ApiError('INVALID_STRUCTURE_BINARY', 'Structure binary payload has no positions array')
    positions = rawPositions
  }

  if (header.frame_encoding === 'variable-atoms-v1') {
    const frameAtomCounts = intArray(header.arrays.frame_atom_counts, 'frame_atom_counts')
    const numbers = intArray(header.arrays.numbers, 'numbers')
    const cells = floatArray(header.arrays.cells, 'cells') ?? new Float32Array()
    const tags = intArray(header.arrays.tags, 'tags')
    const fixedMask = uint8Array(header.arrays.fixed_mask, 'fixed_mask')
    const pbc = uint8Array(header.arrays.pbc, 'pbc')
    const energy = floatArray(header.arrays.energy, 'energy')
    const fmax = floatArray(header.arrays.fmax, 'fmax')
    if (!frameAtomCounts || !numbers) {
      throw new ApiError('INVALID_STRUCTURE_BINARY', 'Variable structure binary payload is missing frame metadata')
    }
    assertLength('frame_atom_counts', frameAtomCounts.length, header.count)
    let totalAtoms = 0
    for (const atomCount of frameAtomCounts) {
      if (atomCount <= 0) throw new ApiError('INVALID_STRUCTURE_BINARY', 'Variable structure binary payload has invalid atom count')
      totalAtoms += atomCount
    }
    assertLength('positions', positions.length, totalAtoms * 3)
    assertLength('numbers', numbers.length, totalAtoms)
    if (tags) assertLength('tags', tags.length, totalAtoms)
    if (fixedMask) assertLength('fixed_mask', fixedMask.length, totalAtoms)
    assertLength('cells', cells.length, header.count * 9)
    if (pbc) assertLength('pbc', pbc.length, header.count * 3)
    if (energy) assertLength('energy', energy.length, header.count)
    if (fmax) assertLength('fmax', fmax.length, header.count)

    return {
      header,
      buffer,
      dataStart,
      positions,
      cells,
      tags,
      fixedMask,
      energy,
      fmax,
      frameIndices,
      frameAtomCounts,
      numbers,
      pbc
    }
  }

  if (header.frame_encoding) {
    throw new ApiError('INVALID_STRUCTURE_BINARY', `Unsupported structure binary frame encoding: ${header.frame_encoding}`)
  }

  if (!Number.isSafeInteger(header.count) || header.count <= 0 ||
      !Number.isSafeInteger(header.n_atoms) || header.n_atoms < 0) {
    throw new ApiError('INVALID_STRUCTURE_BINARY', 'Invalid fixed structure binary dimensions')
  }
  const cells = floatArray(header.arrays.cells, 'cells')
  const tags = intArray(header.arrays.tags, 'tags')
  const fixedMask = uint8Array(header.arrays.fixed_mask, 'fixed_mask')
  const energy = floatArray(header.arrays.energy, 'energy')
  const fmax = floatArray(header.arrays.fmax, 'fmax')
  const totalAtoms = header.count * header.n_atoms
  assertLength('positions', positions.length, totalAtoms * 3)
  if (cells) assertLength('cells', cells.length, header.count * 9)
  if (tags) assertLength('tags', tags.length, totalAtoms)
  if (fixedMask) assertLength('fixed_mask', fixedMask.length, totalAtoms)
  if (energy) assertLength('energy', energy.length, header.count)
  if (fmax) assertLength('fmax', fmax.length, header.count)
  return {
    header,
    buffer,
    dataStart,
    positions,
    cells: cells ?? new Float32Array(),
    tags,
    fixedMask,
    frameIndices,
    energy,
    fmax
  }
}

export interface StructureStreamHandle {
  close: () => void
}

export interface StructureBinaryStreamOptions {
  start?: number
  codec?: 'raw' | 'qdelta16'
  stride?: number
  // Fetch transparently decodes Brotli: bytes are per read, not encoded wire bytes.
  onWireChunk?: (info: { bytes: number; elapsedMs: number }) => void
}

function applyStructureStreamOptions(params: URLSearchParams, options?: StructureBinaryStreamOptions) {
  if (options?.start && options.start > 0) params.set('start', String(options.start))
  if (options?.codec === 'qdelta16') params.set('codec', options.codec)
  if (options?.stride && options.stride > 1) params.set('stride', String(options.stride))
}

const CWS1_RECORD_CHUNK = 1
const CWS1_RECORD_DONE = 2
const CWS1_RECORD_ERROR = 3
const CWS1_MAX_RECORD_BYTES = 128 * 1024 * 1024

export interface Cws1RecordCallbacks {
  onChunk: (payload: ArrayBuffer) => void
  onDone: (nFrames: number) => void
  onError: (error: Error) => void
}

/**
 * Incremental zero-quadratic parser for the CWS1 binary trajectory stream:
 *   4-byte magic ("CWS1") + sequence of [type: u8][length: u32-le][payload]
 */
export function createCws1StreamParser(callbacks: Cws1RecordCallbacks) {
  let state: 'magic' | 'header' | 'payload' | 'finished' = 'magic'
  const magicBuf = new Uint8Array(4)
  let magicPos = 0
  const headerBuf = new Uint8Array(5)
  const headerView = new DataView(headerBuf.buffer)
  let headerPos = 0
  let recordType = 0
  let payloadBuf: Uint8Array | null = null
  let payloadPos = 0
  const textDecoder = new TextDecoder()

  const fail = (err: Error) => {
    if (state === 'finished') return
    state = 'finished'
    callbacks.onError(err)
  }

  const dispatchRecord = (type: number, payload: Uint8Array): boolean => {
    if (type === CWS1_RECORD_CHUNK) {
      callbacks.onChunk(payload.buffer as ArrayBuffer)
      return state !== 'finished'
    }
    if (type === CWS1_RECORD_DONE) {
      state = 'finished'
      try {
        const info = JSON.parse(textDecoder.decode(payload))
        callbacks.onDone(Number(info?.n_frames ?? 0))
      } catch {
        callbacks.onDone(0)
      }
      return false
    }
    if (type === CWS1_RECORD_ERROR) {
      let code = 'STREAM_ERROR'
      let message = 'Binary stream failed'
      try {
        const info = JSON.parse(textDecoder.decode(payload))
        code = info?.code ?? code
        message = info?.message ?? message
      } catch {
        // keep fallback error message
      }
      fail(new ApiError(code, message, 500))
      return false
    }
    fail(new ApiError('INVALID_STRUCTURE_BINARY', `Unsupported structure stream record type: ${type}`))
    return false
  }

  return {
    get finished() {
      return state === 'finished'
    },
    push(chunk: Uint8Array) {
      let offset = 0
      const len = chunk.byteLength
      while (offset < len && state !== 'finished') {
        if (state === 'magic') {
          const take = Math.min(4 - magicPos, len - offset)
          magicBuf.set(chunk.subarray(offset, offset + take), magicPos)
          magicPos += take
          offset += take
          if (magicPos === 4) {
            if (magicBuf[0] !== 0x43 || magicBuf[1] !== 0x57 || magicBuf[2] !== 0x53 || magicBuf[3] !== 0x31) {
              fail(new ApiError('INVALID_STRUCTURE_BINARY', 'Invalid structure binary stream magic'))
              return
            }
            state = 'header'
            headerPos = 0
          }
          continue
        }

        if (state === 'header') {
          const take = Math.min(5 - headerPos, len - offset)
          headerBuf.set(chunk.subarray(offset, offset + take), headerPos)
          headerPos += take
          offset += take
          if (headerPos === 5) {
            recordType = headerBuf[0]
            const payloadLen = headerView.getUint32(1, true)
            if (payloadLen > CWS1_MAX_RECORD_BYTES) {
              fail(new ApiError('INVALID_STRUCTURE_BINARY', `Structure stream record too large: ${payloadLen}`))
              return
            }
            payloadBuf = new Uint8Array(payloadLen)
            payloadPos = 0
            if (payloadLen === 0) {
              const keepGoing = dispatchRecord(recordType, payloadBuf)
              payloadBuf = null
              if (keepGoing) {
                state = 'header'
                headerPos = 0
              }
            } else {
              state = 'payload'
            }
          }
          continue
        }

        if (state === 'payload' && payloadBuf) {
          const take = Math.min(payloadBuf.byteLength - payloadPos, len - offset)
          payloadBuf.set(chunk.subarray(offset, offset + take), payloadPos)
          payloadPos += take
          offset += take
          if (payloadPos === payloadBuf.byteLength) {
            const completed = payloadBuf
            payloadBuf = null
            const keepGoing = dispatchRecord(recordType, completed)
            if (keepGoing) {
              state = 'header'
              headerPos = 0
            }
          }
        }
      }
    },
    end() {
      if (state !== 'finished') {
        fail(new ApiError('STREAM_TRUNCATED', 'Structure binary stream ended before completion'))
      }
    }
  }
}

/**
 * High-throughput native binary stream over fetch + ReadableStream (`CWS1`).
 * Eliminates SSE text framing, Base64 expansion/decoding, and per-chunk Brotli
 * overhead on raw float32 coordinates. Automatically falls back to SSE
 * (`/frames.stream`) if a custom plugin source returns 404/405.
 */
export function streamStructureFramesBinary(
  source: StructureSource | null | undefined,
  path: string,
  onChunk: (chunk: AseFrameChunk) => void,
  onDone: (nFrames: number) => void,
  onError: (error: Error) => void,
  format?: string | null,
  force = false,
  chunkSize = 256,
  options?: StructureBinaryStreamOptions
): StructureStreamHandle {
  const base = sourceBase(source)
  const params = aseQuery(path, format, force)
  params.set('chunk', String(chunkSize))
  applyStructureStreamOptions(params, options)
  const startedAt = performance.now()

  const controller = new AbortController()
  let fallbackSource: EventSource | null = null
  let closed = false

  const close = () => {
    if (closed) return
    closed = true
    controller.abort()
    fallbackSource?.close()
    fallbackSource = null
  }

  const startFallbackSse = () => {
    if (closed) return
    const fallbackStartedAt = performance.now()
    fallbackSource = streamStructureFrames(
      source,
      path,
      onChunk,
      nFrames => {
        if (!closed) {
          closed = true
          onDone(nFrames)
        }
      },
      err => {
        if (!closed) {
          closed = true
          onError(err)
        }
      },
      format,
      force,
      Math.min(chunkSize, 32),
      options,
      bytes => options?.onWireChunk?.({ bytes, elapsedMs: performance.now() - fallbackStartedAt })
    )
  }

  void (async () => {
    let reader: ReadableStreamDefaultReader<Uint8Array> | null = null
    try {
      const response = await fetchWithAuthRetry(
        `${API_BASE}${base}/frames.bin-stream?${params.toString()}`,
        {
          credentials: 'include',
          signal: controller.signal,
          headers: authHeaders({ Accept: 'application/vnd.chemssh.structure+stream' })
        },
        replaceAuth => authHeaders({ Accept: 'application/vnd.chemssh.structure+stream' }, { replaceAuth })
      )
      if (closed) return
      if (response.status === 404 || response.status === 405) {
        startFallbackSse()
        return
      }
      if (!response.ok) {
        const text = await response.text()
        let code = 'HTTP_ERROR'
        let message = response.statusText
        if (text) {
          try {
            const data = JSON.parse(text)
            code = data?.error?.code ?? code
            message = data?.error?.message ?? message
          } catch {
            message = text
          }
        }
        if (!closed) {
          closed = true
          onError(new ApiError(code, message, response.status))
        }
        return
      }
      if (!response.body) {
        startFallbackSse()
        return
      }

      const parser = createCws1StreamParser({
        onChunk: payload => {
          if (closed) return
          try {
            onChunk(parseStructureBinaryChunk(payload))
          } catch (err) {
            close()
            onError(err instanceof Error ? err : new Error(String(err)))
          }
        },
        onDone: nFrames => {
          if (closed) return
          closed = true
          onDone(nFrames)
        },
        onError: err => {
          if (closed) return
          close()
          onError(err)
        }
      })

      reader = response.body.getReader()
      while (!closed && !parser.finished) {
        const { done, value } = await reader.read()
        if (closed || done) break
        if (value && value.byteLength > 0) {
          options?.onWireChunk?.({ bytes: value.byteLength, elapsedMs: performance.now() - startedAt })
          if (!closed) parser.push(value)
        }
      }
      if (!closed && !parser.finished) {
        parser.end()
      }
    } catch (err) {
      if (closed || (err instanceof Error && err.name === 'AbortError')) return
      closed = true
      onError(err instanceof Error ? err : new Error(String(err)))
    } finally {
      if (reader) {
        void reader.cancel().catch(() => {})
      }
    }
  })()

  return { close }
}

/**
 * SSE stream that pushes binary frame chunks continuously.
 *
 * Opens one EventSource connection to ``/frames.stream`` and receives all
 * chunks without further requests, eliminating N serial HTTP round-trips.
 * Each chunk is a base64-encoded CWB1 binary payload (same format as
 * ``/frames.bin``).
 *
 * Returns the EventSource so the caller can close it on unmount / navigation.
 */
export function streamStructureFrames(
  source: StructureSource | null | undefined,
  path: string,
  onChunk: (chunk: AseFrameChunk) => void,
  onDone: (nFrames: number) => void,
  onError: (error: Error) => void,
  format?: string | null,
  force = false,
  chunkSize = 32,
  options?: StructureBinaryStreamOptions,
  onDecodedChunk?: (bytes: number) => void,
): EventSource {
  const base = sourceBase(source)
  const params = aseQuery(path, format, force)
  params.set('chunk', String(chunkSize))
  applyStructureStreamOptions(params, options)
  applyAuthQuery(params)

  const url = `${API_BASE}${base}/frames.stream?${params.toString()}`
  const es = new EventSource(withLauncherAuthScope(url))

  es.addEventListener('chunk', (event: MessageEvent) => {
    try {
      const binary = base64ToArrayBuffer(event.data)
      onDecodedChunk?.(binary.byteLength)
      const chunk = parseStructureBinaryChunk(binary)
      onChunk(chunk)
    } catch (err) {
      es.close()
      onError(err instanceof Error ? err : new Error(String(err)))
    }
  })

  es.addEventListener('done', (event: MessageEvent) => {
    es.close()
    let nFrames = 0
    try {
      nFrames = JSON.parse(event.data)?.n_frames ?? 0
    } catch { /* Legacy providers may send an empty done event. */ }
    onDone(nFrames)
  })

  es.addEventListener('error', () => {
    es.close()
    onError(new Error('SSE connection error'))
  })

  return es
}

/** Decode a base64 string to an ArrayBuffer. */
function base64ToArrayBuffer(base64: string): ArrayBuffer {
  const binary = atob(base64)
  const bytes = new Uint8Array(binary.length)
  for (let i = 0; i < binary.length; i += 1) {
    bytes[i] = binary.charCodeAt(i)
  }
  return bytes.buffer
}

export function frameFromStructureChunk(chunk: AseFrameChunk, localIndex: number): AseFrame | null {
  if (chunk.header.frame_encoding === 'variable-atoms-v1') {
    return frameFromVariableStructureChunk(chunk, localIndex)
  }
  return frameFromFixedStructureChunk(chunk, localIndex)
}

function frameFromFixedStructureChunk(chunk: AseFrameChunk, localIndex: number): AseFrame | null {
  const nAtoms = chunk.header.n_atoms
  if (nAtoms <= 0 || localIndex < 0 || localIndex >= chunk.header.count) return null

  const atomOffset = localIndex * nAtoms
  const positionOffset = atomOffset * 3
  const positions: number[][] = []
  const tags: number[] = []
  const fixedIndices: number[] = []
  for (let atomIndex = 0; atomIndex < nAtoms; atomIndex += 1) {
    const offset = positionOffset + atomIndex * 3
    positions.push([
      chunk.positions[offset] ?? 0,
      chunk.positions[offset + 1] ?? 0,
      chunk.positions[offset + 2] ?? 0
    ])
    tags.push(chunk.tags?.[atomOffset + atomIndex] ?? 0)
    if (chunk.fixedMask?.[atomOffset + atomIndex]) fixedIndices.push(atomIndex)
  }

  const cellOffset = localIndex * 9
  const cell: number[][] = []
  for (let row = 0; row < 3; row += 1) {
    const offset = cellOffset + row * 3
    cell.push([
      chunk.cells[offset] ?? 0,
      chunk.cells[offset + 1] ?? 0,
      chunk.cells[offset + 2] ?? 0
    ])
  }

  const energy = chunk.energy?.[localIndex]
  const fmax = chunk.fmax?.[localIndex]

  return {
    frame_index: chunk.frameIndices?.[localIndex] ?? (chunk.header.start + localIndex),
    positions,
    cell,
    pbc: chunk.header.pbc,
    tags,
    fixed_indices: fixedIndices,
    energy: energy === undefined || Number.isNaN(energy) ? null : energy,
    fmax: fmax === undefined || Number.isNaN(fmax) ? null : fmax,
    symbols: chunk.header.symbols,
    numbers: chunk.header.numbers
  }
}

export function frameFromVariableStructureChunk(chunk: AseFrameChunk, localIndex: number): AseFrame | null {
  if (chunk.header.frame_encoding !== 'variable-atoms-v1') return null
  if (!chunk.frameAtomCounts || !chunk.numbers) return null
  if (localIndex < 0 || localIndex >= chunk.header.count) return null

  let atomOffset = 0
  for (let index = 0; index < localIndex; index += 1) atomOffset += chunk.frameAtomCounts[index] ?? 0
  const nAtoms = chunk.frameAtomCounts[localIndex] ?? 0
  if (nAtoms <= 0) return null
  const atomEnd = atomOffset + nAtoms
  const positionOffset = atomOffset * 3

  const positions: number[][] = []
  const tags: number[] = []
  const fixedIndices: number[] = []
  const numbers = Array.from(chunk.numbers.subarray(atomOffset, atomEnd))
  for (let atomIndex = 0; atomIndex < nAtoms; atomIndex += 1) {
    const offset = positionOffset + atomIndex * 3
    positions.push([
      chunk.positions[offset] ?? 0,
      chunk.positions[offset + 1] ?? 0,
      chunk.positions[offset + 2] ?? 0
    ])
    tags.push(chunk.tags?.[atomOffset + atomIndex] ?? 0)
    if (chunk.fixedMask?.[atomOffset + atomIndex]) fixedIndices.push(atomIndex)
  }

  const cellOffset = localIndex * 9
  const cell: number[][] = []
  for (let row = 0; row < 3; row += 1) {
    const offset = cellOffset + row * 3
    cell.push([
      chunk.cells[offset] ?? 0,
      chunk.cells[offset + 1] ?? 0,
      chunk.cells[offset + 2] ?? 0
    ])
  }

  const pbcOffset = localIndex * 3
  const pbc = chunk.pbc
    ? [Boolean(chunk.pbc[pbcOffset]), Boolean(chunk.pbc[pbcOffset + 1]), Boolean(chunk.pbc[pbcOffset + 2])]
    : chunk.header.pbc
  const energy = chunk.energy?.[localIndex]
  const fmax = chunk.fmax?.[localIndex]

  return {
    frame_index: chunk.frameIndices?.[localIndex] ?? (chunk.header.start + localIndex),
    positions,
    cell,
    pbc,
    tags,
    fixed_indices: fixedIndices,
    energy: energy === undefined || Number.isNaN(energy) ? null : energy,
    fmax: fmax === undefined || Number.isNaN(fmax) ? null : fmax,
    symbols: numbers.map(n => elementFromNumber(n) ?? 'X'),
    numbers
  }
}

export function compactFrameFromStructureChunk(
  chunk: AseFrameChunk,
  localIndex: number,
  sharedSymbols?: string[] | null,
  sharedNumbers?: number[] | null
): CompactAseFrame | null {
  if (chunk.header.frame_encoding === 'variable-atoms-v1') {
    return compactFrameFromVariableStructureChunk(chunk, localIndex)
  }
  const nAtoms = chunk.header.n_atoms
  if (localIndex < 0 || localIndex >= chunk.header.count) return null

  const atomOffset = localIndex * nAtoms
  const atomEnd = atomOffset + nAtoms
  const positionOffset = atomOffset * 3
  const cellOffset = localIndex * 9

  // Use .slice() so each cached frame owns its own compact TypedArray buffer
  // and does not pin the entire 32-frame chunk ArrayBuffer in memory.
  const positions = chunk.positions.slice(positionOffset, positionOffset + nAtoms * 3)
  const cell = chunk.cells.length >= cellOffset + 9
    ? chunk.cells.slice(cellOffset, cellOffset + 9)
    : new Float32Array(9)
  const tags = chunk.tags && chunk.tags.length >= atomEnd
    ? chunk.tags.slice(atomOffset, atomEnd)
    : undefined
  const fixedMask = chunk.fixedMask && chunk.fixedMask.length >= atomEnd
    ? chunk.fixedMask.slice(atomOffset, atomEnd)
    : undefined

  const energy = chunk.energy?.[localIndex]
  const fmax = chunk.fmax?.[localIndex]

  return {
    compact: true,
    frame_index: chunk.frameIndices?.[localIndex] ?? (chunk.header.start + localIndex),
    n_atoms: nAtoms,
    positions,
    cell,
    pbc: chunk.header.pbc,
    tags,
    fixed_mask: fixedMask,
    energy: energy === undefined || Number.isNaN(energy) ? null : energy,
    fmax: fmax === undefined || Number.isNaN(fmax) ? null : fmax,
    symbols: sharedSymbols ?? chunk.header.symbols,
    numbers: sharedNumbers ?? chunk.header.numbers,
    shared_topology: true
  }
}

export function compactFrameFromVariableStructureChunk(
  chunk: AseFrameChunk,
  localIndex: number
): CompactAseFrame | null {
  if (chunk.header.frame_encoding !== 'variable-atoms-v1') return null
  if (!chunk.frameAtomCounts || !chunk.numbers) return null
  if (localIndex < 0 || localIndex >= chunk.header.count) return null

  let atomOffset = 0
  for (let index = 0; index < localIndex; index += 1) atomOffset += chunk.frameAtomCounts[index] ?? 0
  const nAtoms = chunk.frameAtomCounts[localIndex] ?? 0
  if (nAtoms <= 0) return null
  const atomEnd = atomOffset + nAtoms
  const positionOffset = atomOffset * 3
  const cellOffset = localIndex * 9

  const positions = chunk.positions.slice(positionOffset, positionOffset + nAtoms * 3)
  const cell = chunk.cells.length >= cellOffset + 9
    ? chunk.cells.slice(cellOffset, cellOffset + 9)
    : new Float32Array(9)
  const tags = chunk.tags && chunk.tags.length >= atomEnd
    ? chunk.tags.slice(atomOffset, atomEnd)
    : undefined
  const fixedMask = chunk.fixedMask && chunk.fixedMask.length >= atomEnd
    ? chunk.fixedMask.slice(atomOffset, atomEnd)
    : undefined
  const numbers = Array.from(chunk.numbers.subarray(atomOffset, atomEnd))
  const pbcOffset = localIndex * 3
  const pbc = chunk.pbc
    ? [Boolean(chunk.pbc[pbcOffset]), Boolean(chunk.pbc[pbcOffset + 1]), Boolean(chunk.pbc[pbcOffset + 2])]
    : chunk.header.pbc
  const energy = chunk.energy?.[localIndex]
  const fmax = chunk.fmax?.[localIndex]

  return {
    compact: true,
    frame_index: chunk.frameIndices?.[localIndex] ?? (chunk.header.start + localIndex),
    n_atoms: nAtoms,
    positions,
    cell,
    pbc,
    tags,
    fixed_mask: fixedMask,
    energy: energy === undefined || Number.isNaN(energy) ? null : energy,
    fmax: fmax === undefined || Number.isNaN(fmax) ? null : fmax,
    symbols: numbers.map(n => elementFromNumber(n) ?? 'X'),
    numbers,
    shared_topology: false
  }
}
