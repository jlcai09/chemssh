export interface WrapBasis {
  basis: Float32Array
  inverse: Float32Array
  wrapAxes: [boolean, boolean, boolean]
}

const CELL_EPS = 1e-10

function toCellFloat32(cell: Float32Array | number[][] | undefined): Float32Array | null {
  if (!cell) return null
  if (cell instanceof Float32Array) {
    return cell.length >= 9 ? cell : null
  }
  if (cell.length < 3) return null
  const flat = new Float32Array(9)
  for (let k = 0; k < 3; k += 1) {
    const row = cell[k]
    if (!row || row.length < 3) return null
    flat[k * 3] = row[0] ?? 0
    flat[k * 3 + 1] = row[1] ?? 0
    flat[k * 3 + 2] = row[2] ?? 0
  }
  return flat
}

export function invertCellMatrix(cell: Float32Array): Float32Array | null {
  if (cell.length < 9) return null
  const a = cell[0] ?? 0
  const b = cell[1] ?? 0
  const c = cell[2] ?? 0
  const d = cell[3] ?? 0
  const e = cell[4] ?? 0
  const f = cell[5] ?? 0
  const g = cell[6] ?? 0
  const h = cell[7] ?? 0
  const i = cell[8] ?? 0
  const det = a * (e * i - f * h) - b * (d * i - f * g) + c * (d * h - e * g)
  if (!Number.isFinite(det) || Math.abs(det) <= CELL_EPS) return null
  const invDet = 1 / det
  const inv = new Float32Array([
    (e * i - f * h) * invDet,
    (c * h - b * i) * invDet,
    (b * f - c * e) * invDet,
    (f * g - d * i) * invDet,
    (a * i - c * g) * invDet,
    (c * d - a * f) * invDet,
    (d * h - e * g) * invDet,
    (b * g - a * h) * invDet,
    (a * e - b * d) * invDet
  ])
  for (let k = 0; k < 9; k += 1) {
    if (!Number.isFinite(inv[k])) return null
  }
  return inv
}

export function hasUsableCell(cell: Float32Array | number[][] | undefined): boolean {
  const flat = toCellFloat32(cell)
  return flat ? invertCellMatrix(flat) !== null : false
}

export function hasUsablePeriodicCell(
  cell: Float32Array | number[][] | undefined,
  pbc?: boolean[]
): boolean {
  if (!cell || !pbc || pbc.length < 3) return false
  const flat = toCellFloat32(cell)
  if (!flat) return false
  return buildWrapBasis(flat, pbc) !== null
}

export function buildWrapBasis(cell: Float32Array, pbc?: boolean[]): WrapBasis | null {
  if (cell.length < 9) return null
  const pbcFlags: [boolean, boolean, boolean] =
    pbc && pbc.length >= 3
      ? [Boolean(pbc[0]), Boolean(pbc[1]), Boolean(pbc[2])]
      : [true, true, true]

  const rows: Array<[number, number, number]> = [
    [cell[0] ?? 0, cell[1] ?? 0, cell[2] ?? 0],
    [cell[3] ?? 0, cell[4] ?? 0, cell[5] ?? 0],
    [cell[6] ?? 0, cell[7] ?? 0, cell[8] ?? 0]
  ]
  const active: number[] = []
  for (let k = 0; k < 3; k += 1) {
    if (!pbcFlags[k]) continue
    const r = rows[k]
    const norm = Math.hypot(r[0], r[1], r[2])
    if (!Number.isFinite(norm) || norm <= CELL_EPS) return null
    active.push(k)
  }
  if (active.length === 0) return null

  if (active.length === 3) {
    const fullInv = invertCellMatrix(cell)
    if (!fullInv) return null
    return { basis: cell, inverse: fullInv, wrapAxes: [true, true, true] }
  }

  const completed: Array<[number, number, number]> = [
    [...rows[0]],
    [...rows[1]],
    [...rows[2]]
  ]
  if (active.length === 1) {
    const a = rows[active[0]]
    const aNorm = Math.hypot(a[0], a[1], a[2])
    const q0: [number, number, number] = [a[0] / aNorm, a[1] / aNorm, a[2] / aNorm]
    const cands: Array<[number, number, number]> = [[1, 0, 0], [0, 1, 0], [0, 0, 1]]
    let bestE = cands[0]
    let bestDot = Math.abs(q0[0])
    for (let i = 1; i < 3; i += 1) {
      const d = Math.abs(q0[0] * cands[i][0] + q0[1] * cands[i][1] + q0[2] * cands[i][2])
      if (d < bestDot) {
        bestDot = d
        bestE = cands[i]
      }
    }
    const dp = q0[0] * bestE[0] + q0[1] * bestE[1] + q0[2] * bestE[2]
    const u1: [number, number, number] = [bestE[0] - dp * q0[0], bestE[1] - dp * q0[1], bestE[2] - dp * q0[2]]
    const u1Norm = Math.hypot(u1[0], u1[1], u1[2])
    if (!Number.isFinite(u1Norm) || u1Norm <= CELL_EPS) return null
    const q1: [number, number, number] = [u1[0] / u1Norm, u1[1] / u1Norm, u1[2] / u1Norm]
    const q2: [number, number, number] = [
      q0[1] * q1[2] - q0[2] * q1[1],
      q0[2] * q1[0] - q0[0] * q1[2],
      q0[0] * q1[1] - q0[1] * q1[0]
    ]
    const missing = [0, 1, 2].filter(k => k !== active[0])
    completed[missing[0]] = q1
    completed[missing[1]] = q2
  } else {
    const a = rows[active[0]]
    const b = rows[active[1]]
    const cross: [number, number, number] = [
      a[1] * b[2] - a[2] * b[1],
      a[2] * b[0] - a[0] * b[2],
      a[0] * b[1] - a[1] * b[0]
    ]
    const cNorm = Math.hypot(cross[0], cross[1], cross[2])
    if (!Number.isFinite(cNorm) || cNorm <= CELL_EPS) return null
    const missing = [0, 1, 2].find(k => !active.includes(k))!
    completed[missing] = [cross[0] / cNorm, cross[1] / cNorm, cross[2] / cNorm]
  }

  const basis = new Float32Array([
    completed[0][0], completed[0][1], completed[0][2],
    completed[1][0], completed[1][1], completed[1][2],
    completed[2][0], completed[2][1], completed[2][2]
  ])
  const inverse = invertCellMatrix(basis)
  if (!inverse) return null
  return { basis, inverse, wrapAxes: pbcFlags }
}

export function wrapFraction(value: number): number {
  if (!Number.isFinite(value)) return 0
  const wrapped = value - Math.floor(value)
  return wrapped >= 1 ? 0 : wrapped
}

export function wrapPositionWithBasis(
  x: number,
  y: number,
  z: number,
  wrapBasis: WrapBasis
): [number, number, number] {
  const { basis, inverse, wrapAxes } = wrapBasis
  const rawFx = x * inverse[0] + y * inverse[3] + z * inverse[6]
  const rawFy = x * inverse[1] + y * inverse[4] + z * inverse[7]
  const rawFz = x * inverse[2] + y * inverse[5] + z * inverse[8]
  const fx = wrapAxes[0] ? wrapFraction(rawFx) : rawFx
  const fy = wrapAxes[1] ? wrapFraction(rawFy) : rawFy
  const fz = wrapAxes[2] ? wrapFraction(rawFz) : rawFz
  return [
    fx * basis[0] + fy * basis[3] + fz * basis[6],
    fx * basis[1] + fy * basis[4] + fz * basis[7],
    fx * basis[2] + fy * basis[5] + fz * basis[8]
  ]
}
