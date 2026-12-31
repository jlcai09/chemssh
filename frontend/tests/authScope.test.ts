import assert from 'node:assert/strict'
import { test } from 'node:test'
import { getAuthToken, setAuthToken } from '../src/api/http.ts'

test('explicit replacement token beats injection and is isolated per profile', () => {
  const store = new Map<string, string>()
  const fakeWindow = {
    location: new URL('http://127.0.0.1/LabA/chemssh?profile_id=a'),
    __CHEMSSH_TOKEN__: 'bootstrap-a',
    __CHEMSSH_AUTH_SCOPE__: 'endpoint-a',
    sessionStorage: {
      getItem: (key: string) => store.get(key) ?? null,
      setItem: (key: string, value: string) => store.set(key, value),
      removeItem: (key: string) => store.delete(key)
    }
  }
  const original = globalThis.window
  Object.defineProperty(globalThis, 'window', { value: fakeWindow, configurable: true })
  try {
    assert.equal(getAuthToken(), 'bootstrap-a')
    setAuthToken('manual-a')
    assert.equal(getAuthToken(), 'manual-a')
    fakeWindow.location = new URL('http://127.0.0.1/LabB/chemssh?profile_id=b')
    fakeWindow.__CHEMSSH_TOKEN__ = 'bootstrap-b'
    fakeWindow.__CHEMSSH_AUTH_SCOPE__ = 'endpoint-b'
    assert.equal(getAuthToken(), 'bootstrap-b')
    setAuthToken('manual-b')
    assert.equal(getAuthToken(), 'manual-b')
    fakeWindow.location = new URL('http://127.0.0.1/LabA/chemssh?profile_id=a')
    fakeWindow.__CHEMSSH_AUTH_SCOPE__ = 'endpoint-a'
    assert.equal(getAuthToken(), 'manual-a')
    fakeWindow.__CHEMSSH_AUTH_SCOPE__ = 'endpoint-a-replaced'
    fakeWindow.__CHEMSSH_TOKEN__ = 'bootstrap-new-a'
    assert.equal(getAuthToken(), 'bootstrap-new-a')
    setAuthToken('manual-new-a')
    setAuthToken(null)
    assert.equal(getAuthToken(), null)
    assert.equal(store.get('chemssh.token.v1:profile:b:endpoint-b'), 'manual-b')
    assert.equal(store.get('chemssh.token.v1:profile:a:endpoint-a'), 'manual-a')
    assert.equal(store.has('chemssh.token.v1:profile:a:endpoint-a-replaced'), false)
  } finally {
    Object.defineProperty(globalThis, 'window', { value: original, configurable: true })
  }
})

test('legacy Launcher scope neither reads nor persists an old profile-only token', () => {
  const fakeWindow = {
    location: new URL('http://127.0.0.1/Legacy/chemssh?profile_id=legacy'),
    __CHEMSSH_TOKEN__: 'legacy-bootstrap',
    sessionStorage: {
      getItem: () => { throw new Error('unexpected unsafe storage read') },
      setItem: () => { throw new Error('unexpected unsafe storage write') },
      removeItem: () => { throw new Error('unexpected unsafe storage write') }
    }
  }
  const original = globalThis.window
  Object.defineProperty(globalThis, 'window', { value: fakeWindow, configurable: true })
  try {
    assert.equal(getAuthToken(), 'legacy-bootstrap')
    setAuthToken('legacy-session')
    assert.equal(getAuthToken(), 'legacy-session')
    setAuthToken(null)
  } finally {
    Object.defineProperty(globalThis, 'window', { value: original, configurable: true })
  }
})
