import type { DynamicDisplayRule, DynamicDisplayStyle } from '../types/structure.ts'

export const DISPLAY_STYLE_CODES: Record<DynamicDisplayStyle, number> = {
  stick: 0,
  sphere: 1,
  line: 2,
  dim: 3,
  hidden: 4
}

export function isStaticDisplayRule(rule: Pick<DynamicDisplayRule, 'type'>): boolean {
  return rule.type === 'atoms'
}

export function hasActiveDynamicRules(rules: readonly DynamicDisplayRule[]): boolean {
  return rules.some(rule => rule.enabled && !isStaticDisplayRule(rule))
}

export function isLocallyEvaluableDisplayRule(rule: DynamicDisplayRule): boolean {
  if (rule.type === 'atoms' || rule.type === 'element_fixed') return true
  if (rule.type === 'slice') return !rule.expand_fragments
  return false
}

export function canEvaluateDisplayRulesLocally(rules: readonly DynamicDisplayRule[]): boolean {
  for (const rule of rules) {
    if (!rule.enabled) continue
    if (!isLocallyEvaluableDisplayRule(rule)) return false
  }
  return true
}

export interface LocalDisplayFrameInput {
  atomCount: number
  positions?: Float32Array | number[][] | null
  symbols?: readonly string[] | null
  cell?: Float32Array | number[][] | null
  fixedMask?: Uint8Array | null
  fixedIndices?: readonly number[] | null
}

function invertRowMajorCell(cell: Float32Array | number[][] | null | undefined): Float64Array | null {
  if (!cell) return null
  let m00: number
  let m01: number
  let m02: number
  let m10: number
  let m11: number
  let m12: number
  let m20: number
  let m21: number
  let m22: number
  if (cell instanceof Float32Array) {
    if (cell.length < 9) return null
    m00 = cell[0]
    m01 = cell[1]
    m02 = cell[2]
    m10 = cell[3]
    m11 = cell[4]
    m12 = cell[5]
    m20 = cell[6]
    m21 = cell[7]
    m22 = cell[8]
  } else {
    if (cell.length < 3 || !cell[0] || !cell[1] || !cell[2]) return null
    m00 = cell[0][0] ?? 0
    m01 = cell[0][1] ?? 0
    m02 = cell[0][2] ?? 0
    m10 = cell[1][0] ?? 0
    m11 = cell[1][1] ?? 0
    m12 = cell[1][2] ?? 0
    m20 = cell[2][0] ?? 0
    m21 = cell[2][1] ?? 0
    m22 = cell[2][2] ?? 0
  }
  const c00 = m11 * m22 - m12 * m21
  const c01 = m12 * m20 - m10 * m22
  const c02 = m10 * m21 - m11 * m20
  const det = m00 * c00 + m01 * c01 + m02 * c02
  if (!Number.isFinite(det) || Math.abs(det) <= 1e-12) return null
  const invDet = 1 / det
  const inv = new Float64Array([
    c00 * invDet,
    (m02 * m21 - m01 * m22) * invDet,
    (m01 * m12 - m02 * m11) * invDet,
    c01 * invDet,
    (m00 * m22 - m02 * m20) * invDet,
    (m02 * m10 - m00 * m12) * invDet,
    c02 * invDet,
    (m01 * m20 - m00 * m21) * invDet,
    (m00 * m11 - m01 * m10) * invDet
  ])
  for (let i = 0; i < 9; i += 1) {
    if (!Number.isFinite(inv[i])) return null
  }
  return inv
}

export function evaluateLocalDisplayRules(
  frame: LocalDisplayFrameInput,
  defaultStyle: DynamicDisplayStyle,
  rules: readonly DynamicDisplayRule[]
): { atomModes: Uint8Array; matchCounts: Record<string, number> } | null {
  if (!canEvaluateDisplayRulesLocally(rules)) return null

  const safeCount = Math.max(0, Math.floor(frame.atomCount))
  const defaultCode = DISPLAY_STYLE_CODES[defaultStyle] ?? 0
  const atomModes = new Uint8Array(safeCount)
  atomModes.fill(defaultCode)
  const matchCounts: Record<string, number> = {}

  let cellInvComputed = false
  let cellInv: Float64Array | null = null
  let fixedSet: Set<number> | null = null

  for (const rule of rules) {
    if (!rule.enabled) continue
    const code = DISPLAY_STYLE_CODES[rule.style] ?? 0
    let matched = 0

    if (rule.type === 'atoms') {
      const keep = new Set<number>()
      for (const idx of rule.atom_indices ?? []) {
        if (Number.isInteger(idx) && idx >= 0 && idx < safeCount) {
          keep.add(idx)
        }
      }
      if (rule.outside) {
        for (let i = 0; i < safeCount; i += 1) {
          if (!keep.has(i)) {
            atomModes[i] = code
            matched += 1
          }
        }
      } else {
        for (const idx of keep) {
          atomModes[idx] = code
          matched += 1
        }
      }
    } else if (rule.type === 'element_fixed') {
      const wantElements = rule.elements && rule.elements.length > 0 ? new Set(rule.elements) : null
      if (wantElements && (!frame.symbols || frame.symbols.length < safeCount)) {
        return null
      }
      const fixedOnly = Boolean(rule.fixed_only)
      const fixedMask = frame.fixedMask
      if (fixedOnly && !fixedMask && fixedSet === null) {
        fixedSet = new Set<number>()
        for (const idx of frame.fixedIndices ?? []) {
          if (Number.isInteger(idx) && idx >= 0 && idx < safeCount) fixedSet.add(idx)
        }
      }
      for (let i = 0; i < safeCount; i += 1) {
        if (wantElements && !wantElements.has(frame.symbols![i])) continue
        if (fixedOnly) {
          const isFixed = fixedMask ? fixedMask[i] === 1 : Boolean(fixedSet?.has(i))
          if (!isFixed) continue
        }
        atomModes[i] = code
        matched += 1
      }
    } else if (rule.type === 'slice') {
      if (rule.expand_fragments) return null
      const positions = frame.positions
      const isFlat = positions instanceof Float32Array
      if (!positions) return null
      if (isFlat ? positions.length < safeCount * 3 : positions.length < safeCount) return null

      const axis = rule.axis === 'x' ? 0 : rule.axis === 'y' ? 1 : 2
      const fractional = Boolean(rule.fractional)
      if (fractional && !cellInvComputed) {
        cellInvComputed = true
        cellInv = invertRowMajorCell(frame.cell)
      }
      const hasMin = rule.min_val !== undefined && rule.min_val !== null
      const hasMax = rule.max_val !== undefined && rule.max_val !== null
      const minVal = hasMin ? Number(rule.min_val) : -Infinity
      const maxVal = hasMax ? Number(rule.max_val) : Infinity
      const outside = Boolean(rule.outside)
      const inv = fractional ? cellInv : null

      for (let i = 0; i < safeCount; i += 1) {
        let px: number
        let py: number
        let pz: number
        if (isFlat) {
          const off = i * 3
          px = positions[off] ?? 0
          py = positions[off + 1] ?? 0
          pz = positions[off + 2] ?? 0
        } else {
          const pt = positions[i]
          px = pt?.[0] ?? 0
          py = pt?.[1] ?? 0
          pz = pt?.[2] ?? 0
        }
        const val = inv
          ? px * inv[axis] + py * inv[3 + axis] + pz * inv[6 + axis]
          : axis === 0
            ? px
            : axis === 1
              ? py
              : pz
        const inside = val >= minVal && val <= maxVal
        if (outside ? !inside : inside) {
          atomModes[i] = code
          matched += 1
        }
      }
    } else {
      return null
    }

    matchCounts[rule.id] = matched
  }

  return { atomModes, matchCounts }
}

export function normalizeAtomIndices(indices: readonly number[]): number[] {
  const unique = new Set<number>()
  for (const idx of indices) {
    if (Number.isInteger(idx) && idx >= 0) unique.add(idx)
  }
  return Array.from(unique).sort((a, b) => a - b)
}

export function sameAtomIndices(a: readonly number[] | undefined, b: readonly number[] | undefined): boolean {
  if (!a || !b || a.length !== b.length) return false
  for (let i = 0; i < a.length; i += 1) {
    if (a[i] !== b[i]) return false
  }
  return true
}

export function createDisplayRuleId(): string {
  return `rule_${Date.now().toString(36)}_${Math.random().toString(36).slice(2, 6)}`
}

export function evaluateStaticDisplayRules(
  nAtoms: number,
  defaultStyle: DynamicDisplayStyle,
  rules: readonly DynamicDisplayRule[]
): { atomModes: Uint8Array; matchCounts: Record<string, number> } {
  const safeCount = Math.max(0, Math.floor(nAtoms))
  const defaultCode = DISPLAY_STYLE_CODES[defaultStyle] ?? 0
  const atomModes = new Uint8Array(safeCount)
  atomModes.fill(defaultCode)
  const matchCounts: Record<string, number> = {}

  for (const rule of rules) {
    if (!rule.enabled || !isStaticDisplayRule(rule)) continue
    const code = DISPLAY_STYLE_CODES[rule.style] ?? 0
    const keep = new Set<number>()
    for (const idx of rule.atom_indices ?? []) {
      if (Number.isInteger(idx) && idx >= 0 && idx < safeCount) {
        keep.add(idx)
      }
    }
    let matched = 0
    if (rule.outside) {
      for (let i = 0; i < safeCount; i += 1) {
        if (!keep.has(i)) {
          atomModes[i] = code
          matched += 1
        }
      }
    } else {
      for (const idx of keep) {
        atomModes[idx] = code
        matched += 1
      }
    }
    matchCounts[rule.id] = matched
  }

  return { atomModes, matchCounts }
}

export function upsertStaticAtomRule(
  rules: readonly DynamicDisplayRule[],
  options: {
    atomIndices: readonly number[]
    style: DynamicDisplayStyle
    outside?: boolean
    idFactory?: () => string
  }
): DynamicDisplayRule[] {
  const normalized = normalizeAtomIndices(options.atomIndices)
  if (!normalized.length) return [...rules]
  const outside = Boolean(options.outside)
  const next = [...rules]

  // Only merge into the last enabled rule when it targets the exact same static selection and polarity,
  // preserving stack precedence relative to any subsequent enabled rules.
  let lastEnabledIdx = -1
  for (let i = next.length - 1; i >= 0; i -= 1) {
    if (next[i].enabled) {
      lastEnabledIdx = i
      break
    }
  }
  if (lastEnabledIdx >= 0) {
    const tail = next[lastEnabledIdx]
    if (
      isStaticDisplayRule(tail)
      && Boolean(tail.outside) === outside
      && sameAtomIndices(normalizeAtomIndices(tail.atom_indices ?? []), normalized)
    ) {
      next[lastEnabledIdx] = {
        ...tail,
        atom_indices: normalized,
        outside,
        style: options.style
      }
      return next
    }
  }

  next.push({
    id: (options.idFactory ?? createDisplayRuleId)(),
    enabled: true,
    type: 'atoms',
    style: options.style,
    atom_indices: normalized,
    outside
  })
  return next
}

export function disableHiddenDisplayRules(rules: readonly DynamicDisplayRule[]): {
  rules: DynamicDisplayRule[]
  changed: boolean
} {
  let changed = false
  const next = rules.map(rule => {
    if (rule.enabled && rule.style === 'hidden') {
      changed = true
      return { ...rule, enabled: false }
    }
    return rule
  })
  return { rules: next, changed }
}

export function summarizeAtomSelection(
  atomIndices: readonly number[] | undefined,
  symbols: readonly string[] | undefined,
  atomIndexBase: 0 | 1 = 0
): string {
  const normalized = normalizeAtomIndices(atomIndices ?? [])
  if (!normalized.length) return '-'
  if (normalized.length === 1) {
    const idx = normalized[0]
    const sym = symbols?.[idx]
    return sym ? `${sym} #${idx + atomIndexBase}` : `#${idx + atomIndexBase}`
  }
  const counts = new Map<string, number>()
  let hasSymbol = false
  for (const idx of normalized) {
    const sym = symbols?.[idx]
    if (sym) {
      hasSymbol = true
      counts.set(sym, (counts.get(sym) ?? 0) + 1)
    }
  }
  if (hasSymbol && counts.size > 0) {
    const entries = Array.from(counts.entries())
      .sort((a, b) => b[1] - a[1] || a[0].localeCompare(b[0]))
    const preview = entries
      .slice(0, 4)
      .map(([el, count]) => (count > 1 ? `${el}×${count}` : el))
      .join(', ')
    return entries.length > 4 ? `${preview}…` : preview
  }
  const preview = normalized.slice(0, 3).map(idx => `#${idx + atomIndexBase}`).join(', ')
  return normalized.length > 3 ? `${preview}…` : preview
}
