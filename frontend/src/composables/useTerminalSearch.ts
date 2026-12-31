import { markRaw, ref, watch, type Ref } from 'vue'
import type { IDecoration, IMarker, Terminal } from '@xterm/xterm'
import { findTerminalMatches, type SearchMatch } from '../utils/terminalSearchMatches'

export interface SearchableTab {
  localId: string
  terminal: Terminal | null
  searchMatches: SearchMatch[]
  searchCurrentIndex: number
  searchHighlightFrame: number
  searchHighlightTimer: number
}

const MAX_VISIBLE_DECORATIONS = 1000

export function useTerminalSearch(activeTab: Ref<SearchableTab | null>, tabs: Ref<SearchableTab[]>) {
  const searchOpen = ref(false)
  const searchTerm = ref('')
  const searchCaseSensitive = ref(false)
  const searchRegex = ref(false)
  const searchResultIndex = ref(-1)
  const searchResultCount = ref(0)
  const searchResultIndexInput = ref(1)
  const highlights = new Map<string, { marks: IMarker[]; decorations: IDecoration[] }>()

  function clearSearchHighlights(tab: SearchableTab) {
    const group = highlights.get(tab.localId)
    if (!group) return
    highlights.delete(tab.localId)
    for (const decoration of group.decorations) decoration.dispose()
    for (const marker of group.marks) marker.dispose()
  }

  function highlightVisible(tab: SearchableTab) {
    clearSearchHighlights(tab)
    const term = tab.terminal
    if (!term || tab !== activeTab.value || !searchOpen.value) return
    const buffer = term.buffer.active
    if (buffer.type !== 'normal') return
    const viewport = buffer.viewportY
    const end = viewport + term.rows
    const cursor = buffer.baseY + buffer.cursorY
    const group = { marks: [] as IMarker[], decorations: [] as IDecoration[] }
    highlights.set(tab.localId, group)

    function add(match: SearchMatch, marker: IMarker, active: boolean) {
      const width = Math.min(term!.cols - match.col, match.length)
      if (match.col < 0 || width < 1) return
      const decoration = term!.registerDecoration({
        marker,
        x: match.col,
        width,
        layer: active ? 'top' : 'bottom',
        foregroundColor: '#151b22',
        backgroundColor: active ? '#f99d42' : '#dfce68'
      })
      if (decoration) group.decorations.push(decoration)
    }

    // Use xterm's renderer-independent decorations, not DOM row elements.
    // One marker per visible result line; cap the painted non-current matches.
    const rowMarkers = new Map<number, IMarker>()
    function markerFor(row: number): IMarker | undefined {
      const previous = rowMarkers.get(row)
      if (previous) return previous
      const created = term!.registerMarker(row - cursor)
      if (!created) return
      rowMarkers.set(row, created)
      group.marks.push(created)
      return created
    }
    for (let index = 0; index < tab.searchMatches.length; index++) {
      if (group.decorations.length >= MAX_VISIBLE_DECORATIONS) break
      const match = tab.searchMatches[index]
      if (match.row >= end) break
      if (index === tab.searchCurrentIndex || match.row < viewport) continue
      const marker = markerFor(match.row)
      if (marker) add(match, marker, false)
    }
    const current = tab.searchMatches[tab.searchCurrentIndex]
    if (current && current.row >= viewport && current.row < end) {
      const marker = markerFor(current.row)
      if (marker) add(current, marker, true)
    }
  }

  function performSearch(preserveCurrent = false) {
    const tab = activeTab.value
    if (!tab?.terminal || !searchTerm.value) {
      clearAllSearchHighlights()
      return
    }
    const previous = preserveCurrent ? tab.searchMatches[tab.searchCurrentIndex] : undefined
    const matches = findTerminalMatches(tab.terminal.buffer.active, searchTerm.value, {
      regex: searchRegex.value,
      caseSensitive: searchCaseSensitive.value
    })
    tab.searchMatches = markRaw(matches)
    const index = previous ? matches.findIndex(match => match.row === previous.row && match.col === previous.col) : -1
    tab.searchCurrentIndex = matches.length > 0 ? Math.max(0, index) : -1
    highlightVisible(tab)
    updateSearchStatus()
  }

  function clearTabSearch(tab: SearchableTab) {
    clearSearchHighlights(tab)
    if (tab.searchHighlightFrame) window.cancelAnimationFrame(tab.searchHighlightFrame)
    if (tab.searchHighlightTimer) window.clearTimeout(tab.searchHighlightTimer)
    tab.searchMatches = []
    tab.searchCurrentIndex = -1
    tab.searchHighlightFrame = 0
    tab.searchHighlightTimer = 0
  }

  function clearAllSearchHighlights() {
    for (const tab of tabs.value) clearTabSearch(tab)
    searchResultIndex.value = -1
    searchResultCount.value = 0
    searchResultIndexInput.value = 1
  }

  function updateSearchStatus() {
    const tab = activeTab.value
    searchResultCount.value = tab?.searchMatches.length ?? 0
    searchResultIndex.value = tab?.searchCurrentIndex ?? -1
    searchResultIndexInput.value = searchResultIndex.value >= 0 ? searchResultIndex.value + 1 : 1
  }

  function selectMatch(tab: SearchableTab, index: number) {
    tab.searchCurrentIndex = index
    const term = tab.terminal
    const current = tab.searchMatches[index]
    if (term && current) {
      const viewport = term.buffer.active.viewportY
      if (current.row < viewport || current.row >= viewport + term.rows) term.scrollToLine(current.row)
    }
    highlightVisible(tab)
    updateSearchStatus()
  }

  function findNextInTerminal() {
    const tab = activeTab.value
    if (tab?.searchMatches.length) selectMatch(tab, (tab.searchCurrentIndex + 1) % tab.searchMatches.length)
  }

  function findPreviousInTerminal() {
    const tab = activeTab.value
    if (tab?.searchMatches.length) {
      selectMatch(tab, tab.searchCurrentIndex <= 0 ? tab.searchMatches.length - 1 : tab.searchCurrentIndex - 1)
    }
  }

  function handleSearchIndexChange(value: number | undefined) {
    const tab = activeTab.value
    if (typeof value === 'number' && tab?.searchMatches.length) {
      selectMatch(tab, Math.max(0, Math.min(tab.searchMatches.length - 1, value - 1)))
    }
  }

  function scheduleSearchHighlightRefresh(tab: SearchableTab) {
    if (tab !== activeTab.value || !searchOpen.value || !searchTerm.value || tab.searchHighlightFrame) return
    tab.searchHighlightFrame = window.requestAnimationFrame(() => {
      tab.searchHighlightFrame = 0
      highlightVisible(tab)
    })
  }

  function scheduleSearchRescan(tab: SearchableTab) {
    if (tab !== activeTab.value || !searchOpen.value || !searchTerm.value || tab.searchHighlightTimer) return
    // Throttle while output is continuous, rather than waiting indefinitely
    // for a quiet buffer. onWriteParsed fires after xterm applies the write.
    tab.searchHighlightTimer = window.setTimeout(() => {
      tab.searchHighlightTimer = 0
      if (tab === activeTab.value && searchOpen.value) performSearch(true)
    }, 120)
  }

  function syncSearchWithActiveTab() {
    for (const tab of tabs.value) if (tab !== activeTab.value) clearTabSearch(tab)
    if (searchOpen.value && searchTerm.value) performSearch()
    else updateSearchStatus()
  }

  function closeSearchPanel() {
    searchOpen.value = false
    clearAllSearchHighlights()
  }

  watch([searchTerm, searchCaseSensitive, searchRegex], () => {
    if (searchOpen.value) performSearch()
  })

  return {
    searchOpen,
    searchTerm,
    searchCaseSensitive,
    searchRegex,
    searchResultIndex,
    searchResultCount,
    searchResultIndexInput,
    performSearch,
    findNextInTerminal,
    findPreviousInTerminal,
    handleSearchIndexChange,
    scheduleSearchHighlightRefresh,
    scheduleSearchHighlightRefreshAfterInteraction: scheduleSearchHighlightRefresh,
    scheduleSearchRescan,
    syncSearchWithActiveTab,
    closeSearchPanel,
    clearAllSearchHighlights,
    clearTabSearch,
    updateSearchStatus
  }
}
