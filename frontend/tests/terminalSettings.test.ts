import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import { createRequire } from 'node:module'
import { test } from 'node:test'
import { runInNewContext } from 'node:vm'
import ts from 'typescript'
import type { ClientPreferences } from '../src/types/canvasBoard'

const requireModule = createRequire(import.meta.url)

function loadModule<T>(path: string, dependencies: Record<string, unknown>, window: { localStorage: object }): T {
  const source = readFileSync(new URL(path, import.meta.url), 'utf8')
  const { outputText } = ts.transpileModule(source, {
    compilerOptions: { module: ts.ModuleKind.CommonJS, target: ts.ScriptTarget.ES2020 }
  })
  const exports = {}
  runInNewContext(outputText, {
    exports,
    window,
    localStorage: window.localStorage,
    URLSearchParams,
    require: (name: string) => dependencies[name] ?? requireModule(name)
  })
  return exports as T
}

test('terminal startup settings persist to server preferences and isolate Launcher profiles', async () => {
  const root = '/home/user'
  const legacyKey = JSON.stringify(['chemssh.terminal.startup', 'client_test', root])
  const local = new Map([
    ['chemssh.clientId.v1', 'client_test'],
    [legacyKey, JSON.stringify({ shell: 'bash', startup_command: 'echo legacy' })]
  ])
  const window = {
    location: { search: '?profile_id=alpha' },
    localStorage: {
      getItem: (key: string) => local.get(key) ?? null,
      setItem: (key: string, value: string) => local.set(key, value),
      removeItem: (key: string) => local.delete(key)
    },
    clearTimeout: () => {},
    setTimeout: (callback: () => void) => { void callback; return 1 }
  }
  const writes: ClientPreferences[] = []
  const scope = loadModule('../src/api/workspaceScope.ts', {}, window)
  const preferences = loadModule<typeof import('../src/api/clientPreferences')>(
    '../src/api/clientPreferences.ts',
    {
      './workspaceScope': scope,
      './clientCache': {
        loadClientCache: async () => ({ preferences: { version: 1 } }),
        saveClientPreferences: async (value: ClientPreferences) => {
          writes.push(JSON.parse(JSON.stringify(value)))
        }
      }
    },
    window
  )
  const client = loadModule('../src/api/clientSession.ts', { './launcherBridge': {} }, window)
  const { readStartup, saveStartup } = loadModule<typeof import('../src/components/terminal/startup')>(
    '../src/components/terminal/startup.ts',
    { '../../api/clientSession': client, '../../api/clientPreferences': preferences },
    window
  )

  assert.equal(readStartup(root).startup_command, undefined)
  assert.equal(readStartup(root).apply_to_tmux, undefined)
  await saveStartup(root, 'fish', 'echo alpha', true)
  assert.equal(writes.length, 1)
  assert.equal(writes[0].terminal?.startup?.alpha?.shell, 'fish')
  assert.equal(writes[0].terminal?.startup?.alpha?.startupCommand, 'echo alpha')
  assert.equal(writes[0].terminal?.startup?.alpha?.applyToTmux, true)
  assert.equal(preferences.getClientPreferences().terminal?.startup?.alpha?.shell, 'fish')
  window.location.search = '?profile_id=beta'
  assert.equal(readStartup(root).shell, undefined)
  assert.equal(readStartup(root).startup_command, undefined)
  await saveStartup(root, 'zsh', 'echo beta')

  window.location.search = '?profile_id=%20alpha%20&launcher_open_seq=2'
  assert.equal(readStartup(root).shell, 'fish')
  assert.equal(readStartup(root).startup_command, 'echo alpha')
  assert.equal(readStartup(root).apply_to_tmux, true)
  await saveStartup(root, '', '')
  assert.equal(readStartup(root).startup_command, undefined)
  assert.equal(writes.length, 3)
  assert.equal(writes[2].terminal?.startup?.alpha, undefined)
  assert.equal(writes[2].terminal?.startup?.beta?.startupCommand, 'echo beta')
  window.location.search = '?profile_id=beta'
  assert.equal(readStartup(root).startup_command, 'echo beta')
  assert.equal(readStartup(root).apply_to_tmux, undefined)
  window.location.search = ''
  assert.equal(readStartup(root).startup_command, 'echo legacy')
  assert.equal(readStartup(root).apply_to_tmux, undefined)
  await saveStartup(root, '', '', true)
  assert.equal(readStartup(root).apply_to_tmux, true)
  await saveStartup(root, '', '')
  assert.equal(readStartup(root).apply_to_tmux, undefined)
  assert.equal(local.has(legacyKey), false)
  assert.equal(writes.length, 5)
  assert.equal(writes[4].terminal?.startup?.direct, undefined)
  assert.equal(writes[4].terminal?.startup?.beta?.startupCommand, 'echo beta')
})

test('mounted terminal settings follow delayed hydration without saving it back', async () => {
  const local = new Map([['chemssh.terminal.autoCopySelection', 'true']])
  let pendingSave: (() => void) | undefined
  let completeLoad!: (cache: { preferences: ClientPreferences }) => void
  const load = new Promise<{ preferences: ClientPreferences }>(resolve => { completeLoad = resolve })
  const writes: ClientPreferences[] = []
  const window = {
    localStorage: {
      getItem: (key: string) => local.get(key) ?? null,
      setItem: (key: string, value: string) => local.set(key, value)
    },
    clearTimeout: () => { pendingSave = undefined },
    setTimeout: (callback: () => void) => { pendingSave = callback; return 1 }
  }
  const scope = loadModule('../src/api/workspaceScope.ts', {}, window)
  const preferences = loadModule<typeof import('../src/api/clientPreferences')>(
    '../src/api/clientPreferences.ts',
    {
      './workspaceScope': scope,
      './clientCache': {
        loadClientCache: () => load,
        saveClientPreferences: async (value: ClientPreferences) => { writes.push(value) }
      }
    },
    window
  )
  const { useTerminalSettings } = loadModule<typeof import('../src/composables/useTerminalSettings')>(
    '../src/composables/useTerminalSettings.ts', { '../api/clientPreferences': preferences }, window
  )

  const loading = preferences.loadClientPreferencesState()
  const workspace = useTerminalSettings()
  const canvas = useTerminalSettings()
  assert.equal(workspace.autoCopySelection.value, true)
  assert.equal(workspace.refreshFileManagerAfterCommand.value, false)
  assert.equal(workspace.silentCdMode.value, false)
  assert.equal(canvas.autoCopySelection.value, true)
  completeLoad({ preferences: { version: 1, terminal: { autoCopySelection: false, refreshFileManagerAfterCommand: true, silentCdMode: true } } })
  await loading

  assert.equal(workspace.autoCopySelection.value, false)
  assert.equal(workspace.refreshFileManagerAfterCommand.value, true)
  assert.equal(workspace.silentCdMode.value, true)
  assert.equal(canvas.autoCopySelection.value, false)
  assert.equal(canvas.refreshFileManagerAfterCommand.value, true)
  assert.equal(canvas.silentCdMode.value, true)
  assert.equal(pendingSave, undefined)
  assert.equal(writes.length, 0)

  workspace.autoCopySelection.value = true
  assert.equal(canvas.autoCopySelection.value, true)
  assert.equal(typeof pendingSave, 'function')
  ;(pendingSave as (() => void) | undefined)?.()
  assert.equal(writes.length, 1)
  assert.equal(writes[0].terminal?.autoCopySelection, true)
  assert.equal(writes[0].terminal?.refreshFileManagerAfterCommand, true)
  workspace.silentCdMode.value = false
  assert.equal(canvas.silentCdMode.value, false)
  assert.equal(local.get('chemssh.terminal.silentCdMode'), 'false')
  ;(pendingSave as (() => void) | undefined)?.()
  assert.equal(writes.length, 2)
  assert.equal(writes[1].terminal?.silentCdMode, false)
})
