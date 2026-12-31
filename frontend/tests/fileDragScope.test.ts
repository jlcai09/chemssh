import assert from 'node:assert/strict'
import { test } from 'node:test'
import { CHEMSSH_FILE_DRAG_MIME, CHEMSSH_FILE_PATHS_MIME, createChemSSHFileDragPayload, readChemSSHFileDrag } from '../src/api/fileDrag.ts'
import { setCurrentWorkspaceScope } from '../src/api/workspaceScope.ts'

test('internal drops reject the same path when Profile, endpoint, or workspace differs', () => {
  const fakeWindow = {
    location: new URL('http://127.0.0.1/LabA/chemssh?profile_id=a'),
    __CHEMSSH_AUTH_SCOPE__: 'endpoint-a'
  }
  const original = globalThis.window
  Object.defineProperty(globalThis, 'window', { value: fakeWindow, configurable: true })
  const workspace = { key: 'w1', label: 'user|host-a|/workspace', workspaceRoot: '/workspace', allowOutsideRoot: false }
  const map = new Map<string, string>()
  const transfer = { getData: (mime: string) => map.get(mime) ?? '' } as unknown as DataTransfer
  try {
    setCurrentWorkspaceScope(workspace)
    const payload = createChemSSHFileDragPayload([{
      path: '/workspace/same.txt', name: 'same.txt', type: 'file', size: 1, mtime: '', extension: 'txt', preview_type: 'text'
    }])
    map.set(CHEMSSH_FILE_DRAG_MIME, JSON.stringify(payload))
    map.set(CHEMSSH_FILE_PATHS_MIME, JSON.stringify(payload.paths))
    assert.ok(readChemSSHFileDrag(transfer))
    fakeWindow.location = new URL('http://127.0.0.1/LabB/chemssh?profile_id=b')
    assert.equal(readChemSSHFileDrag(transfer), null)
    fakeWindow.location = new URL('http://127.0.0.1/LabA/chemssh?profile_id=a')
    fakeWindow.__CHEMSSH_AUTH_SCOPE__ = 'endpoint-a-replaced'
    assert.equal(readChemSSHFileDrag(transfer), null)
    fakeWindow.__CHEMSSH_AUTH_SCOPE__ = 'endpoint-a'
    setCurrentWorkspaceScope({ ...workspace, key: 'w2', label: 'user|host-a|/other', workspaceRoot: '/other' })
    assert.equal(readChemSSHFileDrag(transfer), null)
    setCurrentWorkspaceScope(workspace)
    map.delete(CHEMSSH_FILE_DRAG_MIME)
    assert.equal(readChemSSHFileDrag(transfer), null)
  } finally {
    setCurrentWorkspaceScope(null)
    Object.defineProperty(globalThis, 'window', { value: original, configurable: true })
  }
})
