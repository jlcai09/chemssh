import { computed, ref, shallowRef, type Ref } from 'vue'
import type { DirectoryListing, FileItem } from '../api/files'
import type { CanvasTerminalTabBinding, WorkspaceFileTabPreference } from '../types/canvasBoard'

const DIRECTORY_HISTORY_LIMIT = 20

export type FilePaneLoadError = {
  path: string
  message: string
  code?: string
}

export type FilePaneContext = {
  id: string
  ownerTerminalTabId: string | null
  path: string
  linked: boolean
  history: string[]
  listing: DirectoryListing | null
  selectedPaths: string[]
  scrollTop: number
  stale: boolean
  loadError: FilePaneLoadError | null
}

export type PathBreadcrumbSegment = {
  label: string
  path: string
  isRoot?: boolean
}

export function pathLeafName(path: string | null | undefined) {
  const normalized = (path ?? '').trim().replace(/[\\/]+$/, '')
  if (!normalized) return ''
  const parts = normalized.split(/[\\/]/).filter(Boolean)
  if (parts.length > 0) return parts[parts.length - 1]
  return normalized
}

export function normalizeComparablePath(path: string | null | undefined) {
  const trimmed = (path ?? '').trim()
  if (!trimmed) return ''
  if (trimmed.includes('\\') && !trimmed.startsWith('/')) {
    const unified = trimmed.replace(/\\+/g, '\\')
    return /^[a-zA-Z]:\\$/.test(unified) ? unified : unified.replace(/\\+$/, '')
  }
  const unified = trimmed.replace(/\/{2,}/g, '/')
  return unified.length > 1 ? unified.replace(/\/+$/, '') : unified
}

export function buildPathBreadcrumbs(
  rawPath: string | null | undefined,
  workspaceRoot?: string | null
): PathBreadcrumbSegment[] {
  const path = (rawPath ?? '').trim()
  if (!path) return []

  const isWindows = /^[a-zA-Z]:[\\/]/.test(path)
  if (isWindows) {
    const normalized = path.replace(/\\+/g, '\\').replace(/\\+$/, '')
    const drive = normalized.slice(0, 2)
    const rest = normalized.slice(2).replace(/^\\+/, '')
    const parts = rest ? rest.split('\\').filter(Boolean) : []
    const segments: PathBreadcrumbSegment[] = [{ label: `${drive}\\`, path: `${drive}\\`, isRoot: true }]
    let cursor = `${drive}\\`
    for (const part of parts) {
      cursor = cursor.endsWith('\\') ? `${cursor}${part}` : `${cursor}\\${part}`
      segments.push({ label: part, path: cursor })
    }
    return segments
  }

  const normalized = normalizeComparablePath(path)
  const normalizedRoot = normalizeComparablePath(workspaceRoot)
  if (
    normalizedRoot &&
    normalizedRoot !== '/' &&
    (normalized === normalizedRoot || normalized.startsWith(`${normalizedRoot}/`))
  ) {
    const segments: PathBreadcrumbSegment[] = [{ label: '~', path: normalizedRoot, isRoot: true }]
    const relative = normalized.slice(normalizedRoot.length).replace(/^\/+/, '')
    if (!relative) return segments
    let cursor = normalizedRoot
    for (const part of relative.split('/').filter(Boolean)) {
      cursor = `${cursor}/${part}`
      segments.push({ label: part, path: cursor })
    }
    return segments
  }

  if (normalized === '/') {
    return [{ label: '/', path: '/', isRoot: true }]
  }

  const parts = normalized.split('/').filter(Boolean)
  const segments: PathBreadcrumbSegment[] = [{ label: '/', path: '/', isRoot: true }]
  let cursor = ''
  for (const part of parts) {
    cursor = `${cursor}/${part}`
    segments.push({ label: part, path: cursor })
  }
  return segments
}

/**
 * Migrate legacy independent pinned file tabs into unified session tab bindings
 * so existing users keep their open folders as 1:1 session tabs after upgrade.
 */
export function mergeLegacyPinnedTabsIntoSessions(
  existingTabs: CanvasTerminalTabBinding[],
  legacyPinnedTabs: WorkspaceFileTabPreference[] | undefined,
  legacyActiveFileTabId?: string | null
): { tabs: CanvasTerminalTabBinding[]; migrated: boolean } {
  if (!Array.isArray(legacyPinnedTabs) || legacyPinnedTabs.length === 0) {
    return { tabs: existingTabs, migrated: false }
  }
  const result = existingTabs.map(tab => ({ ...tab }))
  const existingIds = new Set(result.map(tab => tab.tabId))
  const existingPaths = new Set(
    result.flatMap(tab => [
      normalizeComparablePath(tab.cwd),
      normalizeComparablePath(tab.filePanePath)
    ]).filter(Boolean)
  )

  let migrated = false
  let activatedMigratedId: string | null = null
  for (const pinned of legacyPinnedTabs) {
    if (!pinned || typeof pinned.path !== 'string') continue
    const path = pinned.path.trim()
    const comparable = normalizeComparablePath(path)
    if (!comparable || existingPaths.has(comparable)) continue

    let tabId = `session_migrated_${pinned.id}`
    let suffix = 1
    while (existingIds.has(tabId)) {
      suffix += 1
      tabId = `session_migrated_${pinned.id}_${suffix}`
    }
    existingIds.add(tabId)
    existingPaths.add(comparable)
    const customTitle = typeof pinned.title === 'string' && pinned.title.trim() ? pinned.title.trim() : undefined
    const isActiveLegacy = Boolean(legacyActiveFileTabId && pinned.id === legacyActiveFileTabId)
    if (isActiveLegacy) activatedMigratedId = tabId
    result.push({
      tabId,
      title: customTitle || pathLeafName(path) || path,
      ...(customTitle ? { customTitle } : {}),
      cwd: path,
      syncMode: 'bidirectional',
      boundFileManagerId: null,
      active: false,
      filePanePath: path,
      filePaneLinked: true
    })
    migrated = true
  }

  if (activatedMigratedId) {
    for (const tab of result) {
      tab.active = tab.tabId === activatedMigratedId
    }
  } else if (result.length > 0 && !result.some(tab => tab.active)) {
    result[0].active = true
  }

  return { tabs: result, migrated }
}

export function useWorkspaceFilePanes(defaultPath: Ref<string>) {
  const sessionPanes = ref<Record<string, FilePaneContext>>({})
  const activeTerminalTabId = ref<string | null>(null)
  const fallbackPane = ref<FilePaneContext>(createPane('__fallback__', null, '', true))
  const paneRequestSerials = new Map<string, number>()

  // Active pane mirrored refs for Workspace template & composables.
  const currentPath = ref('')
  const listing = shallowRef<DirectoryListing | null>(null)
  const directoryLoadError = ref<FilePaneLoadError | null>(null)
  const directoryHistory = ref<string[]>([])
  const selectedItems = ref<FileItem[]>([])
  const selectedItem = ref<FileItem | null>(null)

  function createPane(
    id: string,
    ownerTerminalTabId: string | null,
    path: string,
    linked: boolean
  ): FilePaneContext {
    return {
      id,
      ownerTerminalTabId,
      path,
      linked,
      history: [],
      listing: null,
      selectedPaths: [],
      scrollTop: 0,
      stale: false,
      loadError: null
    }
  }

  function ensureSessionPane(
    terminalTabId: string,
    initialPath?: string,
    linked = true
  ): FilePaneContext {
    const existing = sessionPanes.value[terminalTabId]
    if (existing) return existing
    const seedPath = initialPath || defaultPath.value || ''
    const created = createPane(`session:${terminalTabId}`, terminalTabId, seedPath, linked)
    sessionPanes.value[terminalTabId] = created
    return created
  }

  const activePane = computed<FilePaneContext>(() => {
    const tabId = activeTerminalTabId.value
    if (!tabId) return fallbackPane.value
    return sessionPanes.value[tabId] ?? fallbackPane.value
  })

  function allPanes(): FilePaneContext[] {
    return Object.values(sessionPanes.value)
  }

  function nextPaneRequestSerial(paneId: string) {
    const next = (paneRequestSerials.get(paneId) ?? 0) + 1
    paneRequestSerials.set(paneId, next)
    return next
  }

  function isCurrentPaneRequest(paneId: string, serial: number) {
    return (paneRequestSerials.get(paneId) ?? 0) === serial
  }

  function syncActiveMirrorsFromPane(pane: FilePaneContext) {
    currentPath.value = pane.path
    listing.value = pane.listing
    directoryLoadError.value = pane.loadError
    directoryHistory.value = [...pane.history]
    const items = pane.listing?.items ?? []
    const restoredSelection = pane.selectedPaths.length > 0
      ? items.filter(item => pane.selectedPaths.includes(item.path))
      : []
    selectedItems.value = restoredSelection
    selectedItem.value = restoredSelection[restoredSelection.length - 1] ?? null
  }

  function captureActivePaneViewState(scrollTop?: number) {
    const pane = activePane.value
    pane.selectedPaths = selectedItems.value.map(item => item.path)
    if (typeof scrollTop === 'number') {
      pane.scrollTop = Math.max(0, scrollTop)
    }
  }

  function setActiveSelection(items: FileItem[], primary: FileItem | null) {
    selectedItems.value = items
    selectedItem.value = primary ?? items[items.length - 1] ?? null
    activePane.value.selectedPaths = items.map(item => item.path)
  }

  function recordPaneHistory(pane: FilePaneContext, previousPath: string, nextPath: string) {
    if (!previousPath || previousPath === nextPath) return
    pane.history = [previousPath, ...pane.history.filter(path => path !== previousPath)].slice(0, DIRECTORY_HISTORY_LIMIT)
    if (pane.id === activePane.value.id) {
      directoryHistory.value = [...pane.history]
    }
  }

  function applyPaneListing(pane: FilePaneContext, nextListing: DirectoryListing, recordHistoryFrom?: string) {
    pane.listing = nextListing
    pane.loadError = null
    pane.stale = false
    pane.path = nextListing.path
    if (recordHistoryFrom && recordHistoryFrom !== nextListing.path) {
      recordPaneHistory(pane, recordHistoryFrom, nextListing.path)
    }
    if (pane.id === activePane.value.id) {
      currentPath.value = pane.path
      listing.value = nextListing
      directoryLoadError.value = null
      directoryHistory.value = [...pane.history]
    }
  }

  function applyPaneError(pane: FilePaneContext, error: FilePaneLoadError) {
    pane.listing = null
    pane.loadError = error
    pane.stale = false
    if (pane.id === activePane.value.id) {
      listing.value = null
      directoryLoadError.value = error
      setActiveSelection([], null)
    }
  }

  function markPathStale(targetPath: string, excludePaneId?: string) {
    const normalized = normalizeComparablePath(targetPath)
    if (!normalized) return
    for (const pane of allPanes()) {
      if (pane.id === excludePaneId) continue
      if (normalizeComparablePath(pane.path) === normalized) {
        pane.stale = true
      }
    }
  }

  function pruneSessionPanes(aliveTerminalTabIds: Set<string>) {
    let changed = false
    const next: Record<string, FilePaneContext> = {}
    for (const [tabId, pane] of Object.entries(sessionPanes.value)) {
      if (aliveTerminalTabIds.has(tabId)) {
        next[tabId] = pane
      } else {
        changed = true
        paneRequestSerials.delete(pane.id)
      }
    }
    if (changed) sessionPanes.value = next
  }

  return {
    sessionPanes,
    activeTerminalTabId,
    activePane,
    fallbackPane,
    currentPath,
    listing,
    directoryLoadError,
    directoryHistory,
    selectedItems,
    selectedItem,
    ensureSessionPane,
    nextPaneRequestSerial,
    isCurrentPaneRequest,
    syncActiveMirrorsFromPane,
    captureActivePaneViewState,
    setActiveSelection,
    applyPaneListing,
    applyPaneError,
    markPathStale,
    pruneSessionPanes
  }
}
