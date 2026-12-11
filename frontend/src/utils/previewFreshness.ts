export type PreviewFileVersion = {
  mtime?: string | null
  size?: number | null
}

export function hasPreviewFileChanged(previous: PreviewFileVersion | null | undefined, next: PreviewFileVersion | null | undefined) {
  if (!previous || !next) return false
  const hasMtime = Boolean(previous.mtime && next.mtime)
  const hasSize = typeof previous.size === 'number' && typeof next.size === 'number'
  if (!hasMtime && !hasSize) return false
  return (hasMtime && previous.mtime !== next.mtime) || (hasSize && previous.size !== next.size)
}
