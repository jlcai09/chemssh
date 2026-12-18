import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import { createRequire } from 'node:module'
import { test } from 'node:test'
import { runInNewContext } from 'node:vm'
import * as scope from '../src/api/workspaceScope.ts'

const ts = createRequire(import.meta.url)('typescript')
function compile(source: string) {
  return ts.transpileModule(source, {
    compilerOptions: { module: ts.ModuleKind.CommonJS, target: ts.ScriptTarget.ES2020 }
  }).outputText
}
const bridgeScript = compile(readFileSync(new URL('../src/api/launcherBridge.ts', import.meta.url), 'utf8'))
const component = readFileSync(new URL('../src/components/FileOpenActions.vue', import.meta.url), 'utf8')
const menuScript = compile(component.match(/<script setup lang="ts">([\s\S]*?)<\/script>/)![1] + '\nexports.open = open')

function menu(allowed: boolean, rejected = false) {
  const props = {
    item: { type: 'file', path: '/data/sample 1.xyz', preview_type: 'structure' },
    capabilities: {
      enabled: true, features: { open_default: true, open_text: true },
      endpoints: { open: '/api/chemssh-bridge/open', open_text: '/api/chemssh-bridge/open-text' }
    }
  }
  const events: string[] = []
  const bridge = {}
  const http = {
    API_BASE: '', authHeaders: () => new Headers(), ApiError: Error,
    fetchWithAuthRetry: async (url: string, options: RequestInit) => {
      assert.equal(options.method, 'POST')
      assert.deepEqual(JSON.parse(String(options.body)), { path: props.item.path })
      events.push(url)
      return rejected ? Response.json({ error: 'denied' }, { status: 403 }) : Response.json({ ok: true })
    }
  }
  runInNewContext(bridgeScript, { exports: bridge, FormData, require: (name: string) => name === './http' ? http : scope })
  const modules: Record<string, unknown> = {
    '../api/launcherBridge': bridge,
    '../stores/system': { useSystemStore: () => ({ systemInfo: { workspace_root: '/work', allow_outside_root: allowed } }) },
    '../i18n': { t: (key: string) => key },
    'element-plus': { ElMessage: { success: () => events.push('success'), error: () => events.push('error') } }
  }
  const actions = {} as { open: (mode: 'default' | 'text') => Promise<void> }
  runInNewContext(menuScript, {
    exports: actions, require: (name: string) => modules[name], defineProps: () => props,
    defineEmits: () => (event: string) => events.push(event)
  })
  return { actions, props, events }
}

test('local app and text actions send distinct requests for an allowed external file', async () => {
  const { actions, events } = menu(true)
  await actions.open('default')
  await actions.open('text')
  assert.deepEqual(events, ['close', '/api/chemssh-bridge/open', 'success', 'close', '/api/chemssh-bridge/open-text', 'success'])
})

test('launcher rejection reports failure without opening an internal tab', async () => {
  const { actions, props, events } = menu(false, true)
  props.item.path = '/work/input.xyz'
  await actions.open('default')
  assert.deepEqual(events, ['close', '/api/chemssh-bridge/open', 'error'])
})

test('restricted paths or unavailable bridge use the explicitly labelled preview action', async () => {
  const { actions, props, events } = menu(false)
  await actions.open('default')
  props.item.path = '/work/input.xyz'
  props.capabilities.enabled = false
  await actions.open('default')
  assert.deepEqual(events, ['close', 'preview', 'close', 'preview'])
})
