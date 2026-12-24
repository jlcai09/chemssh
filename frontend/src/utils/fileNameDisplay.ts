export interface SplitFileName {
  head: string
  tail: string
}

const COMPOUND_EXTENSIONS = [
  '.tar.gz',
  '.tar.zst',
  '.tar.bz2',
  '.tar.xz',
  '.tar.lz4',
  '.tar.br',
  '.vasprun.xml'
] as const

const SHORT_NAME_THRESHOLD = 12
const MIN_HEAD_CODE_POINTS = 4
const TAIL_KEEP_BEFORE_EXT = 4
const TAIL_KEEP_NO_EXT = 6
const MAX_SINGLE_EXT_CODE_POINTS = 12

function extractExtension(name: string): string {
  const lower = name.toLowerCase()
  for (const compound of COMPOUND_EXTENSIONS) {
    if (lower.endsWith(compound) && name.length > compound.length) {
      return name.slice(name.length - compound.length)
    }
  }

  const lastDot = name.lastIndexOf('.')
  if (lastDot <= 0 || lastDot === name.length - 1) return ''
  const ext = name.slice(lastDot)
  if (/\s/.test(ext)) return ''
  if (Array.from(ext).length > MAX_SINGLE_EXT_CODE_POINTS) return ''
  return ext
}

/**
 * Splits a filename into `{ head, tail }` for CSS middle-ellipsis rendering.
 * Keeps Unicode code points intact and preserves compound/single extensions
 * plus a few trailing characters before the extension whenever possible.
 */
export function splitMiddleEllipsis(name: string): SplitFileName {
  if (!name || name === '..') {
    return { head: name, tail: '' }
  }

  const codePoints = Array.from(name)
  if (codePoints.length <= SHORT_NAME_THRESHOLD) {
    return { head: name, tail: '' }
  }

  const ext = extractExtension(name)
  if (ext) {
    const extLen = Array.from(ext).length
    const baseLen = codePoints.length - extLen
    if (baseLen < MIN_HEAD_CODE_POINTS) {
      return { head: name, tail: '' }
    }
    const maxKeepBeforeExt = baseLen - MIN_HEAD_CODE_POINTS
    const keepBeforeExt = Math.min(TAIL_KEEP_BEFORE_EXT, maxKeepBeforeExt)
    const splitIndex = baseLen - keepBeforeExt
    return {
      head: codePoints.slice(0, splitIndex).join(''),
      tail: codePoints.slice(splitIndex).join('')
    }
  }

  const maxTail = codePoints.length - MIN_HEAD_CODE_POINTS
  if (maxTail <= 0) {
    return { head: name, tail: '' }
  }
  const tailLen = Math.min(TAIL_KEEP_NO_EXT, maxTail)
  const splitIndex = codePoints.length - tailLen
  return {
    head: codePoints.slice(0, splitIndex).join(''),
    tail: codePoints.slice(splitIndex).join('')
  }
}
