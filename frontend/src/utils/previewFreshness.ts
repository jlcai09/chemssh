import type { FileVersion } from '../api/files'

export type PreviewFileVersion = {
  mtime?: string | null
  size?: number | null
}

export type TrackedPreview = {
  path: string
  fileVersion: FileVersion | null
  externalChanged: boolean
}

export function recordPreviewVersion(target: TrackedPreview, version: FileVersion | null) {
  target.fileVersion = version && { mtime: version.mtime, size: version.size }
  target.externalChanged = false
}

export function loadedDraft(content: string | null) {
  return { draft: content, dirty: false, editingEnabled: false }
}

/** A successful save advances the persisted baseline, without undoing edits
 * made while the save was in flight (including undo back to the old baseline). */
export function reconcileSavedDraft(
  latestDraft: string | null,
  submittedDraft: string | null,
  savedContent: string,
  preserveExistingDraft = false
) {
  const draft = latestDraft !== null && (preserveExistingDraft || latestDraft !== submittedDraft)
    ? latestDraft
    : savedContent
  return { draft, dirty: draft !== savedContent }
}

export function checkPreviewOnOpen(target: TrackedPreview & { dirty: boolean }, latest: FileVersion) {
  target.externalChanged = !target.fileVersion || hasPreviewFileChanged(target.fileVersion, latest)
  return target.externalChanged && !target.dirty
}

export function createPreviewMonitor(read: (paths: string[]) => Promise<Record<string, FileVersion | null>>) {
  const sources = new Set<() => TrackedPreview[]>()
  let timer: ReturnType<typeof setInterval> | undefined
  let checking = false

  async function check() {
    if (checking) return
    checking = true
    try {
      const snapshots = Array.from(sources).flatMap(source => source().map(target => ({
        source, target, path: target.path, version: target.fileVersion
      })))
      const paths = [...new Set(snapshots.map(snapshot => snapshot.path))]
      for (let start = 0; start < paths.length; start += 128) {
        const versions = await read(paths.slice(start, start + 128))
        for (const { source, target, path, version } of snapshots) {
          const latest = versions[path]
          if (!latest || !sources.has(source) || target.path !== path || target.fileVersion !== version) continue
          if (!version) recordPreviewVersion(target, latest)
          else target.externalChanged = hasPreviewFileChanged(version, latest)
        }
      }
    } finally {
      checking = false
    }
  }

  return (source: () => TrackedPreview[]) => {
    sources.add(source)
    timer ??= setInterval(() => void check().catch(() => {}), 10_000)
    return () => {
      sources.delete(source)
      if (!sources.size) {
        clearInterval(timer)
        timer = undefined
      }
    }
  }
}

export function hasPreviewFileChanged(previous: PreviewFileVersion | null | undefined, next: PreviewFileVersion | null | undefined) {
  if (!previous || !next) return false
  const hasMtime = Boolean(previous.mtime && next.mtime)
  const hasSize = typeof previous.size === 'number' && typeof next.size === 'number'
  if (!hasMtime && !hasSize) return false
  return (hasMtime && previous.mtime !== next.mtime) || (hasSize && previous.size !== next.size)
}
