import assert from 'node:assert/strict'
import { test } from 'node:test'
import { launcherApiPrefix, resolveApiBase, scopeLauncherUrl } from '../src/api/apiBase.ts'
import { attachmentFilename } from '../src/api/downloadFilename.ts'
import { cachedRequest, clearCache } from '../src/api/requestCache.ts'

test('launcher uses the current profile prefix while standalone uses the supplied base', () => {
  const launcher = new URL('http://127.0.0.1:3000/Lab%20A/chemssh?profile_id=abc')
  assert.equal(launcherApiPrefix(launcher), '/Lab%20A/chemssh')
  assert.equal(resolveApiBase('', launcher), '/Lab%20A/chemssh')
  assert.equal(resolveApiBase('https://example.org/prefix/', launcher), 'https://example.org/prefix')
  assert.equal(resolveApiBase('', new URL('https://example.org/news/chemssh')), '')
  assert.equal(resolveApiBase('', new URL('https://example.org/test/other?profile_id=abc')), '')
})

test('only extended filenames decode percentages and malformed encodings fall back', () => {
  assert.equal(attachmentFilename('attachment; filename="100%.out"'), '100%.out')
  assert.equal(attachmentFilename('attachment; filename="result%20name.out"'), 'result%20name.out')
  assert.equal(attachmentFilename(`attachment; filename="fallback"; filename*=UTF-8''%E6%95%B0%E6%8D%AE`), '数据')
  assert.equal(attachmentFilename(`attachment; filename="fallback"; filename*=UTF-8''%GG`), 'fallback')
})

test('global and key-specific invalidation never resurrect an older listing', async () => {
  clearCache()
  clearCache('GET:list')
  let finish!: (value: string) => void
  const old = cachedRequest('GET:list', () => new Promise(resolve => { finish = resolve }))
  clearCache()
  assert.equal(await cachedRequest('GET:list', async () => 'fresh'), 'fresh')
  finish('obsolete')
  assert.equal(await old, 'obsolete')
  assert.equal(await cachedRequest('GET:list', async () => 'unexpected'), 'fresh')
})

test('the cache evicts older entries when many directories are visited', async () => {
  clearCache()
  for (let index = 0; index < 300; index++) await cachedRequest(String(index), async () => index)
  assert.equal(await cachedRequest('0', async () => 'evicted'), 'evicted')
  assert.equal(await cachedRequest('299', async () => 'unexpected'), 299)
})


test('endpoint marker follows current Launcher HTTP, WebSocket and bridge URLs only', () => {
  const page = new URL('http://127.0.0.1:3000/Lab/chemssh?profile_id=abc')
  const mark = (url: string) => scopeLauncherUrl(url, page, 'endpoint-1')
  assert.equal(mark('/Lab/chemssh/api/files/download?path=hi'), 'http://127.0.0.1:3000/Lab/chemssh/api/files/download?path=hi&launcher_auth_scope=endpoint-1')
  assert.equal(mark('ws://127.0.0.1:3000/Lab/chemssh/api/ws?launcher_auth_scope=other'),
    'ws://127.0.0.1:3000/Lab/chemssh/api/ws?launcher_auth_scope=endpoint-1')
  assert.equal(mark('/api/chemssh-bridge/icon?profile_id=abc'),
    'http://127.0.0.1:3000/api/chemssh-bridge/icon?profile_id=abc&launcher_auth_scope=endpoint-1')
  assert.equal(mark('/api/chemssh-bridge/icon?profile_id=other'), '/api/chemssh-bridge/icon?profile_id=other')
  assert.equal(mark('/Other/chemssh/api/files/download'), '/Other/chemssh/api/files/download')
  assert.equal(mark('https://example.org/api/test'), 'https://example.org/api/test')
})
