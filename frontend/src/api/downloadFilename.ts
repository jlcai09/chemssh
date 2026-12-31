// RFC 6266: only the extended value uses percent encoding. A plain
// filename can contain a literal '%' (or look like an escape sequence).
export function attachmentFilename(disposition: string): string | undefined {
  const encoded = disposition.match(/(?:^|;)\s*filename\*=UTF-8'[^']*'([^;]+)/i)?.[1]?.trim()
  if (encoded) {
    try { return decodeURIComponent(encoded) } catch { /* fall back to filename */ }
  }
  const plain = disposition.match(/(?:^|;)\s*filename=(?:"((?:[^"\\]|\\.)*)"|([^;]+))/i)
  return plain?.[1]?.replace(/\\(.)/g, '$1') ?? plain?.[2]?.trim()
}
