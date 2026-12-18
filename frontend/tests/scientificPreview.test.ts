import assert from 'node:assert/strict'
import { test } from 'node:test'
import { scientificPreviewKind } from '../src/api/fileTypes.ts'
import { buildIsosurface } from '../src/viewer/isosurface.ts'
import { initialLevel, modeDisplacement, volumeCorners } from '../src/viewer/scientificData.ts'

const metadata = {
  format: 'cube', periodic: false, source_shape: [3, 2, 2], shape: [3, 2, 2],
  axes: [[0, 0.25, 1], [0, 1], [0, 1]], origin: [-2, 3, 1],
  cell: [[4, 0, 0], [1, 2, 0], [0, 0, 3]], symbols: [], positions: [], min: -1, max: 1
}
const volume = { metadata, values: new Float32Array([-1, -1, -1, -1, 0, 0, 0, 0, 1, 1, 1, 1]) }

test('canvas prefers grid metadata and ignores image names and text sidecars', () => {
  assert.equal(scientificPreviewKind('plot', 'file', 'vasp-density'), 'volume')
  assert.equal(scientificPreviewKind('OUTCAR.2', 'structure'), 'frequencies')
  assert.equal(scientificPreviewKind('OUTCAR', 'structure', 'vasp'), 'frequencies')
  assert.equal(scientificPreviewKind('OUTCAR.png', 'image'), null)
  assert.equal(scientificPreviewKind('CHGCAR.py', 'text'), null)
  for (const name of ['CHGCAR_diff', 'CHGDIFF', 'orbital.cub', 'test.cube', 'PARCHG.0001', 'LOCPOT', 'ELFCAR']) {
    assert.equal(scientificPreviewKind(name), 'volume')
  }
})

test('signed contours use nonuniform samples, skew axes and the Cube origin', () => {
  assert.deepEqual(volumeCorners(metadata)[7], [3, 5, 4])
  for (const level of [-0.5, 0.5]) {
    const mesh = buildIsosurface(volume, level)
    assert.equal(mesh.positive, level > 0)
    assert.equal(mesh.indices.length, 6)
    assert.equal(new Set(mesh.indices).size, 4)
    assert.equal(mesh.positions.length, 12)
    for (let offset = 0; offset < mesh.positions.length; offset += 3) {
      const [column, row, layer] = mesh.positions.slice(offset, offset + 3)
      assert.equal(column - (row - 3) / 2, level > 0 ? 0.5 : -1.5)
      assert.ok(layer === 1 || layer === 4)
    }
  }
  assert.equal(buildIsosurface(volume, 2).indices.length, 0)
  assert.throws(() => buildIsosurface({ metadata, values: new Float32Array() }, 1), /dimensions/)
})

test('initial value stays inside a one-sided field or both lobes of a signed field', () => {
  assert.equal(initialLevel(metadata), 0.1)
  assert.equal(initialLevel({ ...metadata, min: -11, max: -1 }), 2)
  assert.equal(initialLevel({ ...metadata, min: 1, max: 11 }), 2)
  assert.equal(initialLevel({ ...metadata, format: 'vasp-elf' }), 0.7)
})

test('mode animation scales by peak displacement and preserves relative direction', () => {
  const mode = { index: 3, imaginary: true, thz: 2, cm: 66, mev: 8, positions: [[0, 0, 0], [1, 0, 0]] }
  assert.equal(modeDisplacement(mode), null)
  const displace = modeDisplacement({ ...mode, vectors: [[2, 0, 0], [-1, 0, 0]] })
  assert.ok(displace)
  assert.deepEqual([...displace(0.5)], [0.5, 0, 0, 0.75, 0, 0])
  assert.deepEqual([...displace(-0.5)], [-0.5, 0, 0, 1.25, 0, 0])
  assert.deepEqual([...displace(0)], mode.positions.flat())
})
