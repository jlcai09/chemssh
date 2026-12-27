import assert from 'node:assert/strict'
import { test } from 'node:test'
import type { DynamicDisplayRule } from '../src/types/structure.ts'
import {
  canEvaluateDisplayRulesLocally,
  disableHiddenDisplayRules,
  evaluateLocalDisplayRules,
  evaluateStaticDisplayRules,
  hasActiveDynamicRules,
  isLocallyEvaluableDisplayRule,
  isStaticDisplayRule,
  summarizeAtomSelection,
  upsertStaticAtomRule
} from '../src/viewer/displayRules.ts'
import {
  buildWrapBasis,
  hasUsablePeriodicCell,
  wrapPositionWithBasis
} from '../src/viewer/pbcCell.ts'

test('evaluateStaticDisplayRules applies static atom and outside rules in stack order', () => {
  const rules: DynamicDisplayRule[] = [
    { id: 'r1', enabled: true, type: 'atoms', style: 'dim', atom_indices: [0, 1, 99], outside: false },
    { id: 'r2', enabled: true, type: 'atoms', style: 'hidden', atom_indices: [1, 3], outside: true },
    { id: 'r3', enabled: true, type: 'atoms', style: 'sphere', atom_indices: [3], outside: false },
    { id: 'r4', enabled: false, type: 'atoms', style: 'line', atom_indices: [0, 1, 2, 3], outside: false }
  ]

  const { atomModes, matchCounts } = evaluateStaticDisplayRules(4, 'stick', rules)
  // atom 0: dim -> outside hidden => 4
  // atom 1: dim -> kept by outside => 3
  // atom 2: stick -> outside hidden => 4
  // atom 3: stick -> kept by outside -> sphere => 1
  assert.deepEqual(Array.from(atomModes), [4, 3, 4, 1])
  assert.deepEqual(matchCounts, { r1: 2, r2: 2, r3: 1 })
})

test('upsertStaticAtomRule merges identical tail rule but preserves precedence over intervening rules', () => {
  let seq = 0
  const idFactory = () => `id_${++seq}`

  let rules = upsertStaticAtomRule([], { atomIndices: [3, 1, 1], style: 'dim', idFactory })
  assert.equal(rules.length, 1)
  assert.deepEqual(rules[0], {
    id: 'id_1',
    enabled: true,
    type: 'atoms',
    style: 'dim',
    atom_indices: [1, 3],
    outside: false
  })

  // Same selection at tail updates style in place instead of duplicating.
  rules = upsertStaticAtomRule(rules, { atomIndices: [1, 3], style: 'line', idFactory })
  assert.equal(rules.length, 1)
  assert.equal(rules[0].style, 'line')

  // Switching outside polarity creates a distinct rule.
  rules = upsertStaticAtomRule(rules, { atomIndices: [1, 3], style: 'hidden', outside: true, idFactory })
  assert.equal(rules.length, 2)
  assert.equal(rules[1].outside, true)

  // With a dynamic rule after static rule, re-styling [1, 3] appends on top to win precedence.
  rules = [
    rules[0],
    { id: 'dyn_1', enabled: true, type: 'formula', style: 'hidden', formulas: ['H2O'] }
  ]
  rules = upsertStaticAtomRule(rules, { atomIndices: [1, 3], style: 'sphere', idFactory })
  assert.equal(rules.length, 3)
  assert.equal(rules[2].style, 'sphere')
})

test('disableHiddenDisplayRules disables enabled hidden static and dynamic rules without deleting others', () => {
  const input: DynamicDisplayRule[] = [
    { id: 's1', enabled: true, type: 'atoms', style: 'dim', atom_indices: [0] },
    { id: 's2', enabled: true, type: 'atoms', style: 'hidden', atom_indices: [1], outside: true },
    { id: 'd1', enabled: true, type: 'formula', style: 'hidden', formulas: ['H2O'] },
    { id: 'd2', enabled: false, type: 'formula', style: 'hidden', formulas: ['CO2'] }
  ]

  const first = disableHiddenDisplayRules(input)
  assert.equal(first.changed, true)
  assert.deepEqual(
    first.rules.map(r => [r.id, r.enabled]),
    [['s1', true], ['s2', false], ['d1', false], ['d2', false]]
  )

  const second = disableHiddenDisplayRules(first.rules)
  assert.equal(second.changed, false)
})

test('hasActiveDynamicRules distinguishes pure-static stacks from mixed stacks', () => {
  const staticOnly: DynamicDisplayRule[] = [
    { id: 's1', enabled: true, type: 'atoms', style: 'dim', atom_indices: [0, 1] },
    { id: 'd1', enabled: false, type: 'formula', style: 'hidden', formulas: ['H2O'] }
  ]
  assert.equal(isStaticDisplayRule(staticOnly[0]), true)
  assert.equal(isStaticDisplayRule(staticOnly[1]), false)
  assert.equal(hasActiveDynamicRules(staticOnly), false)

  const mixed: DynamicDisplayRule[] = [
    staticOnly[0],
    { ...staticOnly[1], enabled: true }
  ]
  assert.equal(hasActiveDynamicRules(mixed), true)
})

test('summarizeAtomSelection formats single atoms, element compositions, and index fallbacks', () => {
  assert.equal(summarizeAtomSelection([2], ['O', 'H', 'Pt'], 0), 'Pt #2')
  assert.equal(summarizeAtomSelection([2], ['O', 'H', 'Pt'], 1), 'Pt #3')
  assert.equal(summarizeAtomSelection([0, 1, 2], ['O', 'H', 'H'], 0), 'H×2, O')
  assert.equal(summarizeAtomSelection([0, 4, 5, 6], [], 1), '#1, #5, #6…')
  assert.equal(summarizeAtomSelection([], ['O'], 0), '-')
})

test('canEvaluateDisplayRulesLocally accepts atoms, element_fixed, and non-expanded slice only', () => {
  const localStack: DynamicDisplayRule[] = [
    { id: 'r1', enabled: true, type: 'atoms', style: 'dim', atom_indices: [0] },
    { id: 'r2', enabled: true, type: 'element_fixed', style: 'dim', elements: ['Pt'], fixed_only: true },
    { id: 'r3', enabled: true, type: 'slice', style: 'hidden', axis: 'z', min_val: 0, max_val: 5, expand_fragments: false },
    { id: 'r4', enabled: false, type: 'formula', style: 'hidden', formulas: ['H2O'] }
  ]
  assert.equal(canEvaluateDisplayRulesLocally(localStack), true)
  assert.equal(isLocallyEvaluableDisplayRule(localStack[2]), true)

  const expandedSlice: DynamicDisplayRule = {
    id: 'r5',
    enabled: true,
    type: 'slice',
    style: 'hidden',
    axis: 'z',
    min_val: 0,
    max_val: 5,
    expand_fragments: true
  }
  assert.equal(isLocallyEvaluableDisplayRule(expandedSlice), false)
  assert.equal(canEvaluateDisplayRulesLocally([...localStack, expandedSlice]), false)
  assert.equal(
    canEvaluateDisplayRulesLocally([
      ...localStack,
      { id: 'r6', enabled: true, type: 'shell', style: 'dim', radius: 3.5 }
    ]),
    false
  )
})

test('evaluateLocalDisplayRules evaluates element_fixed, Cartesian/fractional slice, and atoms in stack order', () => {
  // Triclinic cell with row-major vectors a=(10,0,0), b=(2,10,0), c=(0,0,20)
  // Atom 0: frac=(0.1, 0.2, 0.1) -> cart=(1.4, 2.0, 2.0), Pt fixed
  // Atom 1: frac=(0.5, 0.5, 0.5) -> cart=(6.0, 5.0, 10.0), O unfixed
  // Atom 2: frac=(0.8, 0.2, 0.85) -> cart=(8.4, 2.0, 17.0), H unfixed
  const positions = new Float32Array([
    1.4, 2.0, 2.0,
    6.0, 5.0, 10.0,
    8.4, 2.0, 17.0
  ])
  const cell = new Float32Array([
    10, 0, 0,
    2, 10, 0,
    0, 0, 20
  ])
  const rules: DynamicDisplayRule[] = [
    { id: 'r_fixed', enabled: true, type: 'element_fixed', style: 'dim', elements: ['Pt'], fixed_only: true },
    { id: 'r_slice_frac', enabled: true, type: 'slice', style: 'hidden', axis: 'z', min_val: 0.4, max_val: 0.6, fractional: true, outside: false, expand_fragments: false },
    { id: 'r_slice_out', enabled: true, type: 'slice', style: 'line', axis: 'x', min_val: 0, max_val: 7.0, fractional: false, outside: true, expand_fragments: false },
    { id: 'r_pin', enabled: true, type: 'atoms', style: 'sphere', atom_indices: [1], outside: false }
  ]

  const res = evaluateLocalDisplayRules(
    {
      atomCount: 3,
      positions,
      symbols: ['Pt', 'O', 'H'],
      cell,
      fixedMask: new Uint8Array([1, 0, 0])
    },
    'stick',
    rules
  )
  assert.ok(res)
  // atom 0: dim(3) from r_fixed; z_frac=0.1 not in [0.4,0.6]; x=1.4 in [0,7] -> stays 3
  // atom 1: z_frac=0.5 hidden(4), overridden by r_pin -> sphere(1)
  // atom 2: x=8.4 outside [0,7] -> line(2)
  assert.deepEqual(Array.from(res.atomModes), [3, 1, 2])
  assert.deepEqual(res.matchCounts, {
    r_fixed: 1,
    r_slice_frac: 1,
    r_slice_out: 1,
    r_pin: 1
  })

  // Missing positions for slice rule safely returns null for backend fallback.
  const fallback = evaluateLocalDisplayRules(
    { atomCount: 3, symbols: ['Pt', 'O', 'H'] },
    'stick',
    [rules[2]]
  )
  assert.equal(fallback, null)
})

test('hasUsablePeriodicCell and buildWrapBasis honor pbc flags on full-rank and singular cells', () => {
  // 1) Full-rank diagonal cell with pbc = [true, true, false]: must NOT wrap Z!
  const diagCell = new Float32Array([10, 0, 0, 0, 10, 0, 0, 0, 10])
  assert.equal(hasUsablePeriodicCell(diagCell, [true, true, false]), true)
  const slabBasis = buildWrapBasis(diagCell, [true, true, false])
  assert.ok(slabBasis)
  assert.deepEqual(slabBasis.wrapAxes, [true, true, false])
  const wrapped = wrapPositionWithBasis(11, -2, 12, slabBasis)
  assert.ok(Math.abs(wrapped[0] - 1) < 1e-5)
  assert.ok(Math.abs(wrapped[1] - 8) < 1e-5)
  assert.ok(Math.abs(wrapped[2] - 12) < 1e-5)

  // 2) Full-rank cell with tilted non-periodic c and pbc = [true, true, false]: wrap purely in-plane.
  const tiltedSlab = new Float32Array([10, 0, 0, 0, 10, 0, 3, 2, 20])
  const tiltedBasis = buildWrapBasis(tiltedSlab, [true, true, false])
  assert.ok(tiltedBasis)
  const tiltedWrapped = wrapPositionWithBasis(11, 2, 12, tiltedBasis)
  assert.ok(Math.abs(tiltedWrapped[0] - 1) < 1e-5)
  assert.ok(Math.abs(tiltedWrapped[1] - 2) < 1e-5)
  assert.ok(Math.abs(tiltedWrapped[2] - 12) < 1e-5)

  // 3) Full-rank cell with pbc = [false, false, false]: NOT periodic, no wrap basis.
  assert.equal(hasUsablePeriodicCell(diagCell, [false, false, false]), false)
  assert.equal(buildWrapBasis(diagCell, [false, false, false]), null)

  // 4) Singular rank-2 slab (c = 0) with pbc = [true, true, false]: periodic & wraps in-plane.
  const singularSlab = new Float32Array([10, 0, 0, 9, 1, 0, 0, 0, 0])
  assert.equal(hasUsablePeriodicCell(singularSlab, [true, true, false]), true)
  const singularBasis = buildWrapBasis(singularSlab, [true, true, false])
  assert.ok(singularBasis)
  assert.deepEqual(singularBasis.wrapAxes, [true, true, false])
  const singularWrapped = wrapPositionWithBasis(11, 0.5, 15, singularBasis)
  assert.ok(Math.abs(singularWrapped[2] - 15) < 1e-5)

  // 5) Singular rank-1 wire (b = c = 0) with pbc = [true, false, false]: wraps along a only.
  const wireCell = new Float32Array([6, 0, 0, 0, 0, 0, 0, 0, 0])
  assert.equal(hasUsablePeriodicCell(wireCell, [true, false, false]), true)
  const wireBasis = buildWrapBasis(wireCell, [true, false, false])
  assert.ok(wireBasis)
  const wireWrapped = wrapPositionWithBasis(7.5, 12, -8, wireBasis)
  assert.ok(Math.abs(wireWrapped[0] - 1.5) < 1e-5)
  assert.ok(Math.abs(wireWrapped[1] - 12) < 1e-5)
  assert.ok(Math.abs(wireWrapped[2] - (-8)) < 1e-5)

  // 6) Full-rank 3D periodic cell: wraps all 3 axes.
  assert.equal(hasUsablePeriodicCell(diagCell, [true, true, true]), true)
  const fullBasis = buildWrapBasis(diagCell, [true, true, true])
  assert.ok(fullBasis)
  const fullWrapped = wrapPositionWithBasis(11, -2, 12, fullBasis)
  assert.ok(Math.abs(fullWrapped[0] - 1) < 1e-5)
  assert.ok(Math.abs(fullWrapped[1] - 8) < 1e-5)
  assert.ok(Math.abs(fullWrapped[2] - 2) < 1e-5)

  // 7) Tolerance consistency between hasUsablePeriodicCell and buildWrapBasis for small-area rank-2 & rank-1 cells.
  const narrowSlab = new Float32Array([1, 0, 0, 1, 1e-6, 0, 0, 0, 1])
  assert.equal(hasUsablePeriodicCell(narrowSlab, [true, true, false]), true)
  assert.notEqual(buildWrapBasis(narrowSlab, [true, true, false]), null)
  const narrowSlab2d = [[1, 0, 0], [1, 1e-6, 0], [0, 0, 1]]
  assert.equal(hasUsablePeriodicCell(narrowSlab2d, [true, true, false]), true)

  const tinyWire = new Float32Array([1e-6, 0, 0, 0, 0, 0, 0, 0, 0])
  assert.equal(hasUsablePeriodicCell(tinyWire, [true, false, false]), true)
  assert.notEqual(buildWrapBasis(tinyWire, [true, false, false]), null)

  const degenerateSlab = new Float32Array([1, 0, 0, 1, 1e-12, 0, 0, 0, 1])
  assert.equal(hasUsablePeriodicCell(degenerateSlab, [true, true, false]), false)
  assert.equal(buildWrapBasis(degenerateSlab, [true, true, false]), null)
})
