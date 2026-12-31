import assert from 'node:assert/strict'
import { test } from 'node:test'
import {
  getAttachFailureAction,
  getTerminalAttachPauseReason,
  takePausedTerminalAttach,
  type TerminalAttachPauseReason
} from '../src/components/terminal/attachFailure.ts'

test('1013 retry exhaustion pauses instead of deleting a live session', () => {
  assert.equal(getAttachFailureAction(1013, 1, 5), 'retry')
  assert.equal(getAttachFailureAction(1013, 5, 5), 'retry')
  assert.equal(getAttachFailureAction(1013, 6, 5), 'pause')
  assert.equal(getAttachFailureAction(1006, 1, 5), 'retry')
  assert.equal(getAttachFailureAction(1000, 1, 5), 'retry')
  assert.equal(getAttachFailureAction(1006, 6, 5), 'pause')
  assert.equal(getAttachFailureAction(1008, 1, 5), 'pause')
})

function pausedTab(reason: TerminalAttachPauseReason = 'transport') {
  return {
    sessionId: 'existing-pty',
    terminal: { scrollback: ['output before network drop'] },
    socket: null as object | null,
    attachPauseReason: reason as TerminalAttachPauseReason | null,
    attachRetryCount: 6,
    connected: false,
    starting: false,
    recovering: false,
    exited: false
  }
}

test('a healthy forwarding recovery claims the same PTY without clearing the original view', () => {
  const tab = pausedTab()
  const originalTerminal = tab.terminal
  const target = takePausedTerminalAttach(tab, true)
  assert.equal(target, 'existing-pty')
  assert.equal(tab.sessionId, 'existing-pty')
  assert.equal(tab.terminal, originalTerminal)
  assert.deepEqual(tab.terminal.scrollback, ['output before network drop'])
  assert.equal(tab.attachRetryCount, 0)
  assert.equal(takePausedTerminalAttach(tab, true), null)
})

test('automatic recovery does not retry auth/busy, dead, disposed, or in-flight terminals', () => {
  assert.equal(getTerminalAttachPauseReason(1008), 'manual')
  assert.equal(getTerminalAttachPauseReason(1013), 'manual')
  assert.equal(getTerminalAttachPauseReason(1006), 'transport')
  const manual = pausedTab('manual')
  assert.equal(takePausedTerminalAttach(manual, true), null)
  assert.equal(takePausedTerminalAttach(manual, false), 'existing-pty')
  for (const state of [
    { connected: true },
    { exited: true },
    { terminal: null },
    { sessionId: null },
    { recovering: true },
    { starting: true },
    { socket: {} }
  ]) {
    assert.equal(takePausedTerminalAttach({ ...pausedTab(), ...state }, true), null)
  }
})
