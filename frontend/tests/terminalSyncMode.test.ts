import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import { test } from 'node:test'

const source = readFileSync(new URL('../src/components/terminal/TerminalPanel.vue', import.meta.url), 'utf8')

test('file-manager and bound-directory sync paths use the silent-cd setting router', () => {
  assert.match(source, /function syncTabCwdToPath\(tab: TerminalTab, path: string\)[\s\S]*?if \(silentCdMode\.value\) \{\s*sendTabSyncCwd\(tab, path\)/)
  assert.match(source, /sendTabInput\(tab, buildCdCommand\(path\)\)/)
  assert.match(source, /watch\(\s*\(\) => props\.currentFileManagerPath[\s\S]*?syncTabCwdToPath\(tab, path\)/)
  assert.match(source, /function syncTabCwd\(tabId: string, path: string\): boolean \{[\s\S]*?syncTabCwdToPath\(tab, path\)/)
})
