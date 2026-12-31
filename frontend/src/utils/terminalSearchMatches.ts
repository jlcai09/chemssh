export type SearchMatch = { row: number; col: number; length: number }

type SearchLine = {
  length: number
  translateToString(trimRight?: boolean): string
  getCell(col: number): { getChars(): string; getWidth(): number } | undefined
}

type SearchBuffer = { length: number; getLine(row: number): SearchLine | undefined }

export const MAX_TERMINAL_SEARCH_MATCHES = 20_000

export function findTerminalMatches(
  buffer: SearchBuffer,
  term: string,
  options: { regex?: boolean; caseSensitive?: boolean } = {}
): SearchMatch[] {
  if (!term) return []
  let pattern: RegExp | undefined
  if (options.regex) {
    try { pattern = new RegExp(term, options.caseSensitive ? 'g' : 'gi') } catch { return [] }
  }
  const needle = options.caseSensitive ? term : term.toLowerCase()
  const matches: SearchMatch[] = []

  for (let row = 0; row < buffer.length; row++) {
    const line = buffer.getLine(row)
    if (!line) continue
    const text = line.translateToString(true)
    // Convert JavaScript text offsets to terminal cells. Wide glyphs and
    // combining marks do not occupy one cell per UTF-16 code unit.
    let starts: number[] | undefined
    let ends: number[] | undefined
    const add = (offset: number, length: number) => {
      if (!starts || !ends) {
        starts = []
        ends = []
        for (let col = 0; col < line.length && starts.length < text.length; col++) {
          const cell = line.getCell(col)
          if (!cell) break
          const width = cell.getWidth()
          if (width === 0) continue
          const units = (cell.getChars() || ' ').length
          for (let unit = 0; unit < units; unit++) {
            starts.push(col)
            ends.push(col + width)
          }
        }
      }
      const col = starts[offset] ?? offset
      matches.push({ row, col, length: (ends[offset + length - 1] ?? (col + length)) - col })
      return matches.length >= MAX_TERMINAL_SEARCH_MATCHES
    }

    if (pattern) {
      pattern.lastIndex = 0
      let match: RegExpExecArray | null
      while ((match = pattern.exec(text)) !== null) {
        if (match[0].length === 0) pattern.lastIndex++
        else if (add(match.index, match[0].length)) return matches
      }
    } else {
      const haystack = options.caseSensitive ? text : text.toLowerCase()
      for (let offset = haystack.indexOf(needle); offset >= 0; offset = haystack.indexOf(needle, offset + 1)) {
        if (add(offset, term.length)) return matches
      }
    }
  }
  return matches
}
