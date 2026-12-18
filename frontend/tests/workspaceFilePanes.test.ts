import assert from 'node:assert/strict'
import { ref } from 'vue'
import {
  buildPathBreadcrumbs,
  COMPANION_TAB_ID,
  useWorkspaceFilePanes
} from '../src/composables/useWorkspaceFilePanes'
import { sanitizeClientPreferencesForWorkspace } from '../src/api/workspaceScope'
import type { ClientPreferences } from '../src/types/canvasBoard'

// Breadcrumb generation inside workspace root (~ collapsed)
assert.deepEqual(
  buildPathBreadcrumbs('/home/user/calc/slab_CO', '/home/user'),
  [
    { label: '~', path: '/home/user', isRoot: true },
    { label: 'calc', path: '/home/user/calc' },
    { label: 'slab_CO', path: '/home/user/calc/slab_CO' }
  ]
)

// Breadcrumb outside workspace root
assert.deepEqual(
  buildPathBreadcrumbs('/opt/software/vasp', '/home/user'),
  [
    { label: '/', path: '/', isRoot: true },
    { label: 'opt', path: '/opt' },
    { label: 'software', path: '/opt/software' },
    { label: 'vasp', path: '/opt/software/vasp' }
  ]
)

// Windows breadcrumb
assert.deepEqual(
  buildPathBreadcrumbs('C:\\Users\\user\\calc', null),
  [
    { label: 'C:\\', path: 'C:\\', isRoot: true },
    { label: 'Users', path: 'C:\\Users' },
    { label: 'user', path: 'C:\\Users\\user' },
    { label: 'calc', path: 'C:\\Users\\user\\calc' }
  ]
)

// Per-terminal companion pane isolation + pinned tabs
const panes = useWorkspaceFilePanes(ref('/home/user'))
const paneA = panes.ensureCompanionPane('tab_1', '/home/user/slab_A', true)
const paneB = panes.ensureCompanionPane('tab_2', '/home/user/md_B', true)

panes.activeTerminalTabId.value = 'tab_1'
assert.equal(panes.activePane.value.id, paneA.id)

panes.applyPaneListing(
  paneA,
  {
    path: '/home/user/slab_A',
    parent: '/home/user',
    items: [
      {
        name: 'POSCAR',
        path: '/home/user/slab_A/POSCAR',
        type: 'file',
        size: 120,
        mtime: 1,
        extension: '',
        preview_type: 'structure',
        format: 'vasp'
      }
    ]
  }
)
panes.setActiveSelection(paneA.listing!.items, paneA.listing!.items[0])
panes.captureActivePaneViewState(240)

// Switch to terminal tab 2 -> independent companion pane
panes.activeTerminalTabId.value = 'tab_2'
panes.syncActiveMirrorsFromPane(paneB)
assert.equal(panes.activePane.value.id, paneB.id)
assert.equal(panes.currentPath.value, '/home/user/md_B')
assert.equal(panes.selectedItems.value.length, 0)

// Switch back to terminal tab 1 -> restores listing, selection, and scrollTop
panes.activeTerminalTabId.value = 'tab_1'
panes.syncActiveMirrorsFromPane(paneA)
assert.equal(panes.currentPath.value, '/home/user/slab_A')
assert.deepEqual(panes.selectedItems.value.map(i => i.name), ['POSCAR'])
assert.equal(paneA.scrollTop, 240)

// Pinned file tab stays independent when switching terminals
const pinned = panes.openPinnedTab('/home/user/potcar', { activate: true })
assert.equal(panes.isCompanionActive.value, false)
assert.equal(panes.activePane.value.id, pinned.id)
panes.activeTerminalTabId.value = 'tab_2'
assert.equal(panes.activePane.value.id, pinned.id)

// Mark stale only affects matching paths
panes.markPathStale('/home/user/slab_A')
assert.equal(paneA.stale, true)
assert.equal(paneB.stale, false)
assert.equal(pinned.stale, false)

// Closing active pinned tab returns to companion tab
const fallback = panes.closePinnedTab(pinned.id)
assert.equal(panes.activeFileTabId.value, COMPANION_TAB_ID)
assert.equal(fallback?.id, paneB.id)

// Preference sanitization filters disallowed pinned tabs & filePanePath
const prefs: ClientPreferences = {
  version: 1,
  workspace: {
    currentPath: '/home/user/slab_A',
    pinnedFileTabs: [
      { id: 'ok', path: '/home/user/potcar' },
      { id: 'outside', path: '/etc' }
    ],
    activeFileTabId: 'ok',
    favoritePaths: ['/home/user/potcar', '/home/user/potcar', '/etc']
  },
  terminal: {
    tabs: [
      {
        tabId: 'tab_1',
        title: 'slab_A',
        cwd: '/home/user/slab_A',
        syncMode: 'bidirectional',
        boundFileManagerId: null,
        active: true,
        filePanePath: '/etc',
        filePaneLinked: false
      }
    ]
  }
}
const sanitized = sanitizeClientPreferencesForWorkspace(prefs, '/home/user', false)
assert.deepEqual(sanitized.workspace?.pinnedFileTabs?.map(t => t.id), ['ok'])
assert.deepEqual(sanitized.workspace?.favoritePaths, ['/home/user/potcar'])
assert.equal(sanitized.terminal?.tabs?.[0]?.filePanePath, undefined)
assert.equal(sanitized.terminal?.tabs?.[0]?.filePaneLinked, false)

console.log('workspaceFilePanes tests passed')
