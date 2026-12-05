import { afterPaintIdle } from '../utils/afterPaintIdle.ts'

let viewerModulePromise: Promise<typeof import('./index')> | undefined

export function loadChemSSHViewer() {
  viewerModulePromise ??= import('./index').catch(error => {
    viewerModulePromise = undefined
    throw error
  })
  return viewerModulePromise
}

export function scheduleViewerWarmup(browser: Parameters<typeof afterPaintIdle>[1] = window, load = loadChemSSHViewer): () => void {
  return afterPaintIdle(() => {
    // A failed warmup must not surface an error before the user opens a preview.
    void load().catch(() => {})
  }, browser)
}
