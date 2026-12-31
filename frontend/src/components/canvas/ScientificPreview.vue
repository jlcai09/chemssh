<template>
  <section class="scientific-preview" v-loading="loading">
    <header>
      <strong>{{ t(kind === 'volume' ? 'science.surface' : 'science.frequencies') }}</strong>
      <template v-if="frequencies">
        <span>{{ t('science.count', { total: frequencies.modes.length, imaginary: imaginaryModes.length }) }}</span>
        <label><input v-model="onlyImaginary" type="checkbox" />{{ t('science.onlyImaginary') }}</label>
      </template>
      <template v-if="grid">
        <span>{{ grid.source_shape.join('×') }}<template v-if="sampled"> → {{ sampled.join('×') }}</template></span>
        <span>{{ grid.min.toPrecision(4) }} … {{ grid.max.toPrecision(4) }} {{ units }}</span>
      </template>
      <span v-if="tracked.externalChanged" class="warning">{{ t('preview.updated') }}</span>
      <el-button size="small" :disabled="loading" @click="load()">{{ t('preview.reload') }}</el-button>
    </header>
    <p v-if="error" class="warning">{{ error }}</p>
    <div v-if="frequencies && modes.length" ref="modeList" class="modes" @wheel.stop>
      <table>
        <thead><tr><th>#</th><th>cm⁻¹</th><th>THz</th><th>meV</th></tr></thead>
        <tbody>
          <tr v-for="mode in modes" :key="mode.index" :class="{ active: mode === selected, warning: mode.imaginary }"
            @click="selected = mode">
            <td><button type="button" @click="selected = mode">{{ mode.index }}</button></td>
            <td>{{ mode.cm.toFixed(2) }}{{ mode.imaginary ? 'i' : '' }}</td>
            <td>{{ mode.thz.toFixed(4) }}</td><td>{{ mode.mev.toFixed(3) }}</td>
          </tr>
        </tbody>
      </table>
    </div>
    <p v-else-if="frequencies">{{ t(onlyImaginary ? 'science.noImaginary' : 'science.noModes') }}</p>
    <div v-if="selected" class="controls">
      <strong :class="{ warning: selected.imaginary }">#{{ selected.index }} · {{ selected.cm.toFixed(2) }}{{ selected.imaginary ? 'i' : '' }} cm⁻¹</strong>
      <template v-if="displace">
        <el-button size="small" @click="playing = !playing">{{ t(playing ? 'science.pause' : 'science.play') }}</el-button>
        <label>{{ t('science.amplitude') }} <input v-model.number="amplitude" type="range" min="0.05" max="1" step="0.05" />{{ amplitude }} Å</label>
      </template>
      <span v-else>{{ t('science.noVectors') }}</span>
    </div>
    <div v-if="grid" class="controls">
      <label>{{ t('science.level') }} <input v-model.number="level" type="number" min="0" :step="step" /> {{ units }}</label>
      <label v-if="grid.max > 0" class="positive"><input v-model="positive" type="checkbox" />{{ t('science.positive') }}</label>
      <label v-if="grid.min < 0" class="negative"><input v-model="negative" type="checkbox" />{{ t('science.negative') }}</label>
      <label>{{ t('science.opacity') }} <input v-model.number="opacity" type="range" min="0.1" max="1" step="0.05" /></label>
    </div>
    <div ref="stage" v-show="grid || displace" class="stage">
      <span v-if="meshStatus" role="status">{{ meshStatus }}</span>
    </div>
  </section>
</template>

<script setup lang="ts">
import { computed, nextTick, onBeforeUnmount, onMounted, reactive, ref, shallowRef, watch } from 'vue'
import { readFrequencyPreview, readVolumePreview, type FrequencyPreview, type VibrationalMode, type VolumePreview } from '../../api/structures'
import { confirmLargePreview, isLargePreviewError, previewApiErrorMessage } from '../../api/previewUtils'
import { resetPreviewVersion, usePreviewMonitor } from '../../composables/usePreviewMonitor'
import { t } from '../../i18n'
import type { TrackedPreview } from '../../utils/previewFreshness'
import type { ChemSSHStructureViewer } from '../../viewer'
import { loadChemSSHViewer } from '../../viewer/loadViewer'
import { initialLevel, modeDisplacement, volumeCorners } from '../../viewer/scientificData'
import type { SurfaceMesh } from '../../viewer/isosurface'

const props = defineProps<{ path: string; kind: 'frequencies' | 'volume'; initialVolume?: VolumePreview }>()
const tracked = reactive<TrackedPreview>({ path: props.path, fileVersion: null, externalChanged: false })
const loading = ref(false)
const error = ref('')
const stage = ref<HTMLElement>()
const modeList = ref<HTMLElement>()
const frequencies = shallowRef<FrequencyPreview>()
const volume = shallowRef<VolumePreview>()
const grid = computed(() => volume.value?.metadata)
const sampled = computed(() => {
  const data = grid.value
  if (!data) return null
  const shape = data.shape.map(size => size - Number(data.periodic))
  return shape.some((size, axis) => size !== data.source_shape[axis]) ? shape : null
})
const units = computed(() => grid.value?.format === 'vasp-density' ? 'e/Å³' : grid.value?.format === 'vasp-potential' ? 'eV' : '')
const onlyImaginary = ref(false)
const imaginaryModes = computed(() => frequencies.value?.modes.filter(mode => mode.imaginary) ?? [])
const modes = computed(() => onlyImaginary.value ? imaginaryModes.value : frequencies.value?.modes ?? [])
const selected = shallowRef<VibrationalMode>()
const displace = computed(() => selected.value && modeDisplacement(selected.value))
const playing = ref(false)
const amplitude = ref(0.35)
const level = ref(0)
const step = ref(0.001)
const positive = ref(true)
const negative = ref(true)
const opacity = ref(0.65)
const meshStatus = ref('')
const controller = new AbortController()
let viewer: ChemSSHStructureViewer | undefined
let observer: ResizeObserver | undefined
let worker: Worker | undefined
let timer: ReturnType<typeof setTimeout> | undefined
let animation = 0
let force = false

usePreviewMonitor(() => frequencies.value || volume.value ? [tracked] : [])

async function load(initialVolume?: VolumePreview) {
  if (loading.value) return
  loading.value = true
  error.value = ''
  const signal = controller.signal
  const read = () => props.kind === 'volume'
    ? readVolumePreview(props.path, force, { signal })
    : readFrequencyPreview(props.path, force, { signal })
  try {
    const data = initialVolume ?? await read().catch(async failure => {
      if (force || !isLargePreviewError(failure, 'STRUCTURE_FILE_TOO_LARGE')) throw failure
      if (!await confirmLargePreview(failure, 'structure') || signal.aborted) return null
      force = true
      return read()
    })
    if (!data || signal.aborted) return
    void resetPreviewVersion(tracked)
    if ('modes' in data) {
      frequencies.value = data
      onlyImaginary.value = false
      selected.value = imaginaryModes.value[0] ?? modes.value[0]
      await nextTick()
      const row = modeList.value?.querySelector<HTMLElement>('tr.active')
      if (row && modeList.value) modeList.value.scrollTop = row.offsetTop - row.offsetHeight
    } else {
      volume.value = data
      level.value = initialLevel(data.metadata)
      step.value = Number((level.value / 10).toPrecision(2)) || 0.001
      positive.value = data.metadata.max > 0
      negative.value = data.metadata.min < 0
    }
    if (!viewer) {
      const module = await loadChemSSHViewer()
      if (signal.aborted || !stage.value) return
      viewer = new module.ChemSSHStructureViewer(stage.value, { backgroundColor: '#ffffff' })
      observer = new ResizeObserver(() => viewer?.resize())
      observer.observe(stage.value)
    }
    if ('metadata' in data) {
      const { symbols, positions, cell, periodic } = data.metadata
      viewer.setStructure({ frameIndex: 0, symbols, numbers: [], positions, cell: periodic ? cell : undefined },
        { volumeBounds: volumeCorners(data.metadata) })
      scheduleMesh()
    } else {
      drawMode(0, true)
    }
  } catch (failure) {
    if (!signal.aborted) error.value = previewApiErrorMessage(failure)
  } finally {
    loading.value = false
  }
}

function drawMode(offset: number, reset = false) {
  const data = frequencies.value
  if (!viewer || !data || !selected.value || !displace.value) return
  const positions = displace.value(offset)
  const symbols = data.symbols.length * 3 === positions.length ? data.symbols : []
  viewer.setStructure({ frameIndex: selected.value.index, symbols, numbers: [], positions, cell: data.cell ?? undefined },
    { keepView: !reset, updateBounds: reset })
}

watch(onlyImaginary, () => {
  if (!selected.value || !modes.value.includes(selected.value)) selected.value = modes.value[0]
})
watch(selected, (mode, previous) => {
  playing.value = false
  drawMode(0, !previous?.vectors || !mode?.vectors)
})
watch(playing, active => {
  cancelAnimationFrame(animation)
  if (!active) return drawMode(0)
  const start = performance.now()
  let last = 0
  function animate(now: number) {
    if (now - last >= 32) {
      drawMode(amplitude.value * Math.sin((now - start) * Math.PI / 700))
      last = now
    }
    animation = requestAnimationFrame(animate)
  }
  animation = requestAnimationFrame(animate)
})

function stopMesh() {
  clearTimeout(timer)
  worker?.terminate()
  worker = undefined
}

function scheduleMesh() {
  if (!viewer || !volume.value) return
  stopMesh()
  viewer.setSurfaces([], opacity.value)
  const levels: number[] = []
  if (Number.isFinite(level.value) && level.value >= 0) {
    if (positive.value) levels.push(level.value)
    if (negative.value && (level.value || !positive.value)) levels.push(-level.value)
  }
  if (!levels.length) {
    meshStatus.value = t('science.noSurface')
    return
  }
  meshStatus.value = t('common.loading')
  timer = setTimeout(() => {
    const current = new Worker(new URL('../../viewer/scientificVolumeWorker.ts', import.meta.url), { type: 'module' })
    worker = current
    current.onmessage = ({ data }: MessageEvent<{ surfaces?: SurfaceMesh[]; error?: string }>) => {
      if (worker !== current) return
      stopMesh()
      const surfaces = data.surfaces ?? []
      viewer?.setSurfaces(surfaces, opacity.value)
      meshStatus.value = data.error || (surfaces.some(mesh => mesh.indices.length) ? '' : t('science.noSurface'))
    }
    current.onerror = () => {
      if (worker !== current) return
      stopMesh()
      meshStatus.value = t('message.previewFailed')
    }
    current.postMessage({ volume: volume.value, levels })
  }, 180)
}

watch([level, positive, negative], scheduleMesh)
watch(opacity, value => viewer?.setSurfaceOpacity(value))
onMounted(() => load(props.initialVolume))
onBeforeUnmount(() => {
  controller.abort()
  stopMesh()
  cancelAnimationFrame(animation)
  observer?.disconnect()
  viewer?.dispose()
})
</script>

<style scoped>
.scientific-preview {
  display: flex;
  flex-direction: column;
  min-height: 0;
  overflow: auto;
  background: white;
  color: #26364a;
  font-size: 12px;
  font-variant-numeric: tabular-nums;
}
header, .controls, label {
  display: flex;
  align-items: center;
  flex-wrap: wrap;
  gap: 6px;
}
header, .controls, p {
  padding: 6px 10px;
  border-bottom: 1px solid var(--panel-border);
}
header { background: var(--soft-bg); }
header .el-button { margin-left: auto; }
input { width: 86px; accent-color: #176b87; }
input[type=checkbox] { width: auto; margin: 0; }
input[type=number] { border: 1px solid #adbdcd; border-radius: 4px; padding: 4px; }
.warning { color: #b92c30; font-weight: 600; }
.positive { color: #904d00; border-bottom: 3px solid #f5a623; }
.negative { color: #105ca1; border-bottom: 3px solid #1682e5; }
.modes { position: relative; min-height: 54px; max-height: 34%; overflow: auto; }
table { width: 100%; border-collapse: collapse; text-align: right; }
th, td { padding: 4px 12px; }
th { position: sticky; top: 0; background: #edf2f8; }
tbody tr, button { cursor: pointer; }
button { background: none; border: none; color: inherit; font: inherit; }
tbody tr:hover { background: #eef8fb; }
tr.active { background: #d8eff5; box-shadow: inset 3px 0 #176b87; }
.stage { flex: 1; position: relative; min-height: 120px; overflow: hidden; }
.stage span { position: absolute; top: 6px; left: 8px; z-index: 1; background: #fff; padding: 4px; }
</style>
