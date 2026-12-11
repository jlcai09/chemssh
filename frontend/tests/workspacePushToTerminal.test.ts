import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import { test } from 'node:test'

const source = readFileSync(new URL('../src/views/Workspace.vue', import.meta.url), 'utf8')
const styles = readFileSync(new URL('../src/styles.css', import.meta.url), 'utf8')

test('active companion file tab exposes push-to-terminal action whenever cwd differs', () => {
  assert.match(source, /class="file-pane-tab-sync"[\s\S]*?@click\.stop="syncActiveTerminalToFilePane"/)
  assert.match(source, /const canPushToTerminal = computed\(\(\) => \{[\s\S]*?normalizeComparablePath\(activeTerminalCwd\.value\) !== panePath/)
  assert.match(styles, /\.file-pane-tab-sync\s*\{[\s\S]*?flex: 0 0 18px/)
})
