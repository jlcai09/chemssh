import type { VibrationalMode, VolumePreview } from '../api/structures'

export function volumeCorners({ origin, cell }: VolumePreview['metadata']) {
  return Array.from({ length: 8 }, (_, mask) => origin.map((value, axis) =>
    cell.reduce((coordinate, vector, index) => coordinate + (mask & (1 << index) ? vector[axis] : 0), value)
  ))
}

export function initialLevel({ min, max, format }: VolumePreview['metadata']) {
  if (format === 'vasp-elf' && min < 0.7 && max > 0.7) return 0.7
  if (min >= 0 || max <= 0) {
    const near = Math.min(Math.abs(min), Math.abs(max))
    const far = Math.max(Math.abs(min), Math.abs(max))
    return Number((near + (far - near) * 0.1).toPrecision(4))
  }
  const smaller = Math.min(-min, max)
  const larger = Math.max(-min, max)
  return Number(((smaller < larger * 0.001 ? larger : smaller) * 0.1).toPrecision(4))
}

export function modeDisplacement(mode: VibrationalMode) {
  if (!mode.positions || !mode.vectors || mode.positions.length !== mode.vectors.length) return null
  let peak = 0
  for (const vector of mode.vectors) peak = Math.max(peak, Math.hypot(...vector))
  if (!peak) return null
  const equilibrium = new Float32Array(mode.positions.flat())
  const direction = new Float32Array(mode.vectors.flat().map(value => value / peak))
  const positions = new Float32Array(equilibrium.length)
  return (amplitude: number) => {
    for (let index = 0; index < positions.length; index++) {
      positions[index] = equilibrium[index] + amplitude * direction[index]
    }
    return positions
  }
}
