export type AdaptiveStreamTier = 'raw' | 'qdelta16' | 'weak'

export const RAW_MIN_BYTES_PER_SEC = 80 * 1024 * 1024
export const COMPRESSED_MIN_BYTES_PER_SEC = 5 * 1024 * 1024
export const PROBE_STALL_MS = 900
export const MIN_SAMPLE_BYTES = 256 * 1024
export const SAMPLE_MAX_AGE_MS = 60_000

const SAMPLE_WEIGHT = 0.35
// Fetch exposes decoded bytes, not Brotli wire size. Approximate link throughput
// from the raw-equivalent size using the measured compression ratio (~4:1).
const COMPRESSED_RATIO_ESTIMATE = 4

export class AdaptiveStreamPolicy {
  private bytesPerSecond: number | undefined
  private lastSampleAt = 0
  private readonly now: () => number

  constructor(now = () => performance.now()) {
    this.now = now
  }

  preferredTier(): AdaptiveStreamTier {
    const rate = this.freshRate(this.now())
    if (rate === undefined || rate >= RAW_MIN_BYTES_PER_SEC) return 'raw'
    return rate >= COMPRESSED_MIN_BYTES_PER_SEC ? 'qdelta16' : 'weak'
  }

  recordSample(rawEquivalentBytes: number, elapsedMs: number, options?: { compressed?: boolean }): AdaptiveStreamTier {
    if (!Number.isFinite(rawEquivalentBytes) || rawEquivalentBytes < MIN_SAMPLE_BYTES ||
        !Number.isFinite(elapsedMs) || elapsedMs <= 0) return this.preferredTier()
    const bytes = rawEquivalentBytes / (options?.compressed ? COMPRESSED_RATIO_ESTIMATE : 1)
    const sample = bytes * 1000 / elapsedMs
    if (!Number.isFinite(sample)) return this.preferredTier()
    const now = this.now()
    const previous = this.freshRate(now)
    this.bytesPerSecond = previous === undefined
      ? sample
      : previous * (1 - SAMPLE_WEIGHT) + sample * SAMPLE_WEIGHT
    this.lastSampleAt = now
    return this.preferredTier()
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
