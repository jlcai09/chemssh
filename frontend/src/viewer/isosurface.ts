import { triTable } from 'three/examples/jsm/objects/MarchingCubes.js'
import type { VolumePreview } from '../api/structures'

export interface SurfaceMesh {
  positions: Float32Array
  indices: Uint32Array
  positive: boolean
}

const triangles = triTable as unknown as Int32Array
const corners = [[0, 0, 0], [1, 0, 0], [1, 1, 0], [0, 1, 0], [0, 0, 1], [1, 0, 1], [1, 1, 1], [0, 1, 1]]
const edges = [[0, 1], [1, 2], [2, 3], [3, 0], [4, 5], [5, 6], [6, 7], [7, 4], [0, 4], [1, 5], [2, 6], [3, 7]]

export function buildIsosurface({ metadata, values }: VolumePreview, level: number): SurfaceMesh {
  const { shape, axes, cell, origin } = metadata
  const [width, height, depth] = shape
  if (shape.some((size, axis) => size !== axes[axis].length || size > 113) || values.length !== width * height * depth) {
    throw new Error('Invalid volume dimensions')
  }
  const positions: number[] = []
  const indices: number[] = []
  const cache = new Map<number, number>()
  const offsets = corners.map(([column, row, layer]) => (column * height + row) * depth + layer)
  const base = [0, 0, 0]
  const fractions = [0, 0, 0]
  for (base[0] = 0; base[0] < width - 1; base[0]++) {
    for (base[1] = 0; base[1] < height - 1; base[1]++) {
      for (base[2] = 0; base[2] < depth - 1; base[2]++) {
        const start = (base[0] * height + base[1]) * depth + base[2]
        let mask = 0
        for (let corner = 0; corner < 8; corner++) {
          if (values[start + offsets[corner]] < level) mask |= 1 << corner
        }
        if (!mask || mask === 255) continue
        for (let cursor = mask * 16; triangles[cursor] !== -1; cursor++) {
          if (indices.length >= 1_200_000) throw new Error('Surface exceeds 400,000 triangles')
          const [first, second] = edges[triangles[cursor]]
          const left = start + offsets[first]
          const right = start + offsets[second]
          const key = Math.min(left, right) * values.length + Math.max(left, right)
          let vertex = cache.get(key)
          if (vertex === undefined) {
            vertex = positions.length / 3
            cache.set(key, vertex)
            const ratio = (level - values[left]) / (values[right] - values[left])
            for (let axis = 0; axis < 3; axis++) {
              const low = axes[axis][base[axis] + corners[first][axis]]
              const high = axes[axis][base[axis] + corners[second][axis]]
              fractions[axis] = low + ratio * (high - low)
            }
            for (let axis = 0; axis < 3; axis++) {
              positions.push(origin[axis] + fractions[0] * cell[0][axis] + fractions[1] * cell[1][axis] + fractions[2] * cell[2][axis])
            }
          }
          indices.push(vertex)
        }
      }
    }
  }
  return { positions: new Float32Array(positions), indices: new Uint32Array(indices), positive: level >= 0 }
}
