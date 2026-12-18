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
