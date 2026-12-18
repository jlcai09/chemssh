import type { DirectoryListing, FileItem } from '../api/files'

export function restoreSelection(items: FileItem[], selected: FileItem[], primary: FileItem | null) {
  const byPath = new Map(items.map(item => [item.path, item]))
  const restored = selected.flatMap(item => byPath.get(item.path) ?? [])
  return { items: restored, primary: (primary && byPath.get(primary.path)) ?? restored[restored.length - 1] ?? null }
}

export function createDirectoryRefresh(
  current: () => DirectoryListing | null,
  read: (path: string) => Promise<DirectoryListing>,
  apply: (listing: DirectoryListing) => void
) {
  let timer: ReturnType<typeof setTimeout> | undefined
  let serial = 0
  let pending: Promise<DirectoryListing> | undefined
  let recent: DirectoryListing | undefined
  let completedAt = 0

  function cancel() {
    clearTimeout(timer)
    serial++
    pending = undefined
    recent = undefined
  }

  async function refresh(source: DirectoryListing) {
    const id = ++serial
    const request = pending ??= read(source.path)
    try {
      const result = await request
      if (id !== serial || current() !== source || result.path !== source.path) return null
      apply(result)
      recent = current() ?? undefined
      completedAt = Date.now()
      return result
    } finally {
      if (pending === request) pending = undefined
    }
  }

  function schedule() {
    clearTimeout(timer)
    const source = current()
    if (!source || source.items.length >= 100 || (recent === source && Date.now() - completedAt < 400)) return
    timer = setTimeout(() => {
      if (source === current() && !pending) void refresh(source).catch(() => {})
    }, 400)
  }

  async function beforeOpen(item: FileItem) {
    clearTimeout(timer)
    const source = current()
    if (!source || source.parent === item.path) return item
    const result = await refresh(source)
    if (!result) return null
    return result.items.find(entry => entry.path === item.path)
  }

  return { cancel, schedule, beforeOpen }
}
