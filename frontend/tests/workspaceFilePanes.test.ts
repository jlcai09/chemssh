import assert from 'node:assert/strict'
import { test } from 'node:test'
import { ref } from 'vue'
import {
  buildPathBreadcrumbs,
  mergeLegacyPinnedTabsIntoSessions,
  useWorkspaceFilePanes
} from '../src/composables/useWorkspaceFilePanes.ts'
import { sanitizeClientPreferencesForWorkspace } from '../src/api/workspaceScope.ts'
import type { CanvasTerminalTabBinding, ClientPreferences } from '../src/types/canvasBoard.ts'

test('workspace unified session file panes, migration, and sanitization', () => {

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

// Unified 1:1 session file pane isolation
const panes = useWorkspaceFilePanes(ref('/home/user'))
const paneA = panes.ensureSessionPane('tab_1', '/home/user/slab_A', true)
const paneB = panes.ensureSessionPane('tab_2', '/home/user/md_B', false)

panes.activeTerminalTabId.value = 'tab_1'
assert.equal(panes.activePane.value.id, paneA.id)
assert.equal(panes.activePane.value.linked, true)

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

// Switch to session tab 2 -> independent file pane & unlinked flag preserved
panes.activeTerminalTabId.value = 'tab_2'
panes.syncActiveMirrorsFromPane(paneB)
assert.equal(panes.activePane.value.id, paneB.id)
assert.equal(panes.activePane.value.linked, false)
assert.equal(panes.currentPath.value, '/home/user/md_B')
assert.equal(panes.selectedItems.value.length, 0)

// Switch back to session tab 1 -> restores listing, selection, and scrollTop
panes.activeTerminalTabId.value = 'tab_1'
panes.syncActiveMirrorsFromPane(paneA)
assert.equal(panes.currentPath.value, '/home/user/slab_A')
assert.deepEqual(panes.selectedItems.value.map(i => i.name), ['POSCAR'])
assert.equal(paneA.scrollTop, 240)

// Mark stale only affects matching paths
panes.markPathStale('/home/user/slab_A')
assert.equal(paneA.stale, true)
assert.equal(paneB.stale, false)

// Pruning removes closed session panes cleanly
panes.pruneSessionPanes(new Set(['tab_1']))
assert.equal(Boolean(panes.sessionPanes.value.tab_1), true)
assert.equal(Boolean(panes.sessionPanes.value.tab_2), false)

// Legacy pinnedFileTabs migration merges unique paths into unified sessions
const existingSessions: CanvasTerminalTabBinding[] = [
  {
    tabId: 'tab_1',
    title: 'slab_A',
    cwd: '/home/user/slab_A',
    syncMode: 'bidirectional',
    boundFileManagerId: null,
    active: true,
    filePanePath: '/home/user/slab_A',
    filePaneLinked: true
  }
]
const merged = mergeLegacyPinnedTabsIntoSessions(
  existingSessions,
  [
    { id: 'dup', path: '/home/user/slab_A' },
    { id: 'pot', path: '/home/user/potcar', title: 'POTCARs' }
  ],
  'pot'
)
assert.equal(merged.migrated, true)
assert.equal(merged.tabs.length, 2)
assert.equal(merged.tabs[0].active, false)
assert.equal(merged.tabs[1].cwd, '/home/user/potcar')
assert.equal(merged.tabs[1].customTitle, 'POTCARs')
assert.equal(merged.tabs[1].filePaneLinked, true)
assert.equal(merged.tabs[1].active, true)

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
})
