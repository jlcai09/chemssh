import { frameFromTrajectoryStore } from './TrajectoryStore'
import type { SurfaceMesh } from './isosurface'
import {
  ATOM_MODE_DIM,
  ATOM_MODE_HIDDEN,
  ATOM_MODE_LINE,
  ATOM_MODE_SPHERE,
  ATOM_MODE_STICK,
  POINT_CLOUD_ATOM_THRESHOLD,
  ThreeStructureRenderer,
  atomDisplayModeToCode,
  codeToStyleMode,
  styleModeToCode
} from './ThreeStructureRenderer'
import { NUMBER_SYMBOLS, elementFromNumber, elementColor, covalentRadius } from './elements'
import { buildWrapBasis, wrapFraction } from './pbcCell'
import type {
  AtomDisplayMode,
  FixedAtomOptions,
  LabelOptions,
  SetStructureOptions,
  SetTrajectoryOptions,
  StructureDisplayOptions,
  StructureFrame,
  TrajectoryStore,
  ViewerContextMenuEvent,
  ViewerOptions,
  ViewerStyle,
  ViewerStyleMode,
  WrapMode
} from './types'

type Vec3 = [number, number, number]
type ScreenPoint = { x: number; y: number }
type CellCopies = { x: number; y: number; z: number }

interface InternalFrame {
  frameIndex: number
  nAtoms: number
  symbols: string[]
  numbers: number[]
  positions: Float32Array
  cell?: Float32Array
  pbc?: boolean[]
  tags?: Int32Array
  fixedMask?: Uint8Array
  energy?: number | null
  fmax?: number | null
  cellCopies?: CellCopies
}

interface Bond {
  a: number
  b: number
}

interface ProjectedAtom {
  index: number
  x: number
  y: number
  depth: number
  radius: number
  color: string
  symbol: string
  tag: number
  fixed: boolean
  position: Vec3
}

interface SelectedAtomDetails {
  index: number
  symbol: string
  tag: number
  fixed: boolean
  position: Vec3
}

const DEFAULT_STYLE: Required<ViewerStyle> = {
  mode: 'stick',
  atomScale: 0.42,
  bondRadius: 0.065,
  bondScale: 1.25,
  backgroundColor: '#ffffff',
  showCell: true
}

const DEFAULT_LABELS: Required<LabelOptions> = {
  showAtomIndex: false,
  showAtomTag: false,
  atomIndexBase: 0,
  maxLabels: 600
}

const DEFAULT_FIXED: Required<FixedAtomOptions> = {
  show: true,
  color: '#26323f'
}

const DEFAULT_DISPLAY_OPTIONS: {
  supercell: { x: number; y: number; z: number }
  wrap: boolean
  wrapMode: WrapMode
} = {
  supercell: {
    x: 1,
    y: 1,
    z: 1
  },
  wrap: false,
  wrapMode: 'off'
}


const PICK_BUCKET_SIZE = 48
const PICK_BUCKET_MARGIN = 48
const LABEL_GRID_WIDTH = 54
const LABEL_GRID_HEIGHT = 18
const LABEL_GRID_MARGIN = 48
const LABEL_SCAN_TARGET_ATOMS = 120000
const MAX_WEBGL_RENDER_PIXELS = 2_600_000


export class ChemSSHStructureViewer {
  private readonly container: HTMLElement
  private readonly root: HTMLDivElement
  private readonly sceneCanvas: HTMLCanvasElement
  private readonly overlayCanvas: HTMLCanvasElement
  private readonly overlayContext: CanvasRenderingContext2D
  private readonly renderer: ThreeStructureRenderer
  private style: Required<ViewerStyle>
  private labelOptions: Required<LabelOptions>
  private fixedOptions: Required<FixedAtomOptions>
  private displayOptions = cloneDisplayOptions(DEFAULT_DISPLAY_OPTIONS)
  private sourceFrame: InternalFrame | null = null
  private frame: InternalFrame | null = null
  private trajectory: TrajectoryStore | null = null
  private bonds: Bond[] = []
  private bondsDirty = false
  private bondEligibilityMask: Uint8Array | null = null
  private width = 1
  private height = 1
  private dpr = 1
  private center: Vec3 = [0, 0, 0]
  private sceneRadius = 1
  private volumeBounds: number[][] | null = null
  private baseScale = 1
  private transform = createInitialTransform()
  private zoom = 1
  private panX = 0
  private panY = 0
  private rafHandle = 0
  private hoveredAtom: number | null = null
  private projectedAtoms: ProjectedAtom[] = []
  private projectedPickBuckets: ProjectedAtom[][] = []
  private projectedPickColumns = 0
  private projectedPickRows = 0
  private isDragging = false
  private dragMode: 'select' | 'pan' | 'orbit' | 'roll' = 'select'
  private lastPointerX = 0
  private lastPointerY = 0
  private lastPickTime = 0
  private selectionStart: ScreenPoint | null = null
  private selectionEnd: ScreenPoint | null = null
  private selectedAtomOrder: number[] = []
  private projectedAtomsDirty = true
  private overlayHasContent = false
  private onContextMenu?: (event: ViewerContextMenuEvent) => void
  private onSelectionChange?: (selectedSourceAtoms: number[]) => void
  private onDisplayModeChange?: (uniformMode: ViewerStyleMode | null, hasHidden: boolean) => void
  private onAtomDoubleClick?: (sourceAtomIndex: number) => void
  private sourceAtomModes: Uint8Array | null = null
  private displayAtomModes: Uint8Array | null = null
  private followSelection = false
  private moleculeWrappedFrameIndex: number | null = null
  private moleculeWrappedPositions: Float32Array | null = null
  private pendingMoleculeWrapBounds = false
  private isRightButtonDown = false
  private rightDragStarted = false
  private rightDownClientX = 0
  private rightDownClientY = 0
  private lastLeftClickTime = 0
  private lastLeftClickAtom: number | null = null

  constructor(container: HTMLElement, options: ViewerOptions = {}) {
    this.container = container
    this.style = { ...DEFAULT_STYLE, ...options.style, backgroundColor: options.backgroundColor ?? options.style?.backgroundColor ?? DEFAULT_STYLE.backgroundColor }
    this.labelOptions = { ...DEFAULT_LABELS, ...options.labelOptions }
    this.fixedOptions = { ...DEFAULT_FIXED, ...options.fixedAtomOptions }
    this.displayOptions = normalizeDisplayOptions(options.displayOptions)
    this.onContextMenu = options.onContextMenu
    this.onSelectionChange = options.onSelectionChange
    this.onDisplayModeChange = options.onDisplayModeChange
    this.onAtomDoubleClick = options.onAtomDoubleClick

    this.root = document.createElement('div')
    this.root.className = 'chemssh-viewer-root'
    this.root.style.position = 'relative'
    this.root.style.width = '100%'
    this.root.style.height = '100%'
    this.root.style.overflow = 'hidden'
    this.root.style.background = this.style.backgroundColor

    this.overlayCanvas = document.createElement('canvas')
    const overlayContext = this.overlayCanvas.getContext('2d')
    if (!overlayContext) {
      throw new Error('Canvas2D overlay is not available')
    }
    this.overlayContext = overlayContext

    this.renderer = new ThreeStructureRenderer(this.root, this.style)
    this.renderer.setFixedMarkersVisible(this.fixedOptions.show)
    this.sceneCanvas = this.renderer.canvas
    this.overlayCanvas.style.position = 'absolute'
    this.overlayCanvas.style.inset = '0'
    this.overlayCanvas.style.width = '100%'
    this.overlayCanvas.style.height = '100%'
    this.overlayCanvas.style.pointerEvents = 'none'

    this.root.append(this.overlayCanvas)
    this.container.append(this.root)
    try {
      this.installEvents()
      this.resize()
    } catch (error) {
      this.dispose()
      throw error
    }
  }

  setStructure(frame: StructureFrame, options: SetStructureOptions = {}) {
    this.trajectory = null
    this.volumeBounds = options.volumeBounds ?? null
    this.useSourceFrame(normalizeFrame(frame), {
      keepView: Boolean(options.keepView),
      updateBounds: options.updateBounds ?? true,
      atomModes: options.atomModes
    })
  }

  setSurfaces(surfaces: SurfaceMesh[], opacity: number) {
    this.renderer.setSurfaces(surfaces, opacity)
    this.requestRender()
  }

  setSurfaceOpacity(opacity: number) {
    this.renderer.setSurfaceOpacity(opacity)
    this.requestRender()
  }

  setTrajectory(trajectory: TrajectoryStore, options: SetTrajectoryOptions = {}) {
    this.trajectory = trajectory
    const preferredIndex = options.initialFrameIndex ?? trajectory.initialFrameIndex ?? 0
    const frame = frameFromTrajectoryStore(trajectory, preferredIndex) ?? firstAvailableFrame(trajectory)
    if (!frame) return
    this.useSourceFrame(normalizeFrame(frame), {
      keepView: Boolean(options.keepView),
      updateBounds: true,
      atomModes: options.atomModes
    })
  }

  setFrame(index: number, atomModes?: Uint8Array | null) {
    if (!this.trajectory) return
    const frame = frameFromTrajectoryStore(this.trajectory, index)
    if (!frame) return
    this.useSourceFrame(normalizeFrame(frame), {
      keepView: true,
      updateBounds: false,
      atomModes
    })
  }

  setStyle(style: ViewerStyle) {
    const previous = this.style
    const previousBondScale = this.style.bondScale
    this.style = { ...this.style, ...style }
    let structureUpdated = false
    if (this.frame && style.bondScale !== undefined && style.bondScale !== previousBondScale) {
      this.updateBondsForCurrentFrame()
      this.renderer.setStructure(this.frame, this.bonds, this.center, this.displayAtomModes, this.selectedAtomOrder)
      structureUpdated = true
    } else if (this.ensureBondsUpToDate() && this.frame) {
      this.renderer.setStructure(this.frame, this.bonds, this.center, this.displayAtomModes, this.selectedAtomOrder)
      structureUpdated = true
    }
    this.root.style.background = this.style.backgroundColor
    if (!structureUpdated || previous.backgroundColor !== this.style.backgroundColor || previous.mode !== this.style.mode || previous.atomScale !== this.style.atomScale || previous.bondRadius !== this.style.bondRadius || previous.showCell !== this.style.showCell) {
      this.renderer.setStyle(this.style)
    }
    if (previous.mode !== this.style.mode || previous.atomScale !== this.style.atomScale) this.invalidateProjectedAtoms()
    if (this.frame) this.requestRender()
  }

  setAllAtomsDisplayMode(mode: ViewerStyleMode) {
    this.style = { ...this.style, mode }
    this.sourceAtomModes = null
    this.displayAtomModes = null
    const bondsUpdated = this.ensureBondsUpToDate()
    this.renderer.setStyle(this.style)
    if (bondsUpdated && this.frame) {
      this.renderer.setStructure(this.frame, this.bonds, this.center, null, this.selectedAtomOrder)
    } else {
      this.renderer.setAtomModes(null)
    }
    this.invalidateProjectedAtoms()
    this.emitDisplayModeChange()
    this.requestRender()
  }

  setAtomDisplayMode(sourceIndices: readonly number[], mode: AtomDisplayMode) {
    const source = this.sourceFrame
    if (!source?.nAtoms || !sourceIndices.length) return
    const modes = this.ensureSourceAtomModes(source.nAtoms)
    const code = atomDisplayModeToCode(mode)
    let changed = false
    for (const rawIndex of sourceIndices) {
      const idx = this.toSourceAtomIndex(rawIndex)
      if (idx < 0 || idx >= source.nAtoms) continue
      if (modes[idx] !== code) {
        modes[idx] = code
        changed = true
      }
    }
    if (!changed) return
    this.normalizeAndApplyAtomModes()
  }

  showOnlyAtoms(sourceIndices: readonly number[]) {
    const source = this.sourceFrame
    if (!source?.nAtoms || !sourceIndices.length) return
    const keepSet = new Set<number>()
    for (const rawIndex of sourceIndices) {
      const idx = this.toSourceAtomIndex(rawIndex)
      if (idx >= 0 && idx < source.nAtoms) keepSet.add(idx)
    }
    if (!keepSet.size) return
    const modes = this.ensureSourceAtomModes(source.nAtoms)
    const defaultCode = styleModeToCode(this.style.mode)
    for (let i = 0; i < source.nAtoms; i += 1) {
      if (keepSet.has(i)) {
        if (modes[i] === ATOM_MODE_HIDDEN) modes[i] = defaultCode
      } else {
        modes[i] = ATOM_MODE_HIDDEN
      }
    }
    this.normalizeAndApplyAtomModes()
  }

  showAllAtoms() {
    const source = this.sourceFrame
    if (!source?.nAtoms || !this.sourceAtomModes) return
    const defaultCode = styleModeToCode(this.style.mode)
    let changed = false
    for (let i = 0; i < this.sourceAtomModes.length; i += 1) {
      if (this.sourceAtomModes[i] === ATOM_MODE_HIDDEN) {
        this.sourceAtomModes[i] = defaultCode
        changed = true
      }
    }
    if (!changed) return
    this.normalizeAndApplyAtomModes()
  }

  applyAtomModeCodes(codes: Uint8Array | readonly number[] | null) {
    const source = this.sourceFrame
    if (!source?.nAtoms) return
    if (!codes || codes.length === 0) {
      this.sourceAtomModes = null
      this.displayAtomModes = null
      if (this.ensureBondsUpToDate() && this.frame) {
        this.renderer.setStructure(this.frame, this.bonds, this.center, null, this.selectedAtomOrder)
      } else {
        this.renderer.setAtomModes(null)
      }
      this.invalidateProjectedAtoms()
      this.emitDisplayModeChange()
      this.requestRender()
      return
    }
    const next = new Uint8Array(source.nAtoms)
    const defaultCode = styleModeToCode(this.style.mode)
    next.fill(defaultCode)
    const copyLen = Math.min(source.nAtoms, codes.length)
    for (let i = 0; i < copyLen; i += 1) {
      const code = codes[i]
      if (code >= ATOM_MODE_STICK && code <= ATOM_MODE_HIDDEN) {
        next[i] = code
      }
    }
    this.sourceAtomModes = next
    this.normalizeAndApplyAtomModes()
  }

  getUniformDisplayMode(): ViewerStyleMode | null {
    if (!this.sourceAtomModes || this.sourceAtomModes.length === 0) return this.style.mode
    const first = this.sourceAtomModes[0]
    const uniform = codeToStyleMode(first)
    if (!uniform) return null
    for (let i = 1; i < this.sourceAtomModes.length; i += 1) {
      if (this.sourceAtomModes[i] !== first) return null
    }
    return uniform
  }

  hasHiddenAtoms(): boolean {
    if (!this.sourceAtomModes) return false
    for (let i = 0; i < this.sourceAtomModes.length; i += 1) {
      if (this.sourceAtomModes[i] === ATOM_MODE_HIDDEN) return true
    }
    return false
  }

  getSelectedSourceAtomIndices(): number[] {
    if (!this.sourceFrame?.nAtoms || !this.selectedAtomOrder.length) return []
    const seen = new Set<number>()
    const output: number[] = []
    for (const index of this.selectedAtomOrder) {
      const sourceIndex = this.toSourceAtomIndex(index)
      if (sourceIndex < 0 || sourceIndex >= this.sourceFrame.nAtoms || seen.has(sourceIndex)) continue
      seen.add(sourceIndex)
      output.push(sourceIndex)
    }
    return output
  }

  setSelectedSourceAtoms(sourceIndices: readonly number[]) {
    if (!this.frame?.nAtoms || !this.sourceFrame?.nAtoms) return
    const valid: number[] = []
    const seen = new Set<number>()
    for (const raw of sourceIndices) {
      const idx = this.toSourceAtomIndex(raw)
      if (idx < 0 || idx >= this.sourceFrame.nAtoms || seen.has(idx)) continue
      if (this.isDisplayAtomHidden(idx)) continue
      seen.add(idx)
      valid.push(idx)
    }
    this.replaceSelection(valid)
    this.requestRender()
  }

  selectAllAtoms() {
    const source = this.sourceFrame
    if (!source?.nAtoms) return
    const all: number[] = []
    for (let i = 0; i < source.nAtoms; i += 1) {
      if (!this.isSourceAtomHidden(i)) all.push(i)
    }
    this.replaceSelection(all)
    this.requestRender()
  }

  invertSelection() {
    const source = this.sourceFrame
    if (!source?.nAtoms) return
    const selectedSet = new Set(this.getSelectedSourceAtomIndices())
    const inverted: number[] = []
    for (let i = 0; i < source.nAtoms; i += 1) {
      if (!selectedSet.has(i) && !this.isSourceAtomHidden(i)) inverted.push(i)
    }
    this.replaceSelection(inverted)
    this.requestRender()
  }

  selectSameElement() {
    const source = this.sourceFrame
    if (!source?.nAtoms) return
    const selected = this.getSelectedSourceAtomIndices()
    if (!selected.length) return
    const targetSymbols = new Set<string>()
    for (const idx of selected) {
      const sym = source.symbols[idx] ?? elementFromNumber(source.numbers[idx]) ?? 'X'
      targetSymbols.add(sym)
    }
    const matched: number[] = []
    for (let i = 0; i < source.nAtoms; i += 1) {
      if (this.isSourceAtomHidden(i)) continue
      const sym = source.symbols[i] ?? elementFromNumber(source.numbers[i]) ?? 'X'
      if (targetSymbols.has(sym)) matched.push(i)
    }
    this.replaceSelection(matched)
    this.requestRender()
  }

  focusOnSelection() {
    const frame = this.frame
    if (!frame?.nAtoms || !this.selectedAtomOrder.length) return
    const bounds = this.selectionWorldBounds(frame, this.selectedAtomOrder)
    if (!bounds) return
    this.center = bounds.center
    this.panX = 0
    this.panY = 0
    const targetRadius = Math.max(1.8, bounds.radius + 1.2)
    const desiredScale = Math.min(this.width, this.height) / Math.max(1, targetRadius * 2.45)
    this.zoom = clamp(desiredScale / Math.max(1e-6, this.baseScale), 0.25, 25)
    this.renderer.setStructure(this.frame, this.bonds, this.center, this.displayAtomModes, this.selectedAtomOrder)
    this.invalidateProjectedAtoms()
    this.requestRender()
  }

  setFollowSelection(enabled: boolean) {
    this.followSelection = enabled
    if (enabled && this.frame && this.selectedAtomOrder.length) {
      this.recenterOnSelection(this.frame)
    }
  }

  setMoleculeWrappedPositions(frameIndex: number, positions: Float32Array | number[][] | null) {
    if (!positions) {
      this.moleculeWrappedFrameIndex = null
      this.moleculeWrappedPositions = null
    } else if (this.sourceFrame && frameIndex === this.sourceFrame.frameIndex) {
      this.moleculeWrappedFrameIndex = frameIndex
      this.moleculeWrappedPositions = normalizePositions(positions, this.sourceFrame.nAtoms)
    } else {
      return
    }
    if (this.sourceFrame && this.displayOptions.wrapMode === 'molecule') {
      const shouldUpdateBounds = this.pendingMoleculeWrapBounds && !this.followSelection
      this.pendingMoleculeWrapBounds = false
      this.rebuildDisplayFrameFromSource(shouldUpdateBounds)
    }
  }

  prepareForStructureSwitch() {
    if (this.rafHandle) {
      window.cancelAnimationFrame(this.rafHandle)
      this.rafHandle = 0
    }
    this.trajectory = null
    this.sourceFrame = null
    this.frame = null
    this.bonds = []
    this.bondsDirty = false
    this.sourceAtomModes = null
    this.displayAtomModes = null
    this.followSelection = false
    this.moleculeWrappedFrameIndex = null
    this.moleculeWrappedPositions = null
    this.pendingMoleculeWrapBounds = false
    this.selectedAtomOrder = []
    this.hoveredAtom = null
    this.selectionStart = null
    this.selectionEnd = null
    this.isDragging = false
    this.isRightButtonDown = false
    this.rightDragStarted = false
    this.lastLeftClickTime = 0
    this.lastLeftClickAtom = null
    this.projectedAtoms = []
    this.clearProjectedPickBuckets()
    this.projectedAtomsDirty = true
    this.renderer.resetStructureState()
  }

  renderNow() {
    if (this.rafHandle) {
      window.cancelAnimationFrame(this.rafHandle)
      this.rafHandle = 0
    }
    this.render()
  }

  resetAtomStates() {
    this.sourceAtomModes = null
    this.displayAtomModes = null
    this.followSelection = false
    this.moleculeWrappedFrameIndex = null
    this.moleculeWrappedPositions = null
    this.pendingMoleculeWrapBounds = false
    this.selectedAtomOrder = []
    this.hoveredAtom = null
    this.renderer.setAtomModes(null)
    this.renderer.setSelectedAtoms(this.selectedAtomOrder)
    this.emitDisplayModeChange()
    this.emitSelectionChange()
    this.requestRender()
  }

  setLabelOptions(options: LabelOptions) {
    this.labelOptions = { ...this.labelOptions, ...options }
    if (this.frame) this.requestRender()
  }

  setFixedAtomOptions(options: FixedAtomOptions) {
    this.fixedOptions = { ...this.fixedOptions, ...options }
    this.renderer.setFixedMarkersVisible(this.fixedOptions.show)
    this.requestRender()
  }

  setDisplayOptions(options: StructureDisplayOptions) {
    const mergedWrapMode = options.wrapMode ?? (options.wrap !== undefined ? (options.wrap ? 'atom' : 'off') : this.displayOptions.wrapMode)
    const nextOptions = normalizeDisplayOptions({
      ...this.displayOptions,
      ...options,
      wrapMode: mergedWrapMode,
      wrap: mergedWrapMode !== 'off',
      supercell: {
        ...this.displayOptions.supercell,
        ...options.supercell
      }
    })
    if (displayOptionsEqual(this.displayOptions, nextOptions)) return
    const enteredMoleculeWrap = nextOptions.wrapMode === 'molecule' && this.displayOptions.wrapMode !== 'molecule'
    this.displayOptions = nextOptions
    if (!this.sourceFrame) {
      if (enteredMoleculeWrap) this.pendingMoleculeWrapBounds = true
      return
    }
    const hasReadyMoleculeWrap =
      this.moleculeWrappedFrameIndex === this.sourceFrame.frameIndex &&
      this.moleculeWrappedPositions !== null
    if (enteredMoleculeWrap && !hasReadyMoleculeWrap) {
      this.pendingMoleculeWrapBounds = true
      return
    }
    this.pendingMoleculeWrapBounds = false
    this.rebuildDisplayFrameFromSource(true)
  }

  resize() {
    const rect = this.container.getBoundingClientRect()
    const nextWidth = Math.max(1, Math.round(rect.width))
    const nextHeight = Math.max(1, Math.round(rect.height))
    const rawDpr = Math.min(window.devicePixelRatio || 1, 2)
    const cssPixels = nextWidth * nextHeight
    const budgetDpr = cssPixels > 0 ? Math.sqrt(MAX_WEBGL_RENDER_PIXELS / cssPixels) : rawDpr
    const nextDpr = Math.max(0.75, Math.min(rawDpr, budgetDpr))
    const pixelWidth = Math.max(1, Math.floor(nextWidth * nextDpr))
    const pixelHeight = Math.max(1, Math.floor(nextHeight * nextDpr))
    if (
      this.width === nextWidth &&
      this.height === nextHeight &&
      Math.abs(this.dpr - nextDpr) < 1e-3 &&
      this.overlayCanvas.width === pixelWidth &&
      this.overlayCanvas.height === pixelHeight
    ) {
      return
    }
    this.width = nextWidth
    this.height = nextHeight
    this.dpr = nextDpr
    if (this.overlayCanvas.width !== pixelWidth) this.overlayCanvas.width = pixelWidth
    if (this.overlayCanvas.height !== pixelHeight) this.overlayCanvas.height = pixelHeight
    this.overlayHasContent = true
    this.updateFitScale()
    this.invalidateProjectedAtoms()
    this.requestRender()
  }

  resetView() {
    this.updateBounds()
    this.resetCamera()
    if (this.frame) {
      this.renderer.setStructure(this.frame, this.bonds, this.center, this.displayAtomModes, this.selectedAtomOrder)
    }
    this.requestRender()
  }

  clearSelection() {
    this.selectionStart = null
    this.selectionEnd = null
    this.hoveredAtom = null
    this.selectedAtomOrder = []
    this.renderer.setSelectedAtoms(this.selectedAtomOrder)
    this.emitSelectionChange()
    this.requestRender()
  }

  dispose() {
    this.removeEvents()
    if (this.rafHandle) window.cancelAnimationFrame(this.rafHandle)
    this.rafHandle = 0
    this.container.innerHTML = ''
    this.sourceFrame = null
    this.frame = null
    this.trajectory = null
    this.projectedAtoms = []
    this.clearProjectedPickBuckets()
    this.selectedAtomOrder = []
    this.sourceAtomModes = null
    this.displayAtomModes = null
    this.renderer.dispose()
  }

  screenshot() {
    this.render()
    const output = document.createElement('canvas')
    output.width = this.overlayCanvas.width
    output.height = this.overlayCanvas.height
    const context = output.getContext('2d')
    if (!context) return ''
    context.drawImage(this.sceneCanvas, 0, 0)
    context.drawImage(this.overlayCanvas, 0, 0)
    return output.toDataURL('image/png')
  }

  private useSourceFrame(
    frame: InternalFrame,
    options: { keepView: boolean; updateBounds: boolean; atomModes?: Uint8Array | null }
  ) {
    this.sourceFrame = frame
    if (this.moleculeWrappedFrameIndex !== frame.frameIndex) {
      this.moleculeWrappedFrameIndex = null
      this.moleculeWrappedPositions = null
    }
    const modesProvided = options.atomModes !== undefined
    if (modesProvided) {
      const incoming = options.atomModes
      if (!incoming || incoming.length === 0) {
        this.sourceAtomModes = null
      } else {
        const next = new Uint8Array(frame.nAtoms)
        const defaultCode = styleModeToCode(this.style.mode)
        next.fill(defaultCode)
        const copyLen = Math.min(frame.nAtoms, incoming.length)
        for (let i = 0; i < copyLen; i += 1) {
          const code = incoming[i]
          if (code >= ATOM_MODE_STICK && code <= ATOM_MODE_HIDDEN) {
            next[i] = code
          }
        }
        this.sourceAtomModes = next
        const uniform = this.getUniformDisplayMode()
        if (uniform) {
          if (this.style.mode !== uniform) {
            this.style = { ...this.style, mode: uniform }
            this.renderer.setStyle(this.style)
          }
          this.sourceAtomModes = null
        }
      }
    } else {
      this.syncAtomModesForFrame(frame.nAtoms)
    }
    this.frame = this.buildEffectiveDisplayFrame(frame)
    this.displayAtomModes = this.expandAtomModesForDisplay(frame.nAtoms, this.frame.nAtoms)
    this.updateBondsForCurrentFrame()
    if (options.updateBounds) this.updateBounds()
    if (!options.keepView) this.resetCamera()
    this.syncSelectionForFrame(options.keepView, false)
    if (modesProvided && this.selectedAtomOrder.length) {
      const filteredSelection = this.selectedAtomOrder.filter(idx => !this.isDisplayAtomHidden(idx))
      if (filteredSelection.length !== this.selectedAtomOrder.length) {
        this.selectedAtomOrder = filteredSelection
        this.emitSelectionChange()
      }
    }
    if (this.hoveredAtom !== null && this.isDisplayAtomHidden(this.hoveredAtom)) {
      this.hoveredAtom = null
    }
    if (this.followSelection && this.selectedAtomOrder.length && this.frame) {
      const bounds = this.selectionWorldBounds(this.frame, this.selectedAtomOrder)
      if (bounds) this.center = bounds.center
    }
    this.renderer.setStructure(this.frame, this.bonds, this.center, this.displayAtomModes, this.selectedAtomOrder)
    this.invalidateProjectedAtoms()
    if (modesProvided) this.emitDisplayModeChange()
    this.requestRender()
  }

  private rebuildDisplayFrameFromSource(updateBounds: boolean) {
    if (!this.sourceFrame) return
    this.frame = this.buildEffectiveDisplayFrame(this.sourceFrame)
    this.displayAtomModes = this.expandAtomModesForDisplay(this.sourceFrame.nAtoms, this.frame.nAtoms)
    this.updateBondsForCurrentFrame()
    if (updateBounds) this.updateBounds()
    this.syncSelectionForFrame(true, false)
    this.renderer.setStructure(this.frame, this.bonds, this.center, this.displayAtomModes, this.selectedAtomOrder)
    this.invalidateProjectedAtoms()
    this.requestRender()
  }

  private computeBondEligibility(frame: InternalFrame): { needsBonds: boolean; mask: Uint8Array | null } {
    if (frame.nAtoms < 2 || frame.nAtoms >= POINT_CLOUD_ATOM_THRESHOLD) {
      return { needsBonds: false, mask: null }
    }
    const modes = this.displayAtomModes
    if (!modes) {
      return { needsBonds: this.style.mode !== 'sphere', mask: null }
    }
    const n = frame.nAtoms
    let hasHiddenOrSphere = false
    let hasBondCapable = false
    for (let i = 0; i < n; i += 1) {
      const code = modes[i] ?? ATOM_MODE_STICK
      if (code === ATOM_MODE_HIDDEN || code === ATOM_MODE_SPHERE) {
        hasHiddenOrSphere = true
      } else {
        hasBondCapable = true
      }
    }
    if (!hasBondCapable) {
      return { needsBonds: false, mask: null }
    }
    if (!hasHiddenOrSphere) {
      return { needsBonds: true, mask: null }
    }
    const mask = new Uint8Array(n)
    for (let i = 0; i < n; i += 1) {
      const code = modes[i] ?? ATOM_MODE_STICK
      if (code === ATOM_MODE_HIDDEN) mask[i] = 0
      else if (code === ATOM_MODE_SPHERE) mask[i] = 1
      else mask[i] = 2
    }
    return { needsBonds: true, mask }
  }

  private bondEligibilityExpanded(nextMask: Uint8Array | null): boolean {
    const prev = this.bondEligibilityMask
    if (prev === null) return false
    if (nextMask === null) return true
    if (prev.length !== nextMask.length) return true
    for (let i = 0; i < nextMask.length; i += 1) {
      if (nextMask[i] > prev[i]) return true
    }
    return false
  }

  private updateBondsForCurrentFrame() {
    if (!this.frame) {
      this.bonds = []
      this.bondsDirty = false
      this.bondEligibilityMask = null
      return
    }
    const { needsBonds, mask } = this.computeBondEligibility(this.frame)
    if (!needsBonds) {
      this.bonds = []
      this.bondsDirty = true
      this.bondEligibilityMask = null
      return
    }
    this.bonds = estimateBonds(this.frame, this.style.bondScale, mask)
    this.bondsDirty = false
    this.bondEligibilityMask = mask
  }

  private ensureBondsUpToDate(): boolean {
    if (!this.frame) return false
    const { needsBonds, mask } = this.computeBondEligibility(this.frame)
    if (!needsBonds) {
      if (this.bonds.length > 0 || !this.bondsDirty) {
        this.bonds = []
        this.bondsDirty = true
        this.bondEligibilityMask = null
        return true
      }
      return false
    }
    if (!this.bondsDirty && !this.bondEligibilityExpanded(mask)) return false
    this.bonds = estimateBonds(this.frame, this.style.bondScale, mask)
    this.bondsDirty = false
    this.bondEligibilityMask = mask
    return true
  }

  private buildEffectiveDisplayFrame(source: InternalFrame): InternalFrame {
    if (
      this.displayOptions.wrapMode === 'molecule' &&
      this.moleculeWrappedFrameIndex === source.frameIndex &&
      this.moleculeWrappedPositions &&
      this.moleculeWrappedPositions.length === source.nAtoms * 3
    ) {
      const replacedSource: InternalFrame = {
        ...source,
        positions: this.moleculeWrappedPositions
      }
      return buildDisplayFrame(replacedSource, {
        ...this.displayOptions,
        wrap: false,
        wrapMode: 'off'
      })
    }
    return buildDisplayFrame(source, this.displayOptions)
  }

  private ensureSourceAtomModes(nAtoms: number): Uint8Array {
    if (this.sourceAtomModes && this.sourceAtomModes.length === nAtoms) {
      return this.sourceAtomModes
    }
    const next = new Uint8Array(nAtoms)
    next.fill(styleModeToCode(this.style.mode))
    if (this.sourceAtomModes) {
      const copyCount = Math.min(this.sourceAtomModes.length, nAtoms)
      next.set(this.sourceAtomModes.subarray(0, copyCount))
    }
    this.sourceAtomModes = next
    return next
  }

  private syncAtomModesForFrame(nAtoms: number) {
    if (!this.sourceAtomModes) return
    if (this.sourceAtomModes.length === nAtoms) return
    const next = new Uint8Array(nAtoms)
    next.fill(styleModeToCode(this.style.mode))
    const copyCount = Math.min(this.sourceAtomModes.length, nAtoms)
    next.set(this.sourceAtomModes.subarray(0, copyCount))
    this.sourceAtomModes = next
  }

  private expandAtomModesForDisplay(sourceAtoms: number, displayAtoms: number): Uint8Array | null {
    if (!this.sourceAtomModes || sourceAtoms <= 0) return null
    if (displayAtoms === sourceAtoms) return this.sourceAtomModes
    const expanded = new Uint8Array(displayAtoms)
    for (let i = 0; i < displayAtoms; i += 1) {
      expanded[i] = this.sourceAtomModes[i % sourceAtoms] ?? ATOM_MODE_STICK
    }
    return expanded
  }

  private normalizeAndApplyAtomModes() {
    if (!this.sourceFrame || !this.frame) return
    const uniform = this.getUniformDisplayMode()
    if (uniform) {
      this.style = { ...this.style, mode: uniform }
      this.sourceAtomModes = null
      this.displayAtomModes = null
      const bondsUpdated = this.ensureBondsUpToDate()
      this.renderer.setStyle(this.style)
      if (bondsUpdated) {
        this.renderer.setStructure(this.frame, this.bonds, this.center, null, this.selectedAtomOrder)
      } else {
        this.renderer.setAtomModes(null)
      }
    } else {
      this.displayAtomModes = this.expandAtomModesForDisplay(this.sourceFrame.nAtoms, this.frame.nAtoms)
      if (this.ensureBondsUpToDate()) {
        this.renderer.setStructure(this.frame, this.bonds, this.center, this.displayAtomModes, this.selectedAtomOrder)
      } else {
        this.renderer.setAtomModes(this.displayAtomModes)
      }
    }
    // Remove hidden atoms from active selection
    const filteredSelection = this.selectedAtomOrder.filter(idx => !this.isDisplayAtomHidden(idx))
    if (filteredSelection.length !== this.selectedAtomOrder.length) {
      this.selectedAtomOrder = filteredSelection
      this.renderer.setSelectedAtoms(this.selectedAtomOrder)
      this.emitSelectionChange()
    }
    if (this.hoveredAtom !== null && this.isDisplayAtomHidden(this.hoveredAtom)) {
      this.hoveredAtom = null
    }
    this.invalidateProjectedAtoms()
    this.emitDisplayModeChange()
    this.requestRender()
  }

  private emitDisplayModeChange() {
    this.onDisplayModeChange?.(this.getUniformDisplayMode(), this.hasHiddenAtoms())
  }

  private emitSelectionChange() {
    this.onSelectionChange?.(this.getSelectedSourceAtomIndices())
  }

  private toSourceAtomIndex(displayIndex: number): number {
    const sourceCount = this.sourceFrame?.nAtoms ?? 0
    if (sourceCount <= 0 || !Number.isInteger(displayIndex) || displayIndex < 0) return -1
    return displayIndex % sourceCount
  }

  private isSourceAtomHidden(sourceIndex: number): boolean {
    return this.sourceAtomModes ? this.sourceAtomModes[sourceIndex] === ATOM_MODE_HIDDEN : false
  }

  private isDisplayAtomHidden(displayIndex: number): boolean {
    return this.displayAtomModes ? this.displayAtomModes[displayIndex] === ATOM_MODE_HIDDEN : false
  }

  private modeCodeForDisplayAtom(displayIndex: number): number {
    if (this.displayAtomModes && displayIndex >= 0 && displayIndex < this.displayAtomModes.length) {
      return this.displayAtomModes[displayIndex] ?? ATOM_MODE_STICK
    }
    return styleModeToCode(this.style.mode)
  }

  private selectionWorldBounds(frame: InternalFrame, indices: readonly number[]) {
    let minX = Number.POSITIVE_INFINITY
    let minY = Number.POSITIVE_INFINITY
    let minZ = Number.POSITIVE_INFINITY
    let maxX = Number.NEGATIVE_INFINITY
    let maxY = Number.NEGATIVE_INFINITY
    let maxZ = Number.NEGATIVE_INFINITY
    let count = 0
    for (const idx of indices) {
      if (idx < 0 || idx >= frame.nAtoms || this.isDisplayAtomHidden(idx)) continue
      const offset = idx * 3
      const x = frame.positions[offset] ?? 0
      const y = frame.positions[offset + 1] ?? 0
      const z = frame.positions[offset + 2] ?? 0
      minX = Math.min(minX, x)
      minY = Math.min(minY, y)
      minZ = Math.min(minZ, z)
      maxX = Math.max(maxX, x)
      maxY = Math.max(maxY, y)
      maxZ = Math.max(maxZ, z)
      count += 1
    }
    if (!count) return null
    const center: Vec3 = [(minX + maxX) / 2, (minY + maxY) / 2, (minZ + maxZ) / 2]
    const radius = Math.sqrt((maxX - minX) ** 2 + (maxY - minY) ** 2 + (maxZ - minZ) ** 2) / 2
    return { center, radius }
  }

  private recenterOnSelection(frame: InternalFrame) {
    const bounds = this.selectionWorldBounds(frame, this.selectedAtomOrder)
    if (!bounds) return
    this.center = bounds.center
    this.renderer.setStructure(this.frame, this.bonds, this.center, this.displayAtomModes, this.selectedAtomOrder)
    this.invalidateProjectedAtoms()
    this.requestRender()
  }

  private installEvents() {
    this.sceneCanvas.addEventListener('pointerdown', this.handlePointerDown)
    this.sceneCanvas.addEventListener('pointermove', this.handlePointerMove)
    this.sceneCanvas.addEventListener('pointerup', this.handlePointerUp)
    this.sceneCanvas.addEventListener('pointercancel', this.handlePointerUp)
    this.sceneCanvas.addEventListener('pointerleave', this.handlePointerLeave)
    this.sceneCanvas.addEventListener('wheel', this.handleWheel, { passive: false })
    this.sceneCanvas.addEventListener('contextmenu', this.preventContextMenu)
    window.addEventListener('resize', this.handleWindowResize)
  }

  private removeEvents() {
    this.sceneCanvas.removeEventListener('pointerdown', this.handlePointerDown)
    this.sceneCanvas.removeEventListener('pointermove', this.handlePointerMove)
    this.sceneCanvas.removeEventListener('pointerup', this.handlePointerUp)
    this.sceneCanvas.removeEventListener('pointercancel', this.handlePointerUp)
    this.sceneCanvas.removeEventListener('pointerleave', this.handlePointerLeave)
    this.sceneCanvas.removeEventListener('wheel', this.handleWheel)
    this.sceneCanvas.removeEventListener('contextmenu', this.preventContextMenu)
    window.removeEventListener('resize', this.handleWindowResize)
  }

  private handleWindowResize = () => {
    this.resize()
  }

  private preventContextMenu = (event: MouseEvent) => {
    event.preventDefault()
  }

  private handlePointerDown = (event: PointerEvent) => {
    event.preventDefault()
    const point = this.pointerPoint(event)
    this.isDragging = true
    this.dragMode = this.dragModeForPointer(event, point)
    this.lastPointerX = event.clientX
    this.lastPointerY = event.clientY
    if (event.button === 2) {
      this.isRightButtonDown = true
      this.rightDragStarted = false
      this.rightDownClientX = event.clientX
      this.rightDownClientY = event.clientY
    } else {
      this.isRightButtonDown = false
      this.rightDragStarted = false
    }
    this.selectionStart = this.dragMode === 'select' ? point : null
    this.selectionEnd = this.dragMode === 'select' ? point : null
    this.sceneCanvas.setPointerCapture(event.pointerId)
    this.sceneCanvas.style.cursor = event.button === 2 ? 'crosshair' : this.cursorForDragMode(this.dragMode)
    this.requestRender()
  }

  private handlePointerMove = (event: PointerEvent) => {
    if (this.isDragging) {
      event.preventDefault()
      if (this.isRightButtonDown && !this.rightDragStarted) {
        const moved = Math.hypot(event.clientX - this.rightDownClientX, event.clientY - this.rightDownClientY)
        if (moved <= 4) return
        this.rightDragStarted = true
        this.lastPointerX = event.clientX
        this.lastPointerY = event.clientY
        this.sceneCanvas.style.cursor = this.cursorForDragMode(this.dragMode)
        return
      }
      const previousX = this.lastPointerX
      const previousY = this.lastPointerY
      const dx = event.clientX - previousX
      const dy = event.clientY - previousY
      let viewChanged = false
      if (this.dragMode === 'pan') {
        this.panX += dx
        this.panY += dy
        viewChanged = true
      } else if (this.dragMode === 'orbit') {
        this.rotateOrbit(dx * 0.01, dy * 0.01)
        viewChanged = true
      } else if (this.dragMode === 'roll') {
        this.rotateRoll(-angleDeltaAround(this.viewCenter(), { x: previousX, y: previousY }, { x: event.clientX, y: event.clientY }))
        viewChanged = true
      } else {
        this.selectionEnd = this.pointerPoint(event)
      }
      this.lastPointerX = event.clientX
      this.lastPointerY = event.clientY
      if (viewChanged) this.invalidateProjectedAtoms()
      this.requestRender()
      return
    }

    const now = performance.now()
    if (now - this.lastPickTime < 33) return
    this.lastPickTime = now
    const point = this.pointerPoint(event)
    this.updateHover(point.x, point.y)
  }

  private handlePointerUp = (event: PointerEvent) => {
    const point = this.pointerPoint(event)
    const wasRightClick = event.button === 2 && this.isRightButtonDown && !this.rightDragStarted
    if (this.dragMode === 'select') {
      this.completeAtomSelection(event, point)
    }
    this.isDragging = false
    this.isRightButtonDown = false
    this.rightDragStarted = false
    if (this.sceneCanvas.hasPointerCapture(event.pointerId)) {
      this.sceneCanvas.releasePointerCapture(event.pointerId)
    }
    this.selectionStart = null
    this.selectionEnd = null
    this.sceneCanvas.style.cursor = 'crosshair'
    this.requestRender()

    if (wasRightClick) {
      const picked = this.pickAtomAt(point.x, point.y)
      this.onContextMenu?.({
        clientX: event.clientX,
        clientY: event.clientY,
        atomIndex: picked === null ? null : this.toSourceAtomIndex(picked),
        selectedAtoms: this.getSelectedSourceAtomIndices()
      })
    }
  }

  private handlePointerLeave = () => {
    if (this.isDragging) return
    this.isDragging = false
    this.selectionStart = null
    this.selectionEnd = null
    if (this.hoveredAtom !== null) {
      this.hoveredAtom = null
      this.requestRender()
    }
    this.sceneCanvas.style.cursor = 'crosshair'
  }

  private handleWheel = (event: WheelEvent) => {
    event.preventDefault()
    const factor = Math.exp(-event.deltaY * 0.001)
    this.zoom = clamp(this.zoom * factor, 0.05, 80)
    this.invalidateProjectedAtoms()
    this.requestRender()
  }

  private pointerPoint(event: PointerEvent) {
    const rect = this.sceneCanvas.getBoundingClientRect()
    return {
      x: event.clientX - rect.left,
      y: event.clientY - rect.top
    }
  }

  private dragModeForPointer(event: PointerEvent, point: { x: number; y: number }): 'select' | 'pan' | 'orbit' | 'roll' {
    if (event.button === 1) return 'pan'
    if (event.button === 2) return this.rightDragModeForPoint(point)
    return 'select'
  }

  private rightDragModeForPoint(point: { x: number; y: number }): 'orbit' | 'roll' {
    const bounds = this.structureScreenBounds()
    if (!bounds) return 'orbit'
    if (this.isPointNearStructure(point, bounds)) return 'orbit'

    const horizontalGap = point.x < bounds.left ? bounds.left - point.x : point.x > bounds.right ? point.x - bounds.right : 0
    const verticalGap = point.y < bounds.top ? bounds.top - point.y : point.y > bounds.bottom ? point.y - bounds.bottom : 0
    return horizontalGap > verticalGap ? 'roll' : 'orbit'
  }

  private structureScreenBounds() {
    const atoms = this.ensureProjectedAtoms()
    let left = Number.POSITIVE_INFINITY
    let right = Number.NEGATIVE_INFINITY
    let top = Number.POSITIVE_INFINITY
    let bottom = Number.NEGATIVE_INFINITY
    for (const atom of atoms) {
      left = Math.min(left, atom.x - atom.radius)
      right = Math.max(right, atom.x + atom.radius)
      top = Math.min(top, atom.y - atom.radius)
      bottom = Math.max(bottom, atom.y + atom.radius)
    }
    for (const corner of this.volumeBounds ?? []) {
      const projected = this.projectPoint(corner as Vec3)
      left = Math.min(left, projected.x)
      right = Math.max(right, projected.x)
      top = Math.min(top, projected.y)
      bottom = Math.max(bottom, projected.y)
    }
    if (!Number.isFinite(left)) return null
    return { left, right, top, bottom }
  }

  private isPointNearStructure(point: { x: number; y: number }, bounds: { left: number; right: number; top: number; bottom: number }) {
    const structureWidth = Math.max(1, bounds.right - bounds.left)
    const structureHeight = Math.max(1, bounds.bottom - bounds.top)
    const horizontalMargin = Math.max(20, Math.min(48, structureWidth * 0.08))
    const verticalMargin = Math.max(20, Math.min(48, structureHeight * 0.08))
    return (
      point.x >= bounds.left - horizontalMargin &&
      point.x <= bounds.right + horizontalMargin &&
      point.y >= bounds.top - verticalMargin &&
      point.y <= bounds.bottom + verticalMargin
    )
  }

  private cursorForDragMode(mode: 'select' | 'pan' | 'orbit' | 'roll') {
    if (mode === 'pan') return 'move'
    if (mode === 'select') return 'crosshair'
    return 'grabbing'
  }

  private viewCenter() {
    return {
      x: this.sceneCanvas.getBoundingClientRect().left + this.width / 2 + this.panX,
      y: this.sceneCanvas.getBoundingClientRect().top + this.height / 2 + this.panY
    }
  }

  private updateHover(x: number, y: number) {
    const bestIndex = this.pickAtomAt(x, y)
    if (bestIndex !== this.hoveredAtom) {
      this.hoveredAtom = bestIndex
      this.requestRender()
    }
  }

  private pickAtomAt(x: number, y: number) {
    const atoms = this.ensureProjectedAtoms()
    const candidates = this.projectedPickCandidates(x, y, atoms)
    let bestIndex: number | null = null
    let bestDistance = Number.POSITIVE_INFINITY
    let bestDepth = Number.NEGATIVE_INFINITY
    for (const atom of candidates) {
      const dx = atom.x - x
      const dy = atom.y - y
      const limit = Math.max(atom.radius + 6, 9)
      const distance = dx * dx + dy * dy
      if (distance > limit * limit) continue
      if (distance < bestDistance - 0.001 || (Math.abs(distance - bestDistance) <= 0.001 && atom.depth > bestDepth)) {
        bestDistance = distance
        bestDepth = atom.depth
        bestIndex = atom.index
      }
    }
    return bestIndex
  }

  private completeAtomSelection(event: PointerEvent, point: ScreenPoint) {
    const additive = event.ctrlKey || event.metaKey
    const start = this.selectionStart ?? point
    const end = this.selectionEnd ?? point
    const width = Math.abs(end.x - start.x)
    const height = Math.abs(end.y - start.y)

    if (width <= 4 && height <= 4) {
      const picked = this.pickAtomAt(point.x, point.y)
      if (picked === null) {
        this.lastLeftClickTime = 0
        this.lastLeftClickAtom = null
        if (!additive) this.replaceSelection([])
        return
      }
      const now = performance.now()
      const isDoubleClick = !additive && this.lastLeftClickAtom === picked && now - this.lastLeftClickTime <= 350
      if (additive) {
        this.lastLeftClickTime = 0
        this.lastLeftClickAtom = null
        this.toggleAtomSelection(picked)
      } else {
        this.replaceSelection([picked])
        if (isDoubleClick) {
          this.lastLeftClickTime = 0
          this.lastLeftClickAtom = null
          this.onAtomDoubleClick?.(this.toSourceAtomIndex(picked))
        } else {
          this.lastLeftClickTime = now
          this.lastLeftClickAtom = picked
        }
      }
      this.hoveredAtom = picked
      return
    }

    this.lastLeftClickTime = 0
    this.lastLeftClickAtom = null
    const indices = this.atomIndicesInSelectionRect(start, end)
    if (!indices.length) {
      if (!additive) this.replaceSelection([])
      return
    }
    if (additive) this.appendSelection(indices)
    else this.replaceSelection(indices)
  }

  private atomIndicesInSelectionRect(start: ScreenPoint, end: ScreenPoint) {
    const left = Math.min(start.x, end.x)
    const right = Math.max(start.x, end.x)
    const top = Math.min(start.y, end.y)
    const bottom = Math.max(start.y, end.y)
    return this.ensureProjectedAtoms()
      .filter(atom => atom.x >= left && atom.x <= right && atom.y >= top && atom.y <= bottom)
      .map(atom => atom.index)
      .sort((leftIndex, rightIndex) => leftIndex - rightIndex)
  }

  private replaceSelection(indices: number[]) {
    this.selectedAtomOrder = this.uniqueValidAtomIndices(indices)
    this.renderer.setSelectedAtoms(this.selectedAtomOrder)
    this.emitSelectionChange()
  }

  private appendSelection(indices: number[]) {
    const next = [...this.selectedAtomOrder]
    const selected = new Set(next)
    for (const index of indices) {
      if (selected.has(index)) continue
      selected.add(index)
      next.push(index)
    }
    this.selectedAtomOrder = this.uniqueValidAtomIndices(next)
    this.renderer.setSelectedAtoms(this.selectedAtomOrder)
    this.emitSelectionChange()
  }

  private toggleAtomSelection(index: number) {
    if (this.selectedAtomOrder.includes(index)) {
      this.selectedAtomOrder = this.selectedAtomOrder.filter(selected => selected !== index)
      this.renderer.setSelectedAtoms(this.selectedAtomOrder)
      this.emitSelectionChange()
      return
    }
    this.appendSelection([index])
  }

  private uniqueValidAtomIndices(indices: number[]) {
    const nAtoms = this.frame?.nAtoms ?? 0
    const seen = new Set<number>()
    const output: number[] = []
    for (const index of indices) {
      if (!Number.isInteger(index) || index < 0 || index >= nAtoms || seen.has(index) || this.isDisplayAtomHidden(index)) continue
      seen.add(index)
      output.push(index)
    }
    return output
  }

  private requestRender() {
    if (this.rafHandle) return
    this.rafHandle = window.requestAnimationFrame(() => {
      this.rafHandle = 0
      this.render()
    })
  }

  private invalidateProjectedAtoms() {
    this.projectedAtomsDirty = true
  }

  private render() {
    this.renderer.setView({
      width: this.width,
      height: this.height,
      dpr: this.dpr,
      center: this.center,
      sceneRadius: this.sceneRadius,
      baseScale: this.baseScale,
      zoom: this.zoom,
      panX: this.panX,
      panY: this.panY,
      transform: this.transform
    })

    if (!this.frame) {
      this.projectedAtoms = []
      this.clearProjectedPickBuckets()
      this.projectedAtomsDirty = false
      if (this.overlayHasContent) {
        const overlay = this.overlayContext
        overlay.setTransform(this.dpr, 0, 0, this.dpr, 0, 0)
        overlay.clearRect(0, 0, this.width, this.height)
        this.overlayHasContent = false
      }
      this.renderer.clear()
      return
    }

    this.renderer.render()

    const overlay = this.overlayContext
    overlay.setTransform(this.dpr, 0, 0, this.dpr, 0, 0)
    overlay.clearRect(0, 0, this.width, this.height)

    const showLabels = this.labelsVisible()
    const hasHover = this.hoveredAtom !== null
    const hasSelection = this.selectedAtomOrder.length > 0
    const hasSelectionBox = Boolean(this.selectionStart && this.selectionEnd)

    if (!showLabels && !hasHover && !hasSelection && !hasSelectionBox) {
      this.drawAxes(overlay)
      this.overlayHasContent = true
      return
    }

    const atoms = showLabels ? this.projectLabelAtoms() : []
    const hoveredAtom = hasHover && this.hoveredAtom !== null ? this.projectAtom(this.hoveredAtom) : null
    const selectedAtoms = this.selectedAtomOrder.length <= 4
      ? this.selectedAtomOrder.map(index => this.projectAtom(index)).filter((atom): atom is ProjectedAtom => Boolean(atom))
      : []
    this.drawOverlay(overlay, atoms, hoveredAtom, selectedAtoms)
    this.overlayHasContent = true
  }

  private projectAtoms() {
    if (!this.frame) {
      this.projectedAtoms = []
      this.clearProjectedPickBuckets()
      this.projectedAtomsDirty = false
      return []
    }
    const atoms: ProjectedAtom[] = []
    for (let index = 0; index < this.frame.nAtoms; index += 1) {
      if (this.isDisplayAtomHidden(index)) continue
      const atom = this.projectAtom(index)
      if (atom) atoms.push(atom)
    }
    this.projectedAtoms = atoms
    this.rebuildProjectedPickBuckets(atoms)
    this.projectedAtomsDirty = false
    return atoms
  }

  private rebuildProjectedPickBuckets(atoms: ProjectedAtom[]) {
    const columns = Math.max(1, Math.ceil((this.width + PICK_BUCKET_MARGIN * 2) / PICK_BUCKET_SIZE))
    const rows = Math.max(1, Math.ceil((this.height + PICK_BUCKET_MARGIN * 2) / PICK_BUCKET_SIZE))
    const buckets = Array.from({ length: columns * rows }, () => [] as ProjectedAtom[])

    for (const atom of atoms) {
      const column = Math.floor((atom.x + PICK_BUCKET_MARGIN) / PICK_BUCKET_SIZE)
      const row = Math.floor((atom.y + PICK_BUCKET_MARGIN) / PICK_BUCKET_SIZE)
      if (column < 0 || row < 0 || column >= columns || row >= rows) continue
      buckets[row * columns + column]?.push(atom)
    }

    this.projectedPickBuckets = buckets
    this.projectedPickColumns = columns
    this.projectedPickRows = rows
  }

  private projectedPickCandidates(x: number, y: number, fallback: ProjectedAtom[]) {
    if (!this.projectedPickBuckets.length || !this.projectedPickColumns || !this.projectedPickRows) return fallback
    const centerColumn = Math.floor((x + PICK_BUCKET_MARGIN) / PICK_BUCKET_SIZE)
    const centerRow = Math.floor((y + PICK_BUCKET_MARGIN) / PICK_BUCKET_SIZE)
    const candidates: ProjectedAtom[] = []
    for (let row = centerRow - 1; row <= centerRow + 1; row += 1) {
      if (row < 0 || row >= this.projectedPickRows) continue
      for (let column = centerColumn - 1; column <= centerColumn + 1; column += 1) {
        if (column < 0 || column >= this.projectedPickColumns) continue
        const bucket = this.projectedPickBuckets[row * this.projectedPickColumns + column]
        if (!bucket?.length) continue
        for (const atom of bucket) candidates.push(atom)
      }
    }
    return candidates
  }

  private clearProjectedPickBuckets() {
    this.projectedPickBuckets = []
    this.projectedPickColumns = 0
    this.projectedPickRows = 0
  }

  private ensureProjectedAtoms() {
    if (this.projectedAtomsDirty) return this.projectAtoms()
    return this.projectedAtoms
  }

  private projectAtom(index: number): ProjectedAtom | null {
    if (!this.frame || index < 0 || index >= this.frame.nAtoms) return null
    const offset = index * 3
    const world: Vec3 = [
      this.frame.positions[offset] ?? 0,
      this.frame.positions[offset + 1] ?? 0,
      this.frame.positions[offset + 2] ?? 0
    ]
    const projected = this.projectPoint(world)
    return this.projectedAtomFromScreen(index, world, projected.x, projected.y, projected.depth)
  }

  private projectLabelAtoms() {
    const frame = this.frame
    if (!frame?.nAtoms) return []
    const columns = Math.max(1, Math.ceil(this.width / LABEL_GRID_WIDTH))
    const rows = Math.max(1, Math.ceil(this.height / LABEL_GRID_HEIGHT))
    const candidates = new Array<ProjectedAtom | null>(columns * rows).fill(null)
    const stride = labelProjectionStride(frame.nAtoms)
    const m = this.transform
    const scale = this.baseScale * this.zoom
    const screenCenterX = this.width / 2 + this.panX
    const screenCenterY = this.height / 2 + this.panY

    for (let index = 0; index < frame.nAtoms; index += stride) {
      if (this.isDisplayAtomHidden(index)) continue
      const offset = index * 3
      const x = (frame.positions[offset] ?? 0) - this.center[0]
      const y = (frame.positions[offset + 1] ?? 0) - this.center[1]
      const z = (frame.positions[offset + 2] ?? 0) - this.center[2]
      const x2 = m[0] * x + m[1] * y + m[2] * z
      const y2 = m[3] * x + m[4] * y + m[5] * z
      const z2 = m[6] * x + m[7] * y + m[8] * z
      const screenX = screenCenterX + x2 * scale
      const screenY = screenCenterY - y2 * scale
      if (screenX < -LABEL_GRID_MARGIN || screenY < -LABEL_GRID_MARGIN || screenX > this.width + LABEL_GRID_MARGIN || screenY > this.height + LABEL_GRID_MARGIN) continue

      const column = Math.floor(clamp(screenX, 0, this.width - 1) / LABEL_GRID_WIDTH)
      const row = Math.floor(clamp(screenY, 0, this.height - 1) / LABEL_GRID_HEIGHT)
      const candidateIndex = row * columns + column
      const current = candidates[candidateIndex]
      if (current && current.depth >= z2) continue
      candidates[candidateIndex] = this.projectedAtomFromScreen(index, [x + this.center[0], y + this.center[1], z + this.center[2]], screenX, screenY, z2)
    }

    return candidates
      .filter((atom): atom is ProjectedAtom => Boolean(atom))
      .sort((left, right) => right.depth - left.depth)
  }

  private projectedAtomFromScreen(index: number, world: Vec3, x: number, y: number, depth: number): ProjectedAtom | null {
    if (!this.frame || index < 0 || index >= this.frame.nAtoms) return null
    const symbol = this.frame.symbols[index] ?? elementFromNumber(this.frame.numbers[index]) ?? 'X'
    const radius = atomScreenRadiusForMode(symbol, this.modeCodeForDisplayAtom(index), this.style, this.baseScale * this.zoom)
    return {
      index,
      x,
      y,
      depth,
      radius,
      color: elementColor(symbol),
      symbol,
      tag: this.frame.tags?.[index] ?? 0,
      fixed: this.frame.fixedMask?.[index] === 1,
      position: world
    }
  }

  private projectPoint(point: Vec3) {
    const x = point[0] - this.center[0]
    const y = point[1] - this.center[1]
    const z = point[2] - this.center[2]
    const m = this.transform
    const x2 = m[0] * x + m[1] * y + m[2] * z
    const y2 = m[3] * x + m[4] * y + m[5] * z
    const z2 = m[6] * x + m[7] * y + m[8] * z
    const scale = this.baseScale * this.zoom
    return {
      x: this.width / 2 + this.panX + x2 * scale,
      y: this.height / 2 + this.panY - y2 * scale,
      depth: z2
    }
  }

  private drawOverlay(context: CanvasRenderingContext2D, atoms: ProjectedAtom[], hoveredAtom: ProjectedAtom | null, selectedAtoms: ProjectedAtom[]) {
    this.drawAxes(context)
    this.drawHoveredAtomMarker(context, hoveredAtom)
    this.drawLabels(context, atoms, hoveredAtom)
    this.drawSelectedAtomMarkers(context, selectedAtoms)
    this.drawSelectionInfo(context)
    this.drawSelectionBox(context)
  }

  private drawHoveredAtomMarker(context: CanvasRenderingContext2D, atom: ProjectedAtom | null) {
    if (!atom) return
    if (atom.x < -atom.radius || atom.y < -atom.radius || atom.x > this.width + atom.radius || atom.y > this.height + atom.radius) return
    context.save()
    context.strokeStyle = 'rgba(23, 107, 135, 0.88)'
    context.lineWidth = 2.2
    context.beginPath()
    context.arc(atom.x, atom.y, atom.radius + 3, 0, Math.PI * 2)
    context.stroke()
    context.restore()
  }

  private drawAxes(context: CanvasRenderingContext2D) {
    const size = 96
    const left = this.width - size - 10
    const top = this.height - size - 10
    const origin = { x: left + size * 0.48, y: top + size * 0.58 }
    const length = 38
    const axes = [
      this.projectAxis('X', '#ff3b30', [1, 0, 0], origin, length),
      this.projectAxis('Y', '#34c759', [0, 1, 0], origin, length),
      this.projectAxis('Z', '#0a84ff', [0, 0, 1], origin, length)
    ]

    context.save()
    context.fillStyle = 'rgba(255, 255, 255, 0.82)'
    context.strokeStyle = 'rgba(31, 41, 55, 0.18)'
    context.lineWidth = 1
    roundedRect(context, left, top, size, size, 7)
    context.fill()
    context.stroke()
    context.font = '800 11px Inter, system-ui, sans-serif'
    context.textAlign = 'center'
    context.textBaseline = 'middle'
    context.lineCap = 'round'
    context.lineJoin = 'round'

    for (const axis of axes.filter(axis => axis.depth < 0).sort((a, b) => a.depth - b.depth)) {
      this.drawAxisArrow(context, origin, axis)
    }
    this.drawAxisOrigin(context, origin)
    for (const axis of axes.filter(axis => axis.depth >= 0).sort((a, b) => a.depth - b.depth)) {
      this.drawAxisArrow(context, origin, axis)
    }
    context.restore()
  }

  private projectAxis(label: string, color: string, vector: Vec3, origin: ScreenPoint, length: number) {
    const m = this.transform
    const x = m[0] * vector[0] + m[1] * vector[1] + m[2] * vector[2]
    const y = m[3] * vector[0] + m[4] * vector[1] + m[5] * vector[2]
    const depth = m[6] * vector[0] + m[7] * vector[1] + m[8] * vector[2]
    const perspective = clamp(1 + depth * 0.22, 0.72, 1.24)
    return {
      label,
      color,
      depth,
      perspective,
      end: {
        x: origin.x + x * length * perspective,
        y: origin.y - y * length * perspective
      }
    }
  }

  private drawAxisOrigin(context: CanvasRenderingContext2D, origin: ScreenPoint) {
    const gradient = context.createRadialGradient(origin.x - 2.5, origin.y - 3, 1, origin.x, origin.y, 7)
    gradient.addColorStop(0, '#ffffff')
    gradient.addColorStop(0.62, '#9aa8b5')
    gradient.addColorStop(1, '#26323f')
    context.save()
    context.fillStyle = gradient
    context.strokeStyle = 'rgba(17, 24, 39, 0.38)'
    context.lineWidth = 1
    context.beginPath()
    context.arc(origin.x, origin.y, 6.4, 0, Math.PI * 2)
    context.fill()
    context.stroke()
    context.restore()
  }

  private drawAxisArrow(
    context: CanvasRenderingContext2D,
    origin: ScreenPoint,
    axis: { label: string; color: string; depth: number; perspective: number; end: ScreenPoint }
  ) {
    const dx = axis.end.x - origin.x
    const dy = axis.end.y - origin.y
    const length = Math.hypot(dx, dy)
    const frontness = clamp((axis.depth + 1) / 2, 0, 1)
    const lineWidth = 1.5 + frontness * 1.7
    context.save()
    context.globalAlpha = 0.48 + frontness * 0.5
    context.strokeStyle = axis.color
    context.fillStyle = axis.color
    context.lineWidth = lineWidth + 2
    context.strokeStyle = 'rgba(255, 255, 255, 0.9)'
    context.beginPath()
    context.moveTo(origin.x, origin.y)
    context.lineTo(axis.end.x, axis.end.y)
    context.stroke()

    if (length < 7) {
      const radius = 4.6 + axis.perspective * 2.2
      context.strokeStyle = 'rgba(17, 24, 39, 0.58)'
      context.fillStyle = axis.color
      context.lineWidth = 1.2
      context.beginPath()
      context.arc(axis.end.x, axis.end.y, radius, 0, Math.PI * 2)
      context.fill()
      context.stroke()
      context.fillText(axis.label, axis.end.x + 12, axis.end.y - 9)
      context.restore()
      return
    }

    const unitX = dx / length
    const unitY = dy / length
    const perpX = -unitY
    const perpY = unitX
    const headLength = clamp(8.2 * axis.perspective, 6, 11)
    const headWidth = clamp(5.5 * axis.perspective, 4, 8)
    const baseX = axis.end.x - unitX * headLength
    const baseY = axis.end.y - unitY * headLength

    const rodGradient = context.createLinearGradient(origin.x, origin.y, axis.end.x, axis.end.y)
    rodGradient.addColorStop(0, darkenColor(axis.color, 0.22))
    rodGradient.addColorStop(1, axis.color)
    context.strokeStyle = rodGradient
    context.lineWidth = lineWidth
    context.beginPath()
    context.moveTo(origin.x, origin.y)
    context.lineTo(baseX, baseY)
    context.stroke()

    context.strokeStyle = 'rgba(17, 24, 39, 0.42)'
    context.fillStyle = axis.color
    context.lineWidth = 0.8
    context.beginPath()
    context.moveTo(axis.end.x, axis.end.y)
    context.lineTo(baseX + perpX * headWidth, baseY + perpY * headWidth)
    context.lineTo(baseX - perpX * headWidth, baseY - perpY * headWidth)
    context.closePath()
    context.fill()
    context.stroke()

    context.fillStyle = '#111827'
    context.strokeStyle = 'rgba(255, 255, 255, 0.9)'
    context.lineWidth = 3
    const labelX = axis.end.x + unitX * 10
    const labelY = axis.end.y + unitY * 10
    context.strokeText(axis.label, labelX, labelY)
    context.fillText(axis.label, labelX, labelY)
    context.restore()
  }

  private drawSelectedAtomMarkers(context: CanvasRenderingContext2D, atoms: ProjectedAtom[]) {
    if (!atoms.length) return
    const showOrderBadges = this.selectedAtomOrder.length <= 4
    context.save()
    context.font = '800 10px Inter, system-ui, sans-serif'
    context.textAlign = 'center'
    context.textBaseline = 'middle'
    for (let orderIndex = 0; orderIndex < atoms.length; orderIndex += 1) {
      const atom = atoms[orderIndex]
      if (showOrderBadges) {
        const x = atom.x + atom.radius * 0.72
        const y = atom.y - atom.radius * 0.72
        context.fillStyle = '#faff00'
        context.strokeStyle = 'rgba(0, 0, 0, 0.82)'
        context.lineWidth = 2.5
        context.beginPath()
        context.arc(x, y, 9, 0, Math.PI * 2)
        context.fill()
        context.stroke()
        context.fillStyle = '#111827'
        context.fillText(String(orderIndex + 1), x, y + 0.5)
      }
    }
    context.restore()
  }

  private drawSelectionInfo(context: CanvasRenderingContext2D) {
    const lines = this.selectionInfoLines()
    if (!lines.length) return

    context.save()
    context.font = '750 12px Inter, system-ui, sans-serif'
    context.textBaseline = 'middle'
    const paddingX = 10
    const paddingY = 8
    const lineHeight = 17
    const maxWidth = Math.max(120, Math.min(360, this.width - 24))
    const measuredWidth = Math.max(...lines.map(line => context.measureText(line).width))
    const width = Math.min(maxWidth, Math.max(120, measuredWidth + paddingX * 2))
    const height = paddingY * 2 + lineHeight * lines.length
    const left = 10
    const top = Math.max(10, this.height - height - 10)

    context.fillStyle = 'rgba(255, 255, 255, 0.9)'
    context.strokeStyle = 'rgba(89, 101, 121, 0.18)'
    context.lineWidth = 1
    roundedRect(context, left, top, width, height, 6)
    context.fill()
    context.stroke()

    context.save()
    context.beginPath()
    roundedRect(context, left, top, width, height, 6)
    context.clip()
    context.fillStyle = '#26323f'
    for (let index = 0; index < lines.length; index += 1) {
      const y = top + paddingY + lineHeight * index + lineHeight / 2
      context.fillText(lines[index], left + paddingX, y, width - paddingX * 2)
    }
    context.restore()
    context.restore()
  }

  private selectionInfoLines() {
    if (!this.selectedAtomOrder.length) return []
    if (this.selectedAtomOrder.length > 4) return [this.selectionSummaryLabel(this.selectedAtomOrder)]

    const atoms = this.selectedAtomOrder
      .map(index => this.selectedAtomDetails(index))
      .filter((atom): atom is SelectedAtomDetails => Boolean(atom))
    if (!atoms.length) return []
    if (atoms.length === 1) return [this.selectionAtomLabel(atoms[0])]

    const label = atoms.slice(0, 4).map(atom => atom.symbol).join('-')
    if (atoms.length === 2) {
      return [`${label} ${formatMeasurement(distance(atoms[0].position, atoms[1].position), 3)} \u00c5`]
    }
    if (atoms.length === 3) {
      return [`${label} ${formatMeasurement(angleDegrees(atoms[0].position, atoms[1].position, atoms[2].position), 1)}\u00b0`]
    }
    if (atoms.length === 4) {
      return [`${label} ${formatMeasurement(dihedralDegrees(atoms[0].position, atoms[1].position, atoms[2].position, atoms[3].position), 1)}\u00b0`]
    }
    return [elementCountSummary(atoms.map(atom => atom.symbol), atoms.length)]
  }

  private selectionSummaryLabel(indices: number[]) {
    if (!this.frame) return ''
    const symbols: string[] = []
    for (const index of indices) {
      if (index < 0 || index >= this.frame.nAtoms) continue
      symbols.push(this.frame.symbols[index] ?? elementFromNumber(this.frame.numbers[index]) ?? 'X')
    }
    return elementCountSummary(symbols, symbols.length)
  }

  private selectedAtomDetails(index: number): SelectedAtomDetails | null {
    if (!this.frame || index < 0 || index >= this.frame.nAtoms) return null
    const offset = index * 3
    const symbol = this.frame.symbols[index] ?? elementFromNumber(this.frame.numbers[index]) ?? 'X'
    return {
      index,
      symbol,
      tag: this.frame.tags?.[index] ?? 0,
      fixed: this.frame.fixedMask?.[index] === 1,
      position: [
        this.frame.positions[offset] ?? 0,
        this.frame.positions[offset + 1] ?? 0,
        this.frame.positions[offset + 2] ?? 0
      ] as Vec3
    }
  }

  private selectionAtomLabel(atom: SelectedAtomDetails) {
    const fixed = atom.fixed ? ' fixed' : ''
    return `#${this.displayAtomIndex(atom.index)} ${atom.symbol} tag=${atom.tag}${fixed} (${atom.position[0].toFixed(3)}, ${atom.position[1].toFixed(3)}, ${atom.position[2].toFixed(3)})`
  }

  private drawLabels(context: CanvasRenderingContext2D, atoms: ProjectedAtom[], hovered: ProjectedAtom | null) {
    const showLabels = this.labelsVisible()
    if (!showLabels && !hovered) return

    context.save()
    context.font = '700 11px Inter, system-ui, sans-serif'
    context.textBaseline = 'middle'
    context.lineJoin = 'round'
    const occupied: Array<{ x: number; y: number; width: number; height: number }> = []
    const sortedAtoms = atoms
    const maxLabels = atoms.length <= 500 ? atoms.length : this.labelOptions.maxLabels
    let drawn = 0

    if (showLabels) {
      for (const atom of sortedAtoms) {
        if (drawn >= maxLabels) break
        const text = this.atomLabel(atom)
        if (!text) continue
        const metrics = context.measureText(text)
        const width = metrics.width + 8
        const height = 15
        const x = atom.x + Math.max(4, atom.radius * 0.28)
        const y = atom.y - Math.max(2, atom.radius * 0.18)
        const box = { x: x - 4, y: y - height / 2, width, height }
        if (box.x < 0 || box.y < 0 || box.x + box.width > this.width || box.y + box.height > this.height) continue
        if (intersectsAny(box, occupied)) continue
        occupied.push(box)
        this.drawText(context, text, x, y, labelColor(atom.color))
        drawn += 1
      }
    }

    if (hovered) {
      const text = this.hoverLabel(hovered)
      const x = clamp(hovered.x + hovered.radius + 10, 8, this.width - 8)
      const y = clamp(hovered.y - hovered.radius - 12, 10, this.height - 10)
      this.drawText(context, text, x, y, '#111827', true)
    }
    context.restore()
  }

  private labelsVisible() {
    return this.labelOptions.showAtomIndex || this.labelOptions.showAtomTag
  }

  private drawSelectionBox(context: CanvasRenderingContext2D) {
    if (!this.selectionStart || !this.selectionEnd) return
    const left = Math.min(this.selectionStart.x, this.selectionEnd.x)
    const top = Math.min(this.selectionStart.y, this.selectionEnd.y)
    const width = Math.abs(this.selectionEnd.x - this.selectionStart.x)
    const height = Math.abs(this.selectionEnd.y - this.selectionStart.y)
    if (width < 2 && height < 2) return
    context.save()
    context.fillStyle = 'rgba(23, 107, 135, 0.08)'
    context.strokeStyle = 'rgba(23, 107, 135, 0.72)'
    context.lineWidth = 1
    context.setLineDash([4, 3])
    context.fillRect(left, top, width, height)
    context.strokeRect(left + 0.5, top + 0.5, width, height)
    context.restore()
  }

  private atomLabel(atom: ProjectedAtom) {
    const parts: string[] = []
    if (this.labelOptions.showAtomIndex) parts.push(String(this.displayAtomIndex(atom.index)))
    if (this.labelOptions.showAtomTag) parts.push(`T${atom.tag}`)
    return parts.join(' ')
  }

  private hoverLabel(atom: ProjectedAtom) {
    const fixed = atom.fixed ? ' fixed' : ''
    return `#${this.displayAtomIndex(atom.index)} ${atom.symbol} tag=${atom.tag}${fixed} (${atom.position[0].toFixed(3)}, ${atom.position[1].toFixed(3)}, ${atom.position[2].toFixed(3)})`
  }

  private displayAtomIndex(index: number) {
    return index + this.labelOptions.atomIndexBase
  }

  private drawText(context: CanvasRenderingContext2D, text: string, x: number, y: number, color: string, background = false) {
    if (background) {
      const metrics = context.measureText(text)
      const width = metrics.width + 10
      const height = 18
      const left = Math.min(x, this.width - width - 6)
      const top = clamp(y - height / 2, 6, this.height - height - 6)
      context.fillStyle = 'rgba(255, 255, 255, 0.9)'
      context.strokeStyle = 'rgba(89, 101, 121, 0.2)'
      context.lineWidth = 1
      roundedRect(context, left, top, width, height, 5)
      context.fill()
      context.stroke()
      x = left + 5
      y = top + height / 2
    }
    context.lineWidth = 3
    context.strokeStyle = color === '#ffffff' ? 'rgba(17, 24, 39, 0.68)' : 'rgba(255, 255, 255, 0.88)'
    context.fillStyle = color
    context.strokeText(text, x, y)
    context.fillText(text, x, y)
  }

  private syncSelectionForFrame(keepSelection: boolean, pushToRenderer = true) {
    const prevLength = this.selectedAtomOrder.length
    this.selectedAtomOrder = keepSelection ? this.uniqueValidAtomIndices(this.selectedAtomOrder) : []
    if (pushToRenderer) this.renderer.setSelectedAtoms(this.selectedAtomOrder)
    if (this.hoveredAtom !== null && (this.hoveredAtom < 0 || this.hoveredAtom >= (this.frame?.nAtoms ?? 0) || this.isDisplayAtomHidden(this.hoveredAtom))) {
      this.hoveredAtom = null
    }
    if (this.selectedAtomOrder.length !== prevLength) {
      this.emitSelectionChange()
    }
  }

  private updateBounds() {
    if (!this.frame || (!this.frame.nAtoms && !this.volumeBounds)) {
      this.center = [0, 0, 0]
      this.sceneRadius = 1
      this.updateFitScale()
      return
    }
    let minX = Number.POSITIVE_INFINITY
    let minY = Number.POSITIVE_INFINITY
    let minZ = Number.POSITIVE_INFINITY
    let maxX = Number.NEGATIVE_INFINITY
    let maxY = Number.NEGATIVE_INFINITY
    let maxZ = Number.NEGATIVE_INFINITY
    for (let index = 0; index < this.frame.nAtoms; index += 1) {
      const offset = index * 3
      const x = this.frame.positions[offset] ?? 0
      const y = this.frame.positions[offset + 1] ?? 0
      const z = this.frame.positions[offset + 2] ?? 0
      minX = Math.min(minX, x)
      minY = Math.min(minY, y)
      minZ = Math.min(minZ, z)
      maxX = Math.max(maxX, x)
      maxY = Math.max(maxY, y)
      maxZ = Math.max(maxZ, z)
    }
    for (const [column, row, layer] of this.volumeBounds ?? []) {
      minX = Math.min(minX, column)
      minY = Math.min(minY, row)
      minZ = Math.min(minZ, layer)
      maxX = Math.max(maxX, column)
      maxY = Math.max(maxY, row)
      maxZ = Math.max(maxZ, layer)
    }
    this.center = [(minX + maxX) / 2, (minY + maxY) / 2, (minZ + maxZ) / 2]
    const dx = maxX - minX
    const dy = maxY - minY
    const dz = maxZ - minZ
    this.sceneRadius = Math.max(1, Math.sqrt(dx * dx + dy * dy + dz * dz) / 2 + 0.8)
    this.updateFitScale()
  }

  private updateFitScale() {
    this.baseScale = Math.min(this.width, this.height) / Math.max(1, this.sceneRadius * 2.45)
  }

  private resetCamera() {
    this.transform = createInitialTransform()
    this.zoom = 1
    this.panX = 0
    this.panY = 0
    this.updateFitScale()
    this.invalidateProjectedAtoms()
  }

  private rotateOrbit(deltaYaw: number, deltaPitch: number) {
    const cosY = Math.cos(deltaYaw)
    const sinY = Math.sin(deltaYaw)
    const cosX = Math.cos(deltaPitch)
    const sinX = Math.sin(deltaPitch)
    const m = this.transform

    const row0x = m[0]
    const row0y = m[1]
    const row0z = m[2]
    const row1x = m[3]
    const row1y = m[4]
    const row1z = m[5]
    const row2x = m[6]
    const row2y = m[7]
    const row2z = m[8]

    const yawRow0x = cosY * row0x + sinY * row2x
    const yawRow0y = cosY * row0y + sinY * row2y
    const yawRow0z = cosY * row0z + sinY * row2z
    const yawRow2x = -sinY * row0x + cosY * row2x
    const yawRow2y = -sinY * row0y + cosY * row2y
    const yawRow2z = -sinY * row0z + cosY * row2z

    m[0] = yawRow0x
    m[1] = yawRow0y
    m[2] = yawRow0z
    m[3] = cosX * row1x - sinX * yawRow2x
    m[4] = cosX * row1y - sinX * yawRow2y
    m[5] = cosX * row1z - sinX * yawRow2z
    m[6] = sinX * row1x + cosX * yawRow2x
    m[7] = sinX * row1y + cosX * yawRow2y
    m[8] = sinX * row1z + cosX * yawRow2z

    this.normalizeTransform()
  }

  private rotateRoll(deltaRoll: number) {
    const cosR = Math.cos(deltaRoll)
    const sinR = Math.sin(deltaRoll)
    const m = this.transform

    const row0x = m[0]
    const row0y = m[1]
    const row0z = m[2]
    const row1x = m[3]
    const row1y = m[4]
    const row1z = m[5]

    m[0] = cosR * row0x - sinR * row1x
    m[1] = cosR * row0y - sinR * row1y
    m[2] = cosR * row0z - sinR * row1z
    m[3] = sinR * row0x + cosR * row1x
    m[4] = sinR * row0y + cosR * row1y
    m[5] = sinR * row0z + cosR * row1z

    this.normalizeTransform()
  }

  private normalizeTransform() {
    const m = this.transform
    const len0 = Math.hypot(m[0], m[1], m[2]) || 1
    m[0] /= len0
    m[1] /= len0
    m[2] /= len0

    const dot01 = m[0] * m[3] + m[1] * m[4] + m[2] * m[5]
    m[3] -= dot01 * m[0]
    m[4] -= dot01 * m[1]
    m[5] -= dot01 * m[2]
    const len1 = Math.hypot(m[3], m[4], m[5]) || 1
    m[3] /= len1
    m[4] /= len1
    m[5] /= len1

    m[6] = m[1] * m[5] - m[2] * m[4]
    m[7] = m[2] * m[3] - m[0] * m[5]
    m[8] = m[0] * m[4] - m[1] * m[3]
  }
}

function normalizeFrame(frame: StructureFrame): InternalFrame {
  const nAtoms = inferAtomCount(frame)
  const symbols = normalizeSymbols(frame.symbols, frame.numbers, nAtoms)
  const numbers = normalizeNumbers(frame.numbers, nAtoms)
  return {
    frameIndex: frame.frameIndex,
    nAtoms,
    symbols,
    numbers,
    positions: normalizePositions(frame.positions, nAtoms),
    cell: normalizeCell(frame.cell),
    pbc: frame.pbc,
    tags: normalizeTags(frame.tags, nAtoms),
    fixedMask: normalizeFixedMask(frame.fixedMask, frame.fixedIndices, nAtoms),
    energy: frame.energy,
    fmax: frame.fmax
  }
}

function cloneDisplayOptions(options: typeof DEFAULT_DISPLAY_OPTIONS) {
  return {
    supercell: { ...options.supercell },
    wrap: options.wrap,
    wrapMode: options.wrapMode
  }
}

function normalizeDisplayOptions(options?: StructureDisplayOptions) {
  const wrapMode: WrapMode =
    options?.wrapMode === 'atom' || options?.wrapMode === 'molecule' || options?.wrapMode === 'off'
      ? options.wrapMode
      : options?.wrap
        ? 'atom'
        : DEFAULT_DISPLAY_OPTIONS.wrapMode
  return {
    supercell: {
      x: normalizeSupercellMultiplier(options?.supercell?.x ?? DEFAULT_DISPLAY_OPTIONS.supercell.x),
      y: normalizeSupercellMultiplier(options?.supercell?.y ?? DEFAULT_DISPLAY_OPTIONS.supercell.y),
      z: normalizeSupercellMultiplier(options?.supercell?.z ?? DEFAULT_DISPLAY_OPTIONS.supercell.z)
    },
    wrap: wrapMode !== 'off',
    wrapMode
  }
}

function normalizeSupercellMultiplier(value: number | undefined) {
  const numeric = Number(value)
  if (!Number.isFinite(numeric)) return 1
  return Math.min(10, Math.max(1, Math.round(numeric)))
}

function displayOptionsEqual(left: ReturnType<typeof normalizeDisplayOptions>, right: ReturnType<typeof normalizeDisplayOptions>) {
  return (
    left.wrap === right.wrap &&
    left.wrapMode === right.wrapMode &&
    left.supercell.x === right.supercell.x &&
    left.supercell.y === right.supercell.y &&
    left.supercell.z === right.supercell.z
  )
}

function buildDisplayFrame(source: InternalFrame, options: ReturnType<typeof normalizeDisplayOptions>): InternalFrame {
  const cell = source.cell && hasCell(source.cell) ? source.cell : undefined
  const wrapBasis = cell ? buildWrapBasis(cell, source.pbc) : null
  const wrap = options.wrapMode === 'atom' && Boolean(wrapBasis)
  const { x: copiesX, y: copiesY, z: copiesZ } = displaySupercellCopies(source, options)
  const copyCount = copiesX * copiesY * copiesZ
  const cellCopies = cell ? { x: copiesX, y: copiesY, z: copiesZ } : undefined
  if (!wrap && copyCount === 1) return cellCopies ? { ...source, cellCopies } : source

  const nAtoms = source.nAtoms
  const totalAtoms = nAtoms * copyCount
  const positions = new Float32Array(totalAtoms * 3)
  const reuseMetadata = copyCount === 1
  const tags = reuseMetadata ? source.tags : (source.tags ? new Int32Array(totalAtoms) : undefined)
  const fixedMask = reuseMetadata ? source.fixedMask : (source.fixedMask ? new Uint8Array(totalAtoms) : undefined)
  const symbols = reuseMetadata ? source.symbols : new Array<string>(totalAtoms)
  const numbers = reuseMetadata ? source.numbers : new Array<number>(totalAtoms)
  const a0 = cell?.[0] ?? 0
  const a1 = cell?.[1] ?? 0
  const a2 = cell?.[2] ?? 0
  const b0 = cell?.[3] ?? 0
  const b1 = cell?.[4] ?? 0
  const b2 = cell?.[5] ?? 0
  const c0 = cell?.[6] ?? 0
  const c1 = cell?.[7] ?? 0
  const c2 = cell?.[8] ?? 0
  const wb = wrapBasis?.basis
  const wa0 = wb?.[0] ?? 0
  const wa1 = wb?.[1] ?? 0
  const wa2 = wb?.[2] ?? 0
  const wb0 = wb?.[3] ?? 0
  const wb1 = wb?.[4] ?? 0
  const wb2 = wb?.[5] ?? 0
  const wc0 = wb?.[6] ?? 0
  const wc1 = wb?.[7] ?? 0
  const wc2 = wb?.[8] ?? 0
  const inverse = wrapBasis?.inverse
  const wrapX = wrapBasis?.wrapAxes[0] ?? false
  const wrapY = wrapBasis?.wrapAxes[1] ?? false
  const wrapZ = wrapBasis?.wrapAxes[2] ?? false
  const inv0 = inverse?.[0] ?? 0
  const inv1 = inverse?.[1] ?? 0
  const inv2 = inverse?.[2] ?? 0
  const inv3 = inverse?.[3] ?? 0
  const inv4 = inverse?.[4] ?? 0
  const inv5 = inverse?.[5] ?? 0
  const inv6 = inverse?.[6] ?? 0
  const inv7 = inverse?.[7] ?? 0
  const inv8 = inverse?.[8] ?? 0
  const srcPositions = source.positions
  let outputIndex = 0

  for (let ix = 0; ix < copiesX; ix += 1) {
    for (let iy = 0; iy < copiesY; iy += 1) {
      for (let iz = 0; iz < copiesZ; iz += 1) {
        const tx = ix * a0 + iy * b0 + iz * c0
        const ty = ix * a1 + iy * b1 + iz * c1
        const tz = ix * a2 + iy * b2 + iz * c2
        for (let atomIndex = 0; atomIndex < nAtoms; atomIndex += 1) {
          const sourceOffset = atomIndex * 3
          const outputOffset = outputIndex * 3
          let x = srcPositions[sourceOffset] ?? 0
          let y = srcPositions[sourceOffset + 1] ?? 0
          let z = srcPositions[sourceOffset + 2] ?? 0
          if (wrap) {
            const rawFx = x * inv0 + y * inv3 + z * inv6
            const rawFy = x * inv1 + y * inv4 + z * inv7
            const rawFz = x * inv2 + y * inv5 + z * inv8
            const fx = wrapX ? wrapFraction(rawFx) : rawFx
            const fy = wrapY ? wrapFraction(rawFy) : rawFy
            const fz = wrapZ ? wrapFraction(rawFz) : rawFz
            x = fx * wa0 + fy * wb0 + fz * wc0
            y = fx * wa1 + fy * wb1 + fz * wc1
            z = fx * wa2 + fy * wb2 + fz * wc2
          }
          positions[outputOffset] = x + tx
          positions[outputOffset + 1] = y + ty
          positions[outputOffset + 2] = z + tz
          if (!reuseMetadata) {
            symbols[outputIndex] = source.symbols[atomIndex] ?? 'X'
            numbers[outputIndex] = source.numbers[atomIndex] ?? 0
            if (tags) tags[outputIndex] = source.tags?.[atomIndex] ?? 0
            if (fixedMask) fixedMask[outputIndex] = source.fixedMask?.[atomIndex] ?? 0
          }
          outputIndex += 1
        }
      }
    }
  }

  return {
    ...source,
    nAtoms: totalAtoms,
    symbols,
    numbers,
    positions,
    cell: cell ?? source.cell,
    cellCopies,
    tags,
    fixedMask
  }
}

function displaySupercellCopies(source: InternalFrame, options: ReturnType<typeof normalizeDisplayOptions>) {
  const cell = source.cell && hasCell(source.cell) ? source.cell : undefined
  const x = cell ? options.supercell.x : 1
  const y = cell ? options.supercell.y : 1
  const z = cell ? options.supercell.z : 1
  return { x, y, z }
}

function inferAtomCount(frame: StructureFrame) {
  if (frame.symbols.length) return frame.symbols.length
  if (frame.numbers.length) return frame.numbers.length
  return frame.positions instanceof Float32Array ? Math.floor(frame.positions.length / 3) : frame.positions.length
}

function normalizePositions(positions: Float32Array | number[][], nAtoms: number) {
  if (positions instanceof Float32Array) return positions.length === nAtoms * 3 ? positions : positions.subarray(0, nAtoms * 3)
  const output = new Float32Array(nAtoms * 3)
  for (let index = 0; index < nAtoms; index += 1) {
    const position = positions[index] ?? [0, 0, 0]
    const offset = index * 3
    output[offset] = position[0] ?? 0
    output[offset + 1] = position[1] ?? 0
    output[offset + 2] = position[2] ?? 0
  }
  return output
}

function normalizeCell(cell?: Float32Array | number[][]) {
  if (!cell) return undefined
  if (cell instanceof Float32Array) return cell.length === 9 ? cell : cell.subarray(0, 9)
  const output = new Float32Array(9)
  for (let row = 0; row < 3; row += 1) {
    const values = cell[row] ?? [0, 0, 0]
    const offset = row * 3
    output[offset] = values[0] ?? 0
    output[offset + 1] = values[1] ?? 0
    output[offset + 2] = values[2] ?? 0
  }
  return output
}

function normalizeTags(tags: Int32Array | number[] | undefined, nAtoms: number) {
  if (!tags) return undefined
  if (tags instanceof Int32Array) return tags.length === nAtoms ? tags : tags.subarray(0, nAtoms)
  return new Int32Array(tags.slice(0, nAtoms))
}

function normalizeFixedMask(mask: Uint8Array | undefined, indices: number[] | undefined, nAtoms: number) {
  if (mask) return mask.length === nAtoms ? mask : mask.subarray(0, nAtoms)
  if (!indices?.length) return undefined
  const output = new Uint8Array(nAtoms)
  for (const index of indices) {
    if (index >= 0 && index < nAtoms) output[index] = 1
  }
  return output
}

function normalizeSymbols(symbols: string[], numbers: number[], nAtoms: number) {
  if (symbols.length === nAtoms) {
    let valid = true
    for (let index = 0; index < nAtoms; index += 1) {
      const symbol = symbols[index]
      if (typeof symbol !== 'string' || symbol.length === 0) {
        valid = false
        break
      }
    }
    if (valid) return symbols
  }
  const output = new Array<string>(nAtoms)
  for (let index = 0; index < nAtoms; index += 1) {
    output[index] = symbols[index] ?? elementFromNumber(numbers[index]) ?? 'X'
  }
  return output
}

function normalizeNumbers(numbers: number[], nAtoms: number) {
  if (numbers.length === nAtoms) {
    let valid = true
    for (let index = 0; index < nAtoms; index += 1) {
      const value = numbers[index]
      if (typeof value !== 'number' || !Number.isFinite(value)) {
        valid = false
        break
      }
    }
    if (valid) return numbers
  }
  const output = new Array<number>(nAtoms)
  for (let index = 0; index < nAtoms; index += 1) {
    output[index] = numbers[index] ?? 0
  }
  return output
}

function firstAvailableFrame(store: TrajectoryStore) {
  if (!store.availableFrames) return frameFromTrajectoryStore(store, 0)
  for (let index = 0; index < store.nFrames; index += 1) {
    if (store.availableFrames[index] === 1) return frameFromTrajectoryStore(store, index)
  }
  return null
}

function createInitialTransform() {
  // Look from the (-X, -Y, +Z) corner while keeping +Z vertical, so the c axis
  // is upright and both a and b stay visible.
  const depth = normalizeVec([-1, -1, 0.5])
  const up = normalizeVec(subtractVec([0, 0, 1], scaleVec(depth, depth[2])))
  const right = crossVec(up, depth)
  return new Float32Array([
    right[0],
    right[1],
    right[2],
    up[0],
    up[1],
    up[2],
    depth[0],
    depth[1],
    depth[2]
  ])
}

function estimateBonds(frame: InternalFrame, bondScale: number, eligibilityMask?: Uint8Array | null) {
  const bonds: Bond[] = []
  const nAtoms = frame.nAtoms
  if (nAtoms < 2 || nAtoms > 50000) return bonds

  const positions = frame.positions
  const radii = new Float32Array(nAtoms)
  let maxRadius = 0
  let activeCount = 0
  for (let i = 0; i < nAtoms; i += 1) {
    if (eligibilityMask && eligibilityMask[i] === 0) continue
    activeCount += 1
    const r = covalentRadius(frame.symbols[i])
    radii[i] = r
    if (r > maxRadius) maxRadius = r
  }
  if (activeCount < 2) return bonds

  const cellSize = Math.max(2.4, maxRadius * 2 * bondScale + 0.2)
  const invCellSize = 1 / cellSize
  let tableSize = 64
  while (tableSize < activeCount * 2) tableSize <<= 1
  const mask = tableSize - 1

  const head = new Int32Array(tableSize)
  head.fill(-1)
  const next = new Int32Array(nAtoms)
  const cellX = new Int32Array(nAtoms)
  const cellY = new Int32Array(nAtoms)
  const cellZ = new Int32Array(nAtoms)

  for (let i = 0; i < nAtoms; i += 1) {
    if (eligibilityMask && eligibilityMask[i] === 0) continue
    const off = i * 3
    const ix = Math.floor((positions[off] ?? 0) * invCellSize)
    const iy = Math.floor((positions[off + 1] ?? 0) * invCellSize)
    const iz = Math.floor((positions[off + 2] ?? 0) * invCellSize)
    cellX[i] = ix
    cellY[i] = iy
    cellZ[i] = iz
    const slot = (Math.imul(ix, 73856093) ^ Math.imul(iy, 19349663) ^ Math.imul(iz, 83492791)) & mask
    next[i] = head[slot]
    head[slot] = i
  }

  const maxBonds = activeCount * 8
  for (let i = 0; i < nAtoms && bonds.length < maxBonds; i += 1) {
    const eligI = eligibilityMask ? eligibilityMask[i] : 2
    if (eligI === 0) continue
    const ix = cellX[i]
    const iy = cellY[i]
    const iz = cellZ[i]
    const offI = i * 3
    const xi = positions[offI] ?? 0
    const yi = positions[offI + 1] ?? 0
    const zi = positions[offI + 2] ?? 0
    const ri = radii[i]

    for (let dx = -1; dx <= 1 && bonds.length < maxBonds; dx += 1) {
      const nx = ix + dx
      const hx = Math.imul(nx, 73856093)
      for (let dy = -1; dy <= 1 && bonds.length < maxBonds; dy += 1) {
        const ny = iy + dy
        const hxy = hx ^ Math.imul(ny, 19349663)
        for (let dz = -1; dz <= 1 && bonds.length < maxBonds; dz += 1) {
          const nz = iz + dz
          const slot = (hxy ^ Math.imul(nz, 83492791)) & mask
          let other = head[slot]
          while (other !== -1) {
            if (other > i && cellX[other] === nx && cellY[other] === ny && cellZ[other] === nz) {
              if (!eligibilityMask || eligI !== 1 || eligibilityMask[other] !== 1) {
                const offJ = other * 3
                const ddx = xi - (positions[offJ] ?? 0)
                const ddy = yi - (positions[offJ + 1] ?? 0)
                const ddz = zi - (positions[offJ + 2] ?? 0)
                const distSq = ddx * ddx + ddy * ddy + ddz * ddz
                if (distSq >= 0.16) {
                  const cutoff = Math.max(0.45, (ri + radii[other]) * bondScale + 0.18)
                  if (distSq <= cutoff * cutoff) {
                    bonds.push({ a: i, b: other })
                    if (bonds.length >= maxBonds) break
                  }
                }
              }
            }
            other = next[other]
          }
        }
      }
    }
  }
  return bonds
}

function distance(left: Vec3, right: Vec3) {
  return Math.hypot(left[0] - right[0], left[1] - right[1], left[2] - right[2])
}

function angleDegrees(left: Vec3, center: Vec3, right: Vec3) {
  const a = subtractVec(left, center)
  const b = subtractVec(right, center)
  const denominator = vectorLength(a) * vectorLength(b)
  if (denominator === 0) return Number.NaN
  return Math.acos(clamp(dotVec(a, b) / denominator, -1, 1)) * 180 / Math.PI
}

function dihedralDegrees(first: Vec3, second: Vec3, third: Vec3, fourth: Vec3) {
  const b0 = subtractVec(second, first)
  const b1 = normalizeVec(subtractVec(third, second))
  const b2 = subtractVec(fourth, third)
  const v = subtractVec(b0, scaleVec(b1, dotVec(b0, b1)))
  const w = subtractVec(b2, scaleVec(b1, dotVec(b2, b1)))
  const x = dotVec(v, w)
  const y = dotVec(crossVec(b1, v), w)
  return Math.atan2(y, x) * 180 / Math.PI
}

function elementCountSummary(symbols: string[], total: number) {
  const counts = new Map<string, number>()
  for (const symbol of symbols) {
    counts.set(symbol, (counts.get(symbol) ?? 0) + 1)
  }
  const groups = [...counts.entries()]
    .sort(([left], [right]) => {
      const rank = elementRank(left) - elementRank(right)
      return rank === 0 ? left.localeCompare(right) : rank
    })
    .map(([symbol, count]) => `${count}${symbol}`)
  return `${groups.join('+')} ${total}Atoms`
}

function elementRank(symbol: string) {
  const index = NUMBER_SYMBOLS.indexOf(symbol)
  return index >= 0 ? index : Number.MAX_SAFE_INTEGER
}

function formatMeasurement(value: number, digits: number) {
  if (!Number.isFinite(value)) return 'N/A'
  const normalized = Math.abs(value) < 1e-9 ? 0 : value
  return normalized.toFixed(digits).replace(/\.?0+$/, '')
}

function subtractVec(left: Vec3, right: Vec3): Vec3 {
  return [left[0] - right[0], left[1] - right[1], left[2] - right[2]]
}

function scaleVec(vector: Vec3, scale: number): Vec3 {
  return [vector[0] * scale, vector[1] * scale, vector[2] * scale]
}

function dotVec(left: Vec3, right: Vec3) {
  return left[0] * right[0] + left[1] * right[1] + left[2] * right[2]
}

function crossVec(left: Vec3, right: Vec3): Vec3 {
  return [
    left[1] * right[2] - left[2] * right[1],
    left[2] * right[0] - left[0] * right[2],
    left[0] * right[1] - left[1] * right[0]
  ]
}

function vectorLength(vector: Vec3) {
  return Math.hypot(vector[0], vector[1], vector[2])
}

function normalizeVec(vector: Vec3): Vec3 {
  const length = vectorLength(vector) || 1
  return [vector[0] / length, vector[1] / length, vector[2] / length]
}

function atomScreenRadiusForMode(symbol: string, modeCode: number, style: Required<ViewerStyle>, scale: number) {
  if (modeCode === ATOM_MODE_LINE || modeCode === ATOM_MODE_DIM) return 2.2
  const modeScale = modeCode === ATOM_MODE_SPHERE ? 1.62 : 1
  return clamp(covalentRadius(symbol) * style.atomScale * modeScale * scale, 2.8, 34)
}

function labelProjectionStride(atomCount: number) {
  if (atomCount <= LABEL_SCAN_TARGET_ATOMS) return 1
  return Math.ceil(atomCount / LABEL_SCAN_TARGET_ATOMS)
}

function hasCell(cell: Float32Array) {
  return cell.length >= 9 && cell.some(value => Math.abs(value) > 1e-6)
}

function clamp(value: number, min: number, max: number) {
  return Math.min(max, Math.max(min, value))
}

function angleDeltaAround(center: { x: number; y: number }, previous: { x: number; y: number }, current: { x: number; y: number }) {
  const previousAngle = Math.atan2(previous.y - center.y, previous.x - center.x)
  const currentAngle = Math.atan2(current.y - center.y, current.x - center.x)
  let delta = currentAngle - previousAngle
  if (delta > Math.PI) delta -= Math.PI * 2
  if (delta < -Math.PI) delta += Math.PI * 2
  return delta
}

function intersectsAny(box: { x: number; y: number; width: number; height: number }, others: Array<{ x: number; y: number; width: number; height: number }>) {
  return others.some(other => !(box.x + box.width < other.x || other.x + other.width < box.x || box.y + box.height < other.y || other.y + other.height < box.y))
}

function labelColor(background: string) {
  return luminance(background) > 0.58 ? '#111827' : '#ffffff'
}

function luminance(hex: string) {
  const [r, g, b] = hexToRgb(hex)
  const srgb = [r, g, b].map(value => {
    const channel = value / 255
    return channel <= 0.03928 ? channel / 12.92 : ((channel + 0.055) / 1.055) ** 2.4
  })
  return 0.2126 * (srgb[0] ?? 0) + 0.7152 * (srgb[1] ?? 0) + 0.0722 * (srgb[2] ?? 0)
}

function darkenColor(hex: string, amount: number) {
  const [r, g, b] = hexToRgb(hex)
  return rgbToHex(mix(r, 0, amount), mix(g, 0, amount), mix(b, 0, amount))
}

function mix(left: number, right: number, amount: number) {
  return Math.round(left + (right - left) * amount)
}

function hexToRgb(hex: string): [number, number, number] {
  const normalized = hex.replace('#', '')
  if (normalized.length !== 6) return [139, 153, 166]
  const value = Number.parseInt(normalized, 16)
  return [(value >> 16) & 255, (value >> 8) & 255, value & 255]
}

function rgbToHex(r: number, g: number, b: number) {
  return `#${[r, g, b].map(value => clamp(value, 0, 255).toString(16).padStart(2, '0')).join('')}`
}

function roundedRect(context: CanvasRenderingContext2D, x: number, y: number, width: number, height: number, radius: number) {
  context.beginPath()
  context.moveTo(x + radius, y)
  context.lineTo(x + width - radius, y)
  context.quadraticCurveTo(x + width, y, x + width, y + radius)
  context.lineTo(x + width, y + height - radius)
  context.quadraticCurveTo(x + width, y + height, x + width - radius, y + height)
  context.lineTo(x + radius, y + height)
  context.quadraticCurveTo(x, y + height, x, y + height - radius)
  context.lineTo(x, y + radius)
  context.quadraticCurveTo(x, y, x + radius, y)
  context.closePath()
}
