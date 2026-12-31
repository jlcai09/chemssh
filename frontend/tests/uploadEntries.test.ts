import assert from 'node:assert/strict'
import { test } from 'node:test'
import {
  normalizeUploadRelativePath,
  findUploadPathCollision,
  sanitizeRelativePath
} from '../src/api/uploadPath.ts'

test('repairs unsupported characters in all path segments and preserves hierarchy', () => {
  assert.equal(normalizeUploadRelativePath('项目 名称/结构 文件(最终).xsd'), 'item/item.xsd')
})

test('uses deterministic safe fallbacks for empty, dot-only, and reserved-looking segments', () => {
  assert.equal(normalizeUploadRelativePath('、、、/..'), 'item')
  assert.equal(normalizeUploadRelativePath('.../file name.txt'), 'item/file_name.txt')
  assert.equal(sanitizeRelativePath('../safe/./file'), 'safe/file')
})

const destination = (originalPath: string) => ({ originalPath, relativePath: normalizeUploadRelativePath(originalPath) })

test('rejects normalized collisions between files, folders and an ancestor file', () => {
  assert.equal(findUploadPathCollision(['a b.txt', 'a_b.txt'].map(destination)), 'a_b.txt')
  assert.equal(findUploadPathCollision(['a b/x.txt', 'a_b/y.txt'].map(destination)), 'a_b')
  assert.equal(findUploadPathCollision(['root/file', 'root/file/data.txt'].map(destination)), 'root/file')
  assert.equal(findUploadPathCollision(['root/x y.txt', 'root/x_y.txt'].map(destination)), 'root/x_y.txt')
  assert.equal(findUploadPathCollision(['root/a.txt', 'root/b.txt'].map(destination)), undefined)
})

test('rejects same-batch case aliases of files and directory components portably', () => {
  assert.equal(findUploadPathCollision(['Run.in', 'run.in'].map(destination)), 'run.in')
  assert.equal(findUploadPathCollision(['Results/A.in', 'results/B.in'].map(destination)), 'results')
  assert.equal(findUploadPathCollision(['Results/A.in', 'Results/B.in'].map(destination)), undefined)
})
