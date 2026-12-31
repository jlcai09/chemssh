import assert from 'node:assert/strict'
import test from 'node:test'
import {
  createTerminalRecoveryStore,
  terminalRecoveryScope
} from '../src/components/terminal/sessionRecovery.ts'
import type { RecoverableTerminalTab } from '../src/components/terminal/sessionRecovery.ts'

function store(seed?: Map<string, string>) {
  const data = new Map(seed)
  return {
    data,
    getItem: (key: string) => data.get(key) ?? null,
    setItem: (key: string, value: string) => void data.set(key, value)
  }
}

const scope = (profile = 'first', auth = 'scope-a', workspace = '/tmp/work', panel = 'workspace') =>
  terminalRecoveryScope('http://localhost:8010', '/server/chemssh', profile, auth, 'client_a', workspace, panel)

const tab: RecoverableTerminalTab = {
  sessionId: 'term_first',
  binding: {
    tabId: 'terminal_tab_1',
    title: 'Job',
    cwd: '/tmp/work',
    syncMode: 'off',
    boundFileManagerId: null,
    active: true
  }
}

test('repeated reloads recover the same IDs, active tab and order in the same browser tab', () => {
  const storage = store()
  const other = { ...tab, sessionId: 'term_second', binding: { ...tab.binding, tabId: 'terminal_tab_2', active: false } }
  const open = createTerminalRecoveryStore(storage, false)
  open.write(scope(), [tab, other])
  for (let i = 0; i < 6; i += 1) {
    const reload = createTerminalRecoveryStore(storage, true)
    assert.deepEqual(reload.read(scope()), [tab, other])
    reload.write(scope(), reload.read(scope()))
  }
})

test('new tabs do not adopt their opener copy or another workspace/profile/window', () => {
  const storage = store()
  createTerminalRecoveryStore(storage, false).write(scope(), [tab])
  const duplicate = store(storage.data)
  assert.deepEqual(createTerminalRecoveryStore(duplicate, false).read(scope()), [])
  assert.deepEqual(createTerminalRecoveryStore(duplicate, true).read(scope()), [])

  const reload = createTerminalRecoveryStore(storage, true)
  assert.deepEqual(reload.read(scope()), [tab])
  assert.deepEqual(reload.read(scope('other')), [])
  assert.deepEqual(reload.read(scope('first', 'changed-target')), [])
  assert.deepEqual(reload.read(scope('first', 'scope-a', '/tmp/other')), [])
  assert.deepEqual(reload.read(scope('first', 'scope-a', '/tmp/work', 'canvas')), [])
})

test('closing a panel discards only its own recoverable IDs', () => {
  const storage = store()
  const mounted = createTerminalRecoveryStore(storage, false)
  const canvas = scope('first', 'scope-a', '/tmp/work', 'canvas')
  mounted.write(scope(), [tab])
  mounted.write(canvas, [tab])
  mounted.write(canvas, [])
  const reload = createTerminalRecoveryStore(storage, true)
  assert.deepEqual(reload.read(scope()), [tab])
  assert.deepEqual(reload.read(canvas), [])
})
