import { buildIsosurface } from './isosurface'
import type { VolumePreview } from '../api/structures'

self.onmessage = ({ data }: MessageEvent<{ volume: VolumePreview; levels: number[] }>) => {
  try {
    const surfaces = data.levels.map(level => buildIsosurface(data.volume, level))
    self.postMessage({ surfaces }, { transfer: surfaces.flatMap(mesh => [mesh.positions.buffer, mesh.indices.buffer]) })
  } catch (error) {
    self.postMessage({ error: String(error) })
  }
}
