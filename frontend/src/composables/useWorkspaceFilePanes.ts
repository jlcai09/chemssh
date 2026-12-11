import { computed, ref, shallowRef, type Ref } from 'vue'
import type { DirectoryListing, FileItem } from '../api/files'
import { newIdToken, type WorkspaceFileTabPreference } from '../types/canvasBoard'

export const COMPANION_TAB_ID = '__companion__'
const DIRECTORY_HISTORY_LIMIT = 20

export type FilePaneLoadError = {
  path: string
  message: string
  code?: string
}

export type FilePaneContext = {
  id: string
  kind: 'companion' | 'pinned'
  ownerTerminalTabId: string | null
  path: string
  title?: string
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

export function useWorkspaceFilePanes(defaultPath: Ref<string>) {
  const companionPanes = ref<Record<string, FilePaneContext>>({})
  const pinnedPanes = ref<FilePaneContext[]>([])
  const activeTerminalTabId = ref<string | null>(null)
  const activeFileTabId = ref<string>(COMPANION_TAB_ID)
  const fallbackPane = ref<FilePaneContext>(createPane(COMPANION_TAB_ID, 'companion', null, '', true))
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
    kind: 'companion' | 'pinned',
    ownerTerminalTabId: string | null,
    path: string,
    linked: boolean,
    title?: string
  ): FilePaneContext {
    return {
      id,
      kind,
      ownerTerminalTabId,
      path,
      title,
      linked,
      history: [],
      listing: null,
      selectedPaths: [],
      scrollTop: 0,
      stale: false,
      loadError: null
    }
  }

  function ensureCompanionPane(
    terminalTabId: string,
    initialPath?: string,
    linked = true
  ): FilePaneContext {
    const existing = companionPanes.value[terminalTabId]
    if (existing) return existing
    const seedPath = initialPath || defaultPath.value || ''
    const created = createPane(`companion:${terminalTabId}`, 'companion', terminalTabId, seedPath, linked)
    companionPanes.value[terminalTabId] = created
    return created
  }

  const activeCompanionPane = computed<FilePaneContext>(() => {
    const tabId = activeTerminalTabId.value
    if (!tabId) return fallbackPane.value
    return companionPanes.value[tabId] ?? fallbackPane.value
  })

  const activePane = computed<FilePaneContext>(() => {
    if (activeFileTabId.value !== COMPANION_TAB_ID) {
      const pinned = pinnedPanes.value.find(pane => pane.id === activeFileTabId.value)
      if (pinned) return pinned
    }
    return activeCompanionPane.value
  })

  const isCompanionActive = computed(() => activePane.value.kind === 'companion')

  function allPanes(): FilePaneContext[] {
    return [
      ...Object.values(companionPanes.value),
      ...pinnedPanes.value
    ]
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

  function openPinnedTab(
    path: string,
    options: { title?: string; activate?: boolean; id?: string; insertAfterId?: string } = {}
  ) {
    const normalized = normalizeComparablePath(path)
    const existing = !options.id
      ? pinnedPanes.value.find(pane => normalizeComparablePath(pane.path) === normalized)
      : pinnedPanes.value.find(pane => pane.id === options.id)
    if (existing) {
      if (options.activate !== false) {
        activeFileTabId.value = existing.id
        syncActiveMirrorsFromPane(existing)
      }
      return existing
    }
    const id = options.id || `pinned_${newIdToken()}`
    const pane = createPane(id, 'pinned', null, path || defaultPath.value || '', false, options.title)
    const next = [...pinnedPanes.value]
    if (options.insertAfterId === COMPANION_TAB_ID) {
      next.unshift(pane)
    } else if (options.insertAfterId) {
      const insertIndex = next.findIndex(item => item.id === options.insertAfterId)
      if (insertIndex >= 0) {
        next.splice(insertIndex + 1, 0, pane)
      } else {
        next.push(pane)
      }
    } else {
      next.push(pane)
    }
    pinnedPanes.value = next
    if (options.activate !== false) {
      activeFileTabId.value = pane.id
      syncActiveMirrorsFromPane(pane)
    }
    return pane
  }

  function closePinnedTab(id: string) {
    return closePinnedTabs([id])
  }

  function closePinnedTabs(ids: string[]) {
    const removeSet = new Set(ids)
    if (removeSet.size === 0) return null
    const previousActiveIndex = pinnedPanes.value.findIndex(pane => pane.id === activeFileTabId.value)
    const next = pinnedPanes.value.filter(pane => !removeSet.has(pane.id))
    if (next.length === pinnedPanes.value.length) return null
    for (const id of removeSet) {
      paneRequestSerials.delete(id)
    }
    pinnedPanes.value = next
    if (removeSet.has(activeFileTabId.value)) {
      const replacement = next[previousActiveIndex] ?? next[previousActiveIndex - 1]
      activeFileTabId.value = replacement ? replacement.id : COMPANION_TAB_ID
      syncActiveMirrorsFromPane(activePane.value)
      return activePane.value
    }
    return null
  }

  function reorderPinnedTab(sourceId: string, targetId: string) {
    if (!sourceId || !targetId || sourceId === targetId) return false
    const fromIndex = pinnedPanes.value.findIndex(pane => pane.id === sourceId)
    const toIndex = pinnedPanes.value.findIndex(pane => pane.id === targetId)
    if (fromIndex < 0 || toIndex < 0) return false
    const next = [...pinnedPanes.value]
    const [moved] = next.splice(fromIndex, 1)
    next.splice(toIndex, 0, moved)
    pinnedPanes.value = next
    return true
  }

  function selectFileTab(id: string, currentScrollTop?: number) {
    captureActivePaneViewState(currentScrollTop)
    activeFileTabId.value = id
    syncActiveMirrorsFromPane(activePane.value)
    return activePane.value
  }

  function pruneCompanionPanes(aliveTerminalIds: Set<string>) {
    const current = companionPanes.value
    let changed = false
    const next: Record<string, FilePaneContext> = {}
    for (const [tabId, pane] of Object.entries(current)) {
      if (aliveTerminalIds.has(tabId)) {
        next[tabId] = pane
      } else {
        changed = true
        paneRequestSerials.delete(pane.id)
      }
    }
    if (changed) {
      companionPanes.value = next
    }
  }

  function hydratePinnedTabs(saved: WorkspaceFileTabPreference[] | undefined, savedActiveTabId?: string | null) {
    if (Array.isArray(saved)) {
      pinnedPanes.value = saved.map(item =>
        createPane(item.id, 'pinned', null, item.path, false, item.title)
      )
    }
    if (savedActiveTabId && pinnedPanes.value.some(pane => pane.id === savedActiveTabId)) {
      activeFileTabId.value = savedActiveTabId
    } else {
      activeFileTabId.value = COMPANION_TAB_ID
    }
  }

  function exportPinnedTabPreferences(): WorkspaceFileTabPreference[] {
    return pinnedPanes.value
      .filter(pane => Boolean(pane.path))
      .map(pane => ({
        id: pane.id,
        path: pane.path,
        ...(pane.title ? { title: pane.title } : {})
      }))
  }

  return {
    companionPanes,
    pinnedPanes,
    activeTerminalTabId,
    activeFileTabId,
    fallbackPane,
    activeCompanionPane,
    activePane,
    isCompanionActive,
    currentPath,
    listing,
    directoryLoadError,
    directoryHistory,
    selectedItems,
    selectedItem,
    ensureCompanionPane,
    allPanes,
    nextPaneRequestSerial,
    isCurrentPaneRequest,
    syncActiveMirrorsFromPane,
    captureActivePaneViewState,
    setActiveSelection,
    recordPaneHistory,
    applyPaneListing,
    applyPaneError,
    markPathStale,
    openPinnedTab,
    closePinnedTab,
    closePinnedTabs,
    reorderPinnedTab,
    selectFileTab,
    pruneCompanionPanes,
    hydratePinnedTabs,
    exportPinnedTabPreferences
  }
}
