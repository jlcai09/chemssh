export const SAFE_UPLOAD_SEGMENT_RE = /^[A-Za-z0-9._-]+$/

export function sanitizeRelativePath(path: string) {
  return path.replace(/\\/g, '/').split('/').filter(part => part && part !== '.' && part !== '..').join('/')
}

export function normalizeUploadRelativePath(path: string) {
  return sanitizeRelativePath(path)
    .split('/')
    .map(normalizeUploadSegment)
    .filter(Boolean)
    .join('/')
}

export function normalizeUploadSegment(segment: string) {
  const normalized = segment
    .normalize('NFKD')
    .replace(/[\u0300-\u036f]/g, '')
    .replace(/[^A-Za-z0-9._-]+/g, '_')
    .replace(/_+/g, '_')
    .replace(/^\.+|\.+$/g, '')
    .replace(/^_+|_+$/g, '')
  if (!normalized) return 'item'
  if (normalized.startsWith('.')) return `item${normalized}`
  return normalized
}

export function isSafeUploadRelativePath(path: string) {
  const parts = path.split('/').filter(Boolean)
  return parts.length > 0 && parts.every(part => SAFE_UPLOAD_SEGMENT_RE.test(part))
}

/** A batch must not merge distinct source files or directories, even when
 * no destination currently exists. Handle files that are ancestors too. */
export function findUploadPathCollision(paths: { originalPath: string; relativePath: string }[]): string | undefined {
  const nodes = new Map<string, { source: string; directory: boolean }>()
  for (const { originalPath, relativePath } of paths) {
    const source = originalPath.split('/')
    const target = relativePath.split('/')
    for (let index = 0; index < target.length; index++) {
      const displayPath = target.slice(0, index + 1).join('/')
      // The browser cannot know if the destination volume is case-sensitive.
      const key = displayPath.toLowerCase()
      const directory = index < target.length - 1
      const original = source.slice(0, index + 1).join('/')
      const previous = nodes.get(key)
      if (previous && (!directory || !previous.directory || previous.source !== original)) return displayPath
      nodes.set(key, { source: original, directory })
    }
  }
}
