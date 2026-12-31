import type { FileItem } from './files'
import { downloadSelectionUrl } from './http'
import { API_BASE, getLauncherAuthScope, launcherApiPrefix } from './apiBase'
import { getCurrentWorkspaceScope } from './workspaceScope'

export const CHEMSSH_FILE_DRAG_MIME = 'application/x-chemssh-files'
export const CHEMSSH_FILE_PATHS_MIME = 'application/x-chemssh-file-paths'

export interface ChemSSHFileDragPayload {
  source: 'chemssh:file-manager'
  version: 2
  scope: string
  paths: string[]
  items: Pick<FileItem, 'name' | 'path' | 'type' | 'size' | 'mtime' | 'extension' | 'preview_type' | 'format'>[]
}

let activeChemSSHFileDragPayload: ChemSSHFileDragPayload | null = null
const unknownWorkspaceScope = Math.random().toString(36)

function currentFileDragScope() {
  const page = new URL(window.location.href)
  const workspace = getCurrentWorkspaceScope()
  return JSON.stringify([
    page.origin,
    new URL(API_BASE || '/', page).href,
    page.searchParams.get('profile_id') ?? '',
    getLauncherAuthScope(),
    workspace.workspaceRoot ? workspace.label : unknownWorkspaceScope
  ])
}

export function createChemSSHFileDragPayload(items: FileItem[]): ChemSSHFileDragPayload {
  return {
    source: 'chemssh:file-manager',
    version: 2,
    scope: currentFileDragScope(),
    paths: items.map(item => item.path),
    items: items.map(item => ({
      name: item.name,
      path: item.path,
      type: item.type,
      size: item.size,
      mtime: item.mtime,
      extension: item.extension,
      preview_type: item.preview_type,
      format: item.format
    }))
  }
}

export function formatFileDragTerminalInput(paths: string[]) {
  return paths.length === 0 ? '' : ` ${paths.join(' ')}`
}

export function getFileDragDownloadUrl(paths: string[], options: { forceArchive?: boolean } = {}) {
  const relative = downloadSelectionUrl(paths, options)
  const page = new URL(window.location.href)
  const target = new URL(relative, page)
  const profileId = page.searchParams.get('profile_id')
  if (target.origin === page.origin && profileId) {
    const prefix = launcherApiPrefix(page)
    if (prefix && target.pathname.startsWith('/api/')) target.pathname = prefix + target.pathname
    // A drop into another app does not necessarily send the ChemSSH Referer.
    target.searchParams.set('profile_id', profileId)
  }
  return target.href
}

export function sanitizeDownloadName(name: string) {
  return name.replace(/[:\\/]/g, '_').replace(/[\u0000-\u001f]/g, '').trim() || 'download'
}

export function writeChemSSHFileDrag(dataTransfer: DataTransfer, items: FileItem[]) {
  const payload = createChemSSHFileDragPayload(items)
  activeChemSSHFileDragPayload = payload
  const paths = payload.paths
  const singleDirectory = paths.length === 1 && items[0]?.type === 'directory'
  const downloadUrl = getFileDragDownloadUrl(paths, { forceArchive: singleDirectory })
  const isArchive = paths.length !== 1 || singleDirectory
  const rawFilename = paths.length === 1
    ? (items[0]?.name ?? 'chemssh-file')
    : 'chemssh-selection.zip'
  const safeName = sanitizeDownloadName(rawFilename)
  const filename = isArchive && !safeName.toLowerCase().endsWith('.zip')
    ? `${safeName}.zip`
    : safeName

  dataTransfer.effectAllowed = 'copyMove'
  dataTransfer.setData(CHEMSSH_FILE_DRAG_MIME, JSON.stringify(payload))
  dataTransfer.setData(CHEMSSH_FILE_PATHS_MIME, JSON.stringify(paths))
  dataTransfer.setData('text/plain', formatFileDragTerminalInput(paths))
  dataTransfer.setData('text/uri-list', downloadUrl)
  const mediaType = isArchive ? 'application/zip' : 'application/octet-stream'
  dataTransfer.setData('DownloadURL', `${mediaType}:${filename}:${downloadUrl}`)
}

export function getActiveChemSSHFileDragPayload() {
  return activeChemSSHFileDragPayload?.scope === currentFileDragScope()
    ? activeChemSSHFileDragPayload
    : null
}

export function clearActiveChemSSHFileDragPayload() {
  activeChemSSHFileDragPayload = null
}

export function readChemSSHFileDrag(
  dataTransfer: DataTransfer | null,
  options: { allowActiveFallback?: boolean } = {}
): ChemSSHFileDragPayload | null {
  if (!dataTransfer) return null
  const encoded = dataTransfer.getData(CHEMSSH_FILE_DRAG_MIME)
  // During dragover the browser may not yet expose the payload. Only the
  // same-document, scoped payload can serve as a fallback in that case.
  if (!encoded && options.allowActiveFallback) return getActiveChemSSHFileDragPayload()
  const payload = readJson(encoded)
  if (!isChemSSHFileDragPayload(payload) || payload.scope !== currentFileDragScope()) return null
  return payload
}

export function hasChemSSHFileDrag(event: DragEvent) {
  return Array.from(event.dataTransfer?.types ?? []).includes(CHEMSSH_FILE_DRAG_MIME)
}

function readJson(value: string) {
  if (!value) return null
  try {
    return JSON.parse(value) as unknown
  } catch {
    return null
  }
}

function isChemSSHFileDragPayload(value: unknown): value is ChemSSHFileDragPayload {
  if (!value || typeof value !== 'object') return false
  const payload = value as Partial<ChemSSHFileDragPayload>
  return payload.source === 'chemssh:file-manager'
    && payload.version === 2
    && typeof payload.scope === 'string'
    && Array.isArray(payload.paths)
    && Array.isArray(payload.items)
    && payload.paths.length === payload.items.length
    && payload.paths.every((path, index) => {
      const item = payload.items?.[index]
      return typeof path === 'string' && item?.path === path
        && (item.type === 'file' || item.type === 'directory')
        && typeof item.name === 'string'
    })
}
