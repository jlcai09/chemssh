export type AdaptiveStreamTier = 'raw' | 'qdelta16' | 'weak'

export const RAW_MIN_BYTES_PER_SEC = 80 * 1024 * 1024
export const COMPRESSED_MIN_BYTES_PER_SEC = 5 * 1024 * 1024
export const WEAK_LINK_FLOOR_BYTES_PER_SEC = 256 * 1024
export const MAX_FULL_COMPRESSED_DOWNLOAD_SEC = 10
export const PROBE_STALL_MS = 900
export const MIN_SAMPLE_BYTES = 256 * 1024
export const SAMPLE_MAX_AGE_MS = 60_000

const SAMPLE_WEIGHT = 0.35
// Fetch exposes decoded bytes, not Brotli wire size. Approximate link throughput
// from the raw-equivalent size using the measured compression ratio (~4:1).
const COMPRESSED_RATIO_ESTIMATE = 4
// Mirrors backend viewer.ase.max_chunk_size_mb default (8 MiB) and 18 B/atom stream estimate.
const STREAM_CHUNK_BUDGET_BYTES = 8 * 1024 * 1024

export interface StreamSampleOptions {
  compressed?: boolean
  totalRawBytes?: number
}

export function estimateTrajectoryRawBytes(nFrames: number, nAtoms: number): number | undefined {
  if (!Number.isSafeInteger(nFrames) || !Number.isSafeInteger(nAtoms) || nFrames <= 0 || nAtoms <= 0) {
    return undefined
  }
  const bytes = nFrames * nAtoms * 12
  return Number.isSafeInteger(bytes) ? bytes : undefined
}

export function estimateServerStreamChunkFrames(nAtoms: number, requestedChunkFrames: number): number {
  const requested = Math.max(1, Math.floor(Number.isFinite(requestedChunkFrames) ? requestedChunkFrames : 1))
  if (!Number.isSafeInteger(nAtoms) || nAtoms <= 0) return requested
  const bytesPerFrame = nAtoms * 18 + 256
  const byBudget = Math.max(1, Math.floor(STREAM_CHUNK_BUDGET_BYTES / bytesPerFrame))
  return Math.min(requested, byBudget)
}

export class AdaptiveStreamPolicy {
  private bytesPerSecond: number | undefined
  private lastSampleAt = 0
  private readonly now: () => number

  constructor(now = () => performance.now()) {
    this.now = now
  }

  private tierForRate(rate: number | undefined, totalRawBytes?: number): AdaptiveStreamTier {
    if (rate === undefined || rate >= RAW_MIN_BYTES_PER_SEC) return 'raw'
    if (rate >= COMPRESSED_MIN_BYTES_PER_SEC) return 'qdelta16'
    if (
      totalRawBytes !== undefined &&
      Number.isFinite(totalRawBytes) &&
      totalRawBytes > 0 &&
      rate >= WEAK_LINK_FLOOR_BYTES_PER_SEC
    ) {
      const estimatedCompressedBytes = totalRawBytes / COMPRESSED_RATIO_ESTIMATE
      if (estimatedCompressedBytes / rate <= MAX_FULL_COMPRESSED_DOWNLOAD_SEC) {
        return 'qdelta16'
      }
    }
    return 'weak'
  }

  preferredTier(totalRawBytes?: number): AdaptiveStreamTier {
    return this.tierForRate(this.freshRate(this.now()), totalRawBytes)
  }

  recordSample(rawEquivalentBytes: number, elapsedMs: number, options?: StreamSampleOptions): AdaptiveStreamTier {
    if (!Number.isFinite(rawEquivalentBytes) || rawEquivalentBytes < MIN_SAMPLE_BYTES ||
        !Number.isFinite(elapsedMs) || elapsedMs <= 0) return this.preferredTier(options?.totalRawBytes)
    const bytes = rawEquivalentBytes / (options?.compressed ? COMPRESSED_RATIO_ESTIMATE : 1)
    const sample = bytes * 1000 / elapsedMs
    if (!Number.isFinite(sample)) return this.preferredTier(options?.totalRawBytes)
    const now = this.now()
    const previous = this.freshRate(now)
    this.bytesPerSecond = previous === undefined
      ? sample
      : previous * (1 - SAMPLE_WEIGHT) + sample * SAMPLE_WEIGHT
    this.lastSampleAt = now
    return this.preferredTier(options?.totalRawBytes)
  }

  private freshRate(now: number): number | undefined {
    return now - this.lastSampleAt < SAMPLE_MAX_AGE_MS ? this.bytesPerSecond : undefined
  }

  computeSkeletonStride(nFrames: number, targetFrames = 256): number {
    return nFrames <= targetFrames ? 1 : Math.max(2, Math.ceil(nFrames / targetFrames))
  }

  reset(): void {
    this.bytesPerSecond = undefined
    this.lastSampleAt = 0
  }
}

export const adaptiveStreamPolicy = new AdaptiveStreamPolicy()
