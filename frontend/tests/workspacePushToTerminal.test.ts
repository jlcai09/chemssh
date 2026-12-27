import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import { test } from 'node:test'

const source = readFileSync(new URL('../src/views/Workspace.vue', import.meta.url), 'utf8')
const styles = readFileSync(new URL('../src/styles.css', import.meta.url), 'utf8')

test('unified session path bar exposes sync pill plus pull/push actions whenever cwd differs', () => {
  assert.match(source, /class="path-link-pill"[\s\S]*?@click="toggleSessionLink\(\)"/)
  assert.match(source, /class="path-link-button path-push-terminal"[\s\S]*?@click="syncActiveTerminalToFilePane"/)
  assert.match(source, /const canPushToTerminal = computed\(\(\) => \{[\s\S]*?normalizeComparablePath\(activeTerminalCwd\.value\) !== panePath/)
  assert.match(source, /class="session-view-switch"[\s\S]*?setSessionViewMode\('both'\)[\s\S]*?setSessionViewMode\('terminal'\)[\s\S]*?setSessionViewMode\('files'\)/)
  assert.match(styles, /\.path-link-pill\s*\{[\s\S]*?white-space: nowrap/)
  assert.match(styles, /\.workspace-session-header \.terminal-tabs\.is-session-tabbar\s*\{/)
})
