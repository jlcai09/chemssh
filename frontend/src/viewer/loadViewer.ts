import { afterPaintIdle } from '../utils/afterPaintIdle.ts'

let viewerModulePromise: Promise<typeof import('./index')> | undefined
let moleculeViewerComponentPromise: Promise<typeof import('../components/MoleculeViewer.vue')> | undefined

export function loadChemSSHViewer() {
  viewerModulePromise ??= import('./index').catch(error => {
    viewerModulePromise = undefined
    throw error
  })
  return viewerModulePromise
}

export function loadMoleculeViewerComponent() {
  moleculeViewerComponentPromise ??= import('../components/MoleculeViewer.vue').catch(error => {
    moleculeViewerComponentPromise = undefined
    throw error
  })
  return moleculeViewerComponentPromise
}

export function preloadStructureViewerModules() {
  void loadMoleculeViewerComponent().catch(() => {})
  void loadChemSSHViewer().catch(() => {})
}

export function scheduleViewerWarmup(browser: Parameters<typeof afterPaintIdle>[1] = window, load = loadChemSSHViewer): () => void {
  return afterPaintIdle(() => {
    // A failed warmup must not surface an error before the user opens a preview.
    void load().catch(() => {})
  }, browser)
}
