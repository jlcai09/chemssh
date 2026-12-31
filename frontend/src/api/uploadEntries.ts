import { listFiles, type FileItem } from './files'
import {
  normalizeUploadRelativePath,
  sanitizeRelativePath,
  isSafeUploadRelativePath,
  findUploadPathCollision
} from './uploadPath'

export { normalizeUploadRelativePath, sanitizeRelativePath, isSafeUploadRelativePath, SAFE_UPLOAD_SEGMENT_RE } from './uploadPath'

export type UploadConflictAction = 'overwrite' | 'skip' | 'suffix' | 'cancel'

export type UploadConflictResolution = {
  action: UploadConflictAction
  applyAll: boolean
}

export type UploadEntry = {
  file: File
  relativePath: string
  displayPath: string
  rootName: string
}

export type PreparedUploadEntry = UploadEntry & { overwrite: boolean }

export type PreparedUploadEntries = {
  entries: PreparedUploadEntry[]
  invalidCount: number
  renamedCount: number
  cancelled: boolean
  collisionPath?: string
}

export type FileSystemEntryLike = {
  isFile: boolean
  isDirectory: boolean
  name: string
  file?: (callback: (file: File) => void, errorCallback?: (error: unknown) => void) => void
  createReader?: () => {
    readEntries: (callback: (entries: FileSystemEntryLike[]) => void, errorCallback?: (error: unknown) => void) => void
  }
}

export type PrepareUploadEntriesOptions = {
  targetPath: string
  promptConflict: (name: string) => Promise<UploadConflictResolution>
}

export function filesToUploadEntries(files: File[]) {
  return files
    .filter(file => file.name)
    .map(file => {
      const relativePath = sanitizeRelativePath(file.webkitRelativePath || file.name)
      return {
        file,
        relativePath,
        displayPath: relativePath,
        rootName: relativePath.split('/')[0] ?? file.name
      } satisfies UploadEntry
    })
}

export async function prepareUploadEntries(
  entries: UploadEntry[],
  options: PrepareUploadEntriesOptions
): Promise<PreparedUploadEntries> {
  const { entries: normalized, invalidCount, renamedCount, collisionPath } = normalizeUploadEntries(entries)
  if (collisionPath) return { entries: [], invalidCount, renamedCount, cancelled: true, collisionPath }
  if (normalized.length === 0) return { entries: [], invalidCount, renamedCount, cancelled: false }

  const directoryListings = new Map<string, Promise<Map<string, FileItem>>>()
  function readDirectory(path: string) {
    let listing = directoryListings.get(path)
    if (!listing) {
      listing = listFiles(path, { refresh: true })
        .then(result => new Map(result.items.map(item => [item.name, item] as const)))
      directoryListings.set(path, listing)
    }
    return listing
  }

  const resolved: PreparedUploadEntry[] = []
  const groups = new Map<string, UploadEntry[]>()
  const reservedByDirectory = new Map<string, Set<string>>()
  const applyAll = new Map<'directory' | 'file', UploadConflictAction>()

  // Include intermediate directory names when reserving suffix candidates.
  for (const entry of normalized) {
    const parts = entry.relativePath.split('/')
    const rootName = parts[0]
    const group = groups.get(rootName)
    if (group) group.push(entry)
    else groups.set(rootName, [entry])
    for (let index = 0; index < parts.length; index++) {
      const directory = parts.slice(0, index).join('/')
      const names = reservedByDirectory.get(directory) ?? new Set()
      names.add(parts[index].toLowerCase())
      reservedByDirectory.set(directory, names)
    }
  }

  async function chooseConflict(path: string, kind: 'directory' | 'file') {
    const remembered = applyAll.get(kind)
    if (remembered) return remembered
    const resolution = await options.promptConflict(path)
    if (resolution.applyAll) applyAll.set(kind, resolution.action)
    return resolution.action
  }

  function chooseSuffix(name: string, relativeDirectory: string, existing: Map<string, FileItem>) {
    const reserved = reservedByDirectory.get(relativeDirectory) ?? new Set()
    const existingNames = new Set(Array.from(existing.keys(), value => value.toLowerCase()))
    let candidate = `${name}.new`
    while (existingNames.has(candidate.toLowerCase()) || reserved.has(candidate.toLowerCase())) {
      candidate = `${candidate}.new`
    }
    reserved.add(candidate.toLowerCase())
    reservedByDirectory.set(relativeDirectory, reserved)
    return candidate
  }

  async function findExistingDirectory(root: FileItem, path: string[]) {
    let directory = root
    for (const name of path) {
      const next = (await readDirectory(directory.path)).get(name)
      if (next?.type !== 'directory') return null
      directory = next
    }
    return directory
  }

  const cancelled = { entries: [], invalidCount, renamedCount, cancelled: true }
  const topLevelItems = await readDirectory(options.targetPath)
  for (const [rootName, group] of groups) {
    const isFolderUpload = group.some(entry => entry.relativePath.includes('/'))
    const existing = topLevelItems.get(rootName)
    const action = existing ? await chooseConflict(rootName, isFolderUpload ? 'directory' : 'file') : null
    if (action === 'cancel') return cancelled
    if (action === 'skip') continue
    const finalRoot = action === 'suffix' ? chooseSuffix(rootName, '', topLevelItems) : rootName

    for (const entry of group) {
      const parts = entry.relativePath.split('/')
      let relativePath = [finalRoot, ...parts.slice(1)].join('/')
      let overwrite = !isFolderUpload && action === 'overwrite' && existing?.type === 'file'
      // A folder-level "Overwrite" permits merging directories, not
      // replacing files that weren't presented to the user as conflicts.
      if (isFolderUpload && action === 'overwrite' && existing?.type === 'directory') {
        const parent = await findExistingDirectory(existing, parts.slice(1, -1))
        if (parent) {
          const listing = await readDirectory(parent.path)
          const name = parts[parts.length - 1]
          const current = listing.get(name)
          if (current) {
            const fileAction = await chooseConflict(relativePath, 'file')
            if (fileAction === 'cancel') return cancelled
            if (fileAction === 'skip') continue
            if (fileAction === 'suffix') {
              const directory = parts.slice(0, -1).join('/')
              relativePath = `${directory}/${chooseSuffix(name, directory, listing)}`
            } else {
              overwrite = current.type === 'file'
            }
          }
        }
      }
      resolved.push({ ...entry, relativePath, displayPath: relativePath, rootName: finalRoot, overwrite })
    }
  }

  return { entries: resolved, invalidCount, renamedCount, cancelled: false }
}

export function normalizeUploadEntries(entries: UploadEntry[]) {
  let invalidCount = 0
  let renamedCount = 0
  const normalized: UploadEntry[] = []
  const paths: { originalPath: string; relativePath: string }[] = []

  for (const entry of entries) {
    const originalPath = sanitizeRelativePath(entry.relativePath)
    const originalDisplayPath = sanitizeRelativePath(entry.displayPath || entry.relativePath)
    const relativePath = normalizeUploadRelativePath(originalPath)
    const displayPath = normalizeUploadRelativePath(originalDisplayPath)
    if (!relativePath || !isSafeUploadRelativePath(relativePath)) {
      invalidCount += 1
      continue
    }
    if (relativePath !== originalPath || displayPath !== originalDisplayPath) renamedCount += 1
    normalized.push(createRepairedUploadFile(entry, relativePath))
    paths.push({ originalPath, relativePath })
  }

  return { entries: normalized, invalidCount, renamedCount, collisionPath: findUploadPathCollision(paths) }
}

export function createRepairedUploadFile(entry: UploadEntry, relativePath: string): UploadEntry {
  const segments = relativePath.split('/').filter(Boolean)
  const fileName = segments[segments.length - 1] ?? 'item'
  const file = new File([entry.file], fileName, {
    type: entry.file.type,
    lastModified: entry.file.lastModified
  })
  return {
    ...entry,
    file,
    relativePath,
    displayPath: relativePath,
    rootName: segments[0] ?? fileName
  }
}

export function uniqueSuffixedName(name: string, existing: Map<string, FileItem>, reserved?: ReadonlyMap<string, unknown>) {
  let candidate = `${name}.new`
  while (existing.has(candidate) || reserved?.has(candidate)) candidate = `${candidate}.new`
  return candidate
}

export function hasFileDrag(event: DragEvent) {
  return Array.from(event.dataTransfer?.types ?? []).includes('Files')
}

export function setUploadDropEffect(event: DragEvent) {
  if (event.dataTransfer) event.dataTransfer.dropEffect = 'copy'
}

export async function collectDropUploadEntries(event: DragEvent) {
  const items = Array.from(event.dataTransfer?.items ?? [])
  const files = Array.from(event.dataTransfer?.files ?? [])
  if (items.length > 0) {
    const entries = await Promise.all(items.map(item => collectDataTransferItem(item)))
    const flattened = entries.flat().filter(entry => entry.file.name)
    if (flattened.length > 0) return flattened
  }
  return filesToUploadEntries(files)
}

export async function collectDataTransferItem(item: DataTransferItem): Promise<UploadEntry[]> {
  if (item.kind !== 'file') return []
  const getEntry = (item as DataTransferItem & { webkitGetAsEntry?: () => FileSystemEntryLike | null }).webkitGetAsEntry
  const entry = getEntry?.call(item)
  if (!entry) {
    const file = item.getAsFile()
    return file ? filesToUploadEntries([file]) : []
  }
  return collectFileSystemEntry(entry, '')
}

export async function collectFileSystemEntry(entry: FileSystemEntryLike, parentPath: string): Promise<UploadEntry[]> {
  const relativePath = sanitizeRelativePath(parentPath ? `${parentPath}/${entry.name}` : entry.name)
  if (entry.isFile) {
    const file = await readFileSystemEntryFile(entry, relativePath)
    return [{
      file,
      relativePath,
      displayPath: relativePath,
      rootName: relativePath.split('/')[0] ?? file.name
    }]
  }
  if (!entry.isDirectory) return []
  const children = await readAllDirectoryEntries(entry, relativePath)
  const nested = await Promise.all(children.map(child => collectFileSystemEntry(child, relativePath)))
  return nested.flat()
}

export function readFileSystemEntryFile(entry: FileSystemEntryLike, path = entry.name) {
  return new Promise<File>((resolve, reject) => {
    const fail = () => reject(new Error(path))
    if (!entry.file) return fail()
    entry.file(resolve, fail)
  })
}

export async function readAllDirectoryEntries(entry: FileSystemEntryLike, path = entry.name) {
  const reader = entry.createReader?.()
  if (!reader) throw new Error(path)
  const entries: FileSystemEntryLike[] = []
  while (true) {
    const batch = await new Promise<FileSystemEntryLike[]>((resolve, reject) => {
      reader.readEntries(resolve, () => reject(new Error(path)))
    })
    if (batch.length === 0) break
    entries.push(...batch)
  }
  return entries
}

export function joinDisplayPath(parent: string, name: string) {
  if (!parent) return name
  const separator = parent.includes('\\') ? '\\' : '/'
  return `${parent.replace(/[\\/]+$/, '')}${separator}${name}`
}
