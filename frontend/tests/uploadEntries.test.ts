import assert from 'node:assert/strict'
import { test } from 'node:test'
import {
  normalizeUploadRelativePath,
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
