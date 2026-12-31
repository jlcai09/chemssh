import assert from 'node:assert/strict'
import { test } from 'node:test'
import { isImagePreviewPath, isStructurePreviewItem, isStructurePreviewPath, isTailCandidate } from '../src/api/fileTypes.ts'

test('image selections and restored image paths skip Tail', () => {
  assert.equal(isTailCandidate({ type: 'file', name: 'plot', preview_type: 'image' }), false)
  assert.equal(isTailCandidate({ type: 'file', name: 'plot.BMP', preview_type: 'file' }), false)
  assert.equal(isImagePreviewPath('/plots/09-orbit.bmp'), true)
  assert.equal(isImagePreviewPath('C:\\plots\\plot.BMP'), true)
})

test('structure names in image filenames do not trigger structure parsing', () => {
  assert.equal(isStructurePreviewItem({ name: 'OUTCAR.bmp', preview_type: 'image' }), false)
  assert.equal(isStructurePreviewPath('/plots/OUTCAR.bmp'), false)
  assert.equal(isStructurePreviewPath('/calc/OUTCAR'), true)
})

test('mixed selection still follows the first non-image file', () => {
  const items = [
    { type: 'directory', name: 'plots', preview_type: 'directory' },
    { type: 'file', name: 'plot.bmp', preview_type: 'image' },
    { type: 'file', name: 'run.log', preview_type: 'text' }
  ] as const
  assert.equal(items.find(isTailCandidate)?.name, 'run.log')
  assert.equal(isTailCandidate({ type: 'file', name: 'OUTCAR', preview_type: 'structure' }), true)
})

test('manual LAMMPS data paths use structure mode while unsupported inputs use text', () => {
  assert.equal(isStructurePreviewPath('/calc/system.data'), true)
  for (const ext of ['mol', 'sdf', 'gen', 'gjf', 'com', 'pwi']) {
    assert.equal(isStructurePreviewPath(`/calc/geometry.${ext}`), false)
  }
})
