import assert from 'node:assert/strict'
import { test } from 'node:test'
import {
  confirmLauncherPageReady,
  createLauncherRecoveryReceiver,
  launcherParentOrigin
} from '../src/api/launcherRecovery.ts'

const parent = {} as WindowProxy
const profileId = 'lab'
const authScope = 'opaque-target-scope'
const referrer = 'http://tauri.localhost/shell'
const origin = 'http://tauri.localhost'
const currentURL = 'http://127.0.0.1:8080/lab/chemssh?profile_id=lab&launcher_auth_scope=opaque-target-scope&launcher_open_seq=4'
const data = { type: 'chemssh-launcher:session-reconnected', profileId, authScope, openSeq: 5 }

test('only a newer matching hint from the exact direct launcher parent is accepted', () => {
  const receive = createLauncherRecoveryReceiver({ parent, referrer, profileId, authScope, initialOpenSeq: 4, currentURL: () => currentURL })
  for (const rejected of [
    { source: {} as WindowProxy, origin, data },
    { source: parent, origin: 'http://other.localhost', data },
    { source: parent, origin: 'http://tauri.localhost:99', data },
    { source: parent, origin, data: { ...data, profileId: 'other' } },
    { source: parent, origin, data: { ...data, authScope: 'stale-scope' } },
    { source: parent, origin, data: { ...data, openSeq: 4 } },
    { source: parent, origin, data: { ...data, openSeq: 5.5 } }
  ]) assert.equal(receive({ ...rejected, ports: [] }), false)
  assert.equal(receive({ source: parent, origin, data, ports: [] }), true)
  assert.equal(receive({ source: parent, origin, data, ports: [] }), false)
  assert.equal(receive({ source: parent, origin, data: { ...data, openSeq: 6 }, ports: [] }), true)
})

test('unknown or opaque referrers reject unverified recovery hints', () => {
  for (const unknown of ['', 'about:blank', 'file:///launcher', 'tauri://another-app/']) {
    const receive = createLauncherRecoveryReceiver({ parent, referrer: unknown, profileId, authScope, initialOpenSeq: 0, currentURL: () => currentURL })
    assert.equal(launcherParentOrigin(unknown), '')
    assert.equal(receive({ source: parent, origin: 'null', data, ports: [] }), false)
  }
  const receive = createLauncherRecoveryReceiver({ parent, referrer: 'tauri://localhost/', profileId, authScope, initialOpenSeq: 0, currentURL: () => currentURL })
  assert.equal(receive({ source: parent, origin: 'null', data, ports: [] }), false)
  assert.equal(receive({ source: parent, origin: 'tauri://localhost', data, ports: [] }), true)
})

test('readiness probes answer the exact embedded page only via the supplied channel', () => {
  const currentURL = 'http://127.0.0.1:8080/lab/chemssh?profile_id=lab&launcher_auth_scope=scope'
  const payload = { type: 'chemssh-launcher:probe-session-page', url: currentURL }
  const replies: unknown[] = []
  const ports = [{ postMessage: (reply: unknown) => replies.push(reply) } as MessagePort]
  assert.equal(confirmLauncherPageReady({ source: parent, data: payload, ports: [] }, parent, currentURL), false)
  assert.equal(confirmLauncherPageReady({ source: {} as WindowProxy, data: payload, ports }, parent, currentURL), false)
  assert.equal(confirmLauncherPageReady({ source: parent, data: { ...payload, url: 'http://different.localhost/' }, ports }, parent, currentURL), false)
  assert.equal(confirmLauncherPageReady({ source: parent, data: payload, ports }, parent, currentURL), true)
  assert.deepEqual(replies, [true])
})


test('private generation delivery handles a referrer-stripped parent without weakening scope checks', () => {
  const receive = createLauncherRecoveryReceiver({ parent, referrer: '', profileId, authScope, initialOpenSeq: 4, currentURL: () => currentURL })
  const replies: unknown[] = []
  const ports = [{ postMessage: (reply: unknown) => replies.push(reply) } as MessagePort]
  const event = { source: parent, origin: 'null', data: { ...data, url: currentURL }, ports }
  for (const rejected of [
    { ...event, source: {} as WindowProxy },
    { ...event, ports: [] },
    { ...event, data: { ...event.data, url: undefined } },
    { ...event, data: { ...event.data, url: currentURL + '&changed=1' } },
    { ...event, data: { ...event.data, authScope: 'foreign' } },
    { ...event, data: { ...event.data, profileId: 'foreign' } },
    { ...event, data: { ...event.data, openSeq: 4 } },
  ]) assert.equal(receive(rejected), false)
  assert.deepEqual(replies, [])
  assert.equal(receive(event), true)
  assert.equal(receive(event), false)
  assert.equal(receive({ ...event, data: { ...event.data, openSeq: 6 } }), true)
  assert.equal(receive(event), false)
  assert.deepEqual(replies, [true, true, true])

  const strictReceive = createLauncherRecoveryReceiver({ parent, referrer, profileId, authScope, initialOpenSeq: 4, currentURL: () => currentURL })
  assert.equal(strictReceive(event), false)
  assert.equal(strictReceive({ ...event, origin: 'http://foreign.localhost' }), false)
  assert.equal(strictReceive({ ...event, origin }), true)
  const opaqueTauri = createLauncherRecoveryReceiver({ parent, referrer: 'tauri://localhost/', profileId, authScope, initialOpenSeq: 4, currentURL: () => currentURL })
  assert.equal(opaqueTauri(event), true)
})
