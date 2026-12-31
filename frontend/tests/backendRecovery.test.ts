import assert from 'node:assert/strict'
import { test } from 'node:test'
import {
  backendRecoveryEpoch, backendStatus, confirmLauncherRecovery, probeBackendHealth
} from '../src/api/backendHealth.ts'
import { createLauncherRecoveryReceiver } from '../src/api/launcherRecovery.ts'
import { takePausedTerminalAttach, type TerminalAttachPauseReason } from '../src/components/terminal/attachFailure.ts'

test('corroborated launcher hints and observed health recovery each wake paused terminals once', async t => {
  const windowProperty = Object.getOwnPropertyDescriptor(globalThis, 'window')
  Object.defineProperty(globalThis, 'window', {
    configurable: true,
    value: { setTimeout, clearTimeout }
  })
  t.after(() => {
    if (windowProperty) Object.defineProperty(globalThis, 'window', windowProperty)
    else Reflect.deleteProperty(globalThis, 'window')
  })
  let healthy = true
  t.mock.method(globalThis, 'fetch', async () => healthy
    ? Response.json({ status: 'ok' })
    : Response.json({ status: 'unavailable' }, { status: 503 }))

  // A forwarding recovery can be real even if polling missed the outage.
  const first = backendRecoveryEpoch.value
  await Promise.all([confirmLauncherRecovery(), confirmLauncherRecovery()])
  assert.equal(backendRecoveryEpoch.value, first + 1)
  assert.equal(backendStatus.value, 'online')

  // Two failed checks neither wake sessions nor lose the future recovery.
  healthy = false
  await confirmLauncherRecovery()
  assert.equal(backendRecoveryEpoch.value, first + 1)
  assert.equal(backendStatus.value, 'offline')
  healthy = true
  await Promise.all([confirmLauncherRecovery(), probeBackendHealth()])
  assert.equal(backendStatus.value, 'online')
  assert.equal(backendRecoveryEpoch.value, first + 2)
})


test('referrer-stripped short forwarding outage resumes the same paused PTY despite continuously online HTTP health', async t => {
  const windowProperty = Object.getOwnPropertyDescriptor(globalThis, 'window')
  Object.defineProperty(globalThis, 'window', { configurable: true, value: { setTimeout, clearTimeout } })
  t.after(() => {
    if (windowProperty) Object.defineProperty(globalThis, 'window', windowProperty)
    else Reflect.deleteProperty(globalThis, 'window')
  })
  let healthChecks = 0
  t.mock.method(globalThis, 'fetch', async () => {
    healthChecks++
    return Response.json({ status: 'ok' })
  })
  const parent = {} as WindowProxy
  const url = 'http://127.0.0.1:8080/chemssh?launcher_profile_id=lab&launcher_auth_scope=scope&launcher_open_seq=4'
  const receive = createLauncherRecoveryReceiver({ parent, referrer: '', currentURL: () => url, profileId: 'lab', authScope: 'scope', initialOpenSeq: 4 })
  const replies: unknown[] = []
  const event = {
    source: parent, origin: 'null',
    data: { type: 'chemssh-launcher:session-reconnected', url, profileId: 'lab', authScope: 'scope', openSeq: 5 },
    ports: [{ postMessage: (reply: unknown) => replies.push(reply) } as MessagePort]
  }
  const terminal = { scrollback: ['history before forwarding outage'] }
  const tab = {
    sessionId: 'same-pty', terminal, socket: null,
    attachPauseReason: 'transport' as TerminalAttachPauseReason | null,
    attachRetryCount: 6, connected: false, starting: false, recovering: false, exited: false
  }
  const before = backendRecoveryEpoch.value
  assert.equal(backendStatus.value, 'online')
  if (receive(event)) await confirmLauncherRecovery()
  assert.equal(backendStatus.value, 'online')
  assert.equal(backendRecoveryEpoch.value, before + 1)
  assert.equal(takePausedTerminalAttach(tab, true), 'same-pty')
  assert.equal(tab.terminal, terminal)
  assert.deepEqual(tab.terminal.scrollback, ['history before forwarding outage'])
  if (receive(event)) await confirmLauncherRecovery()
  assert.equal(backendRecoveryEpoch.value, before + 1)
  assert.equal(healthChecks, 1)
  assert.deepEqual(replies, [true, true])
})


test('acknowledged hint with two failed health checks is recovered by a later healthy poll', async t => {
  const windowProperty = Object.getOwnPropertyDescriptor(globalThis, 'window')
  Object.defineProperty(globalThis, 'window', { configurable: true, value: { setTimeout, clearTimeout } })
  t.after(() => {
    if (windowProperty) Object.defineProperty(globalThis, 'window', windowProperty)
    else Reflect.deleteProperty(globalThis, 'window')
  })
  let healthChecks = 0
  let healthy = false
  t.mock.method(globalThis, 'fetch', async () => {
    healthChecks++
    return healthy ? Response.json({ status: 'ok' }) : Response.json({ status: 'unavailable' }, { status: 503 })
  })
  const parent = {} as WindowProxy
  const url = 'http://127.0.0.1:8080/chemssh?launcher_profile_id=lab&launcher_auth_scope=scope&launcher_open_seq=4'
  const receive = createLauncherRecoveryReceiver({ parent, referrer: '', currentURL: () => url, profileId: 'lab', authScope: 'scope', initialOpenSeq: 4 })
  const replies: unknown[] = []
  const event = {
    source: parent, origin: 'null',
    data: { type: 'chemssh-launcher:session-reconnected', url, profileId: 'lab', authScope: 'scope', openSeq: 5 },
    ports: [{ postMessage: (reply: unknown) => replies.push(reply) } as MessagePort]
  }
  const terminal = { scrollback: ['history before forwarding outage'] }
  const tab = {
    sessionId: 'same-pty', terminal, socket: null,
    attachPauseReason: 'transport' as TerminalAttachPauseReason | null,
    attachRetryCount: 6, connected: false, starting: false, recovering: false, exited: false
  }
  const before = backendRecoveryEpoch.value
  assert.equal(backendStatus.value, 'online')
  if (receive(event)) await confirmLauncherRecovery()
  assert.deepEqual(replies, [true])
  assert.equal(backendStatus.value, 'offline')
  assert.equal(backendRecoveryEpoch.value, before)
  assert.equal(healthChecks, 2)
  // The Launcher stops delivering this generation once acknowledged. A normal
  // monitor poll, not another notification, is enough to recover the same PTY.
  healthy = true
  await probeBackendHealth()
  assert.equal(backendStatus.value, 'online')
  assert.equal(backendRecoveryEpoch.value, before + 1)
  assert.equal(takePausedTerminalAttach(tab, true), 'same-pty')
  assert.equal(tab.terminal, terminal)
  assert.deepEqual(tab.terminal.scrollback, ['history before forwarding outage'])
  if (receive(event)) await confirmLauncherRecovery()
  assert.equal(healthChecks, 3)
  assert.equal(backendRecoveryEpoch.value, before + 1)
})
