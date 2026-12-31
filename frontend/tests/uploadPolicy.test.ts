import assert from 'node:assert/strict'
import { test } from 'node:test'
import { uploadFile, type FileItem } from '../src/api/files.ts'
import { filesToUploadEntries, prepareUploadEntries } from '../src/api/uploadEntries.ts'

const item = (path: string, type: FileItem['type']): FileItem => ({
  path,
  name: path.split('/').at(-1)!,
  type,
  size: null,
  mtime: '',
  extension: '',
  preview_type: type
})
const file = (name: string) => new File(['incoming'], name)

test('folder merge confirms exact existing files, not newly appearing destinations', async context => {
  const listings = new Map([
    ['/target', [item('/target/results', 'directory'), item('/target/suffix.in', 'file')]],
    ['/target/results', [item('/target/results/old.in', 'file')]]
  ])
  context.mock.method(globalThis, 'fetch', async (input: RequestInfo | URL) => {
    const path = new URL(String(input), 'http://localhost/').searchParams.get('path')!
    assert.ok(listings.has(path), path)
    return Response.json({ items: listings.get(path) })
  })
  const prompts: string[] = []
  const prepared = await prepareUploadEntries([
    { file: file('old.in'), relativePath: 'results/old.in', displayPath: 'results/old.in', rootName: 'results' },
    { file: file('new.in'), relativePath: 'results/new.in', displayPath: 'results/new.in', rootName: 'results' },
    ...filesToUploadEntries([file('fresh.in'), file('suffix.in'), file('SUFFIX.IN.NEW')])
  ], {
    targetPath: '/target',
    promptConflict: async name => {
      prompts.push(name)
      return { action: name === 'suffix.in' ? 'suffix' : 'overwrite', applyAll: false }
    }
  })
  assert.deepEqual(prompts, ['results', 'results/old.in', 'suffix.in'])
  assert.deepEqual(prepared.entries.map(({ relativePath, overwrite }) => [relativePath, overwrite]), [
    ['results/old.in', true],
    ['results/new.in', false],
    ['fresh.in', false],
    ['suffix.in.new.new', false],
    ['SUFFIX.IN.NEW', false]
  ])
})

test('multipart upload sends no overwrite unless the destination was approved', async context => {
  const policy: FormDataEntryValue[] = []
  context.mock.method(globalThis, 'fetch', async (_input: RequestInfo | URL, options: RequestInit) => {
    assert.ok(options.body instanceof FormData)
    policy.push(options.body.get('overwrite')!)
    return Response.json({ success: true })
  })
  await uploadFile('/target', file('unseen.in'))
  await uploadFile('/target', file('seen.in'), { overwrite: true })
  assert.deepEqual(policy, ['false', 'true'])
})
