import assert from 'node:assert/strict'
import { test } from 'node:test'
import { buildCdCommand } from '../src/utils/shellCommand.ts'

test('buildCdCommand quotes whitespace, apostrophes, and shell metacharacters literally', () => {
  assert.equal(buildCdCommand("/tmp/my folder"), "cd -- '/tmp/my folder'\n")
  assert.equal(buildCdCommand("/tmp/user's folder; $(touch /tmp/pwned)"), "cd -- '/tmp/user'\\''s folder; $(touch /tmp/pwned)'\n")
})
