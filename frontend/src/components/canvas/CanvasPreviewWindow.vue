<template>
  <div class="canvas-preview-window">
    <div class="canvas-preview-pathbar">
      <el-input
        v-model="pathInput"
        class="canvas-file-path"
        size="small"
        clearable
        spellcheck="false"
        :placeholder="t('canvas.previewPath')"
        @keyup.enter="openPath(pathInput)"
      >
        <template #append>
          <el-tooltip :content="t('toolbar.go')" placement="bottom" popper-class="chemssh-passive-tooltip" :enterable="false" :show-after="500">
            <el-button :icon="ArrowRight" @click="openPath(pathInput)" />
          </el-tooltip>
        </template>
      </el-input>
      <el-button
        v-if="scienceKind"
        size="small"
        :type="showScience ? 'primary' : 'default'"
        :disabled="dirty"
        :title="dirty ? t('preview.statusUnsaved') : undefined"
        @click="toggleScience"
      >
        {{ showScience ? t('science.original') : t(scienceKind === 'volume' ? 'science.surface' : 'science.frequencies') }}
      </el-button>
    </div>
    <ScientificPreview
      v-if="showScience && scienceKind"
      :key="activePath"
      :path="activePath"
      :kind="scienceKind"
      @dragover="handlePreviewDragOver"
      @drop="handlePreviewDrop"
    />
    <FilePreview
      v-else
      :file="preview"
      :image-url="previewImageUrl"
      :ase-structure="asePreview"
      :mode="previewMode"
      :loading="loading"
      :initial-draft="draft"
      :saving="saving"
      :panel-visible="panelVisible"
      :file-updated="tracked.externalChanged"
      :structure-candidate="structureCandidate"
      :image-candidate="imageCandidate"
      :structure-error="previewError"
      :initial-editing="Boolean(preview && preview.path === initialEditingPath)"
      @update:mode="setPreviewMode"
      @refresh="refreshPreview"
      @draft-change="handleDraftChange"
      @save="savePreview"
      @dragover="handlePreviewDragOver"
      @drop="handlePreviewDrop"
    />
  </div>
</template>

<script setup lang="ts">
import { computed, onBeforeUnmount, reactive, ref, watch } from 'vue'
import { ElMessage, ElMessageBox } from 'element-plus'
import { ArrowRight } from '@element-plus/icons-vue'
import { readFile, readImage, writeFile, type FileItem, type FileReadResponse, type PreviewType } from '../../api/files'
import { hasChemSSHFileDrag, readChemSSHFileDrag } from '../../api/fileDrag'
import { extensionFromName, isBinaryStructureFile, isImagePreviewPath, isStructurePreviewPath, pathBaseName, scientificPreviewKind } from '../../api/fileTypes'
import {
  type FilePreviewProvider,
  type PreviewProbeResponse,
  providerMatchesItem
} from '../../api/filePreviewProviders'
import {
  confirmLargePreview,
  isLargePreviewError,
  isTextFileResponse,
  normalizeTextLineEndings,
  previewApiErrorMessage
} from '../../api/previewUtils'
import { ASE_STRUCTURE_SOURCE, readStructurePreview } from '../../api/structures'
import { request } from '../../api/http'
import { t } from '../../i18n'
import type { AsePreviewResponse, StructureSource } from '../../types/structure'
import FilePreview from '../FilePreview.vue'
import ScientificPreview from './ScientificPreview.vue'
import { resetPreviewVersion, usePreviewMonitor } from '../../composables/usePreviewMonitor'
import type { TrackedPreview } from '../../utils/previewFreshness'

type PreviewMode = 'structure' | 'text' | 'image' | 'frequencies' | 'volume'
type PreviewMetadata = {
  previewType?: PreviewType | null
  format?: string | null
}

const props = defineProps<{
  path?: string | null
  previewType?: PreviewType | null
  format?: string | null
  previewProviders?: FilePreviewProvider[]
  initialEditingPath?: string
  panelVisible?: boolean
}>()

const emit = defineEmits<{
  'path-change': [path: string, metadata?: PreviewMetadata]
}>()

const pathInput = ref(props.path ?? '')
const activePath = ref('')
const dirty = ref(false)
const draft = ref<string | null>(null)
const saving = ref(false)
let navigationRequest = 0
const showScience = ref(false)
const scienceKind = computed(() => scientificPreviewKind(activePath.value, metadataPreviewType(activePath.value), structureFormat(activePath.value)))
const preview = ref<FileReadResponse | null>(null)
const previewImageUrl = ref<string | null>(null)
const asePreview = ref<AsePreviewResponse | null>(null)
const currentStructureSource = ref<StructureSource>(ASE_STRUCTURE_SOURCE)
const previewMode = ref<PreviewMode>('text')
const previewError = ref<string | null>(null)
const loading = ref(false)
const tracked = reactive<TrackedPreview>({ path: '', fileVersion: null, externalChanged: false })
usePreviewMonitor(() => !showScience.value && tracked.path ? [tracked] : [])
watch(() => previewMode.value === 'structure' ? asePreview.value : preview.value, loaded => {
  const path = loaded?.path
  tracked.path = path ?? ''
  if (path) void resetPreviewVersion(tracked)
  else tracked.externalChanged = false
})
const localMetadataPath = ref<string | null>(null)
const localPreviewType = ref<PreviewType | null>(null)
const localFormat = ref<string | null>(null)
const forcedText = new Set<string>()
const forcedStructure = new Set<string>()
let previewRequestSerial = 0
let structurePreviewAbortController: AbortController | null = null

const structureCandidate = computed(() => Boolean(pathInput.value && isStructureCandidate(pathInput.value)))
const imageCandidate = computed(() => Boolean(pathInput.value && isImagePreviewPath(pathInput.value, metadataPreviewType(pathInput.value))))

function abortStructurePreviewRequest() {
  structurePreviewAbortController?.abort()
  structurePreviewAbortController = null
}

function nextStructurePreviewSignal() {
  abortStructurePreviewRequest()
  structurePreviewAbortController = new AbortController()
  return structurePreviewAbortController.signal
}

function isAbortError(error: unknown) {
  return error instanceof Error && error.name === 'AbortError'
}

function throwIfAborted(signal?: AbortSignal) {
  if (signal?.aborted) throw new DOMException('The operation was aborted.', 'AbortError')
}

watch(
  () => [props.path, props.previewType, props.format] as const,
  ([path, previewType, format]) => {
    if (!path) {
      if (pathInput.value || preview.value || asePreview.value) void openPath('')
      return
    }
    const metadataChanged = metadataPreviewType(path) !== (previewType ?? null) || structureFormat(path) !== (format ?? null)
    if (path === activePath.value && !metadataChanged) return
    pathInput.value = path
    void openPath(path, { previewType, format })
  },
  { immediate: true }
)

function toggleScience() {
  if (dirty.value) return
  pathInput.value = activePath.value
  if (showScience.value) {
    const path = activePath.value
    void openPath(path, { previewType: metadataPreviewType(path), format: structureFormat(path) }, true)
    return
  }
  previewRequestSerial++
  abortStructurePreviewRequest()
  loading.value = false
  showScience.value = true
}

async function confirmDiscard() {
  if (saving.value) return false
  if (!dirty.value) return true
  const path = activePath.value
  const text = draft.value
  try {
    await ElMessageBox.confirm(t('preview.unsavedCloseConfirm', { name: pathBaseName(path) }), t('preview.unsavedCloseTitle'), {
      type: 'warning',
      confirmButtonText: t('common.confirm'),
      cancelButtonText: t('common.cancel')
    })
    return activePath.value === path && draft.value === text && !saving.value
  } catch {
    return false
  }
}
defineExpose({ confirmDiscard })

async function openPath(path: string, metadata?: PreviewMetadata, original = false) {
  const nextPath = path.trim()
  const navigation = ++navigationRequest
  if (dirty.value && nextPath === activePath.value) return
  if (!await confirmDiscard() || navigation !== navigationRequest) {
    if (navigation === navigationRequest) {
      pathInput.value = activePath.value
      if (props.path !== activePath.value) emit('path-change', activePath.value, {
        previewType: localPreviewType.value,
        format: localFormat.value
      })
    }
    return
  }
  activePath.value = nextPath
  dirty.value = false
  draft.value = null
  showScience.value = false
  if (!nextPath) {
    previewRequestSerial += 1
    preview.value = null
    clearImageUrl()
    asePreview.value = null
    currentStructureSource.value = ASE_STRUCTURE_SOURCE
    clearLocalMetadata()
    abortStructurePreviewRequest()
    pathInput.value = ''
    loading.value = false
    previewError.value = null
    emit('path-change', '')
    return
  }
  const requestId = ++previewRequestSerial
  const isCurrentRequest = () => requestId === previewRequestSerial
  abortStructurePreviewRequest()
  clearImageUrl()
  applyLocalMetadata(nextPath, metadata)
  pathInput.value = nextPath
  emit('path-change', nextPath, metadata)
  loading.value = true
  previewError.value = null
  try {
    const editText = nextPath === props.initialEditingPath
    if (!original && !editText && scienceKind.value === 'volume') {
      preview.value = null
      asePreview.value = null
      showScience.value = true
      return
    }
    const provider = editText || imageCandidate.value ? null : await resolvePreviewProviderByPath(nextPath)
    if (!isCurrentRequest()) return
    const providerSource = provider ? providerStructureSource(provider) : null
    if (providerSource) {
      currentStructureSource.value = providerSource
      previewMode.value = 'structure'
      if (preview.value?.path !== nextPath) preview.value = null
      const structure = await readStructureWithConfirmation(nextPath, providerSource, structureFormat(nextPath), nextStructurePreviewSignal())
      if (!isCurrentRequest()) return
      if (structure) asePreview.value = structure
      return
    }

    if (!editText && imageCandidate.value) {
      const url = await readImageWithConfirmation(nextPath)
      if (!isCurrentRequest()) {
        if (url) URL.revokeObjectURL(url)
        return
      }
      if (!url) return
      previewImageUrl.value = url
      preview.value = { path: nextPath, name: pathBaseName(nextPath), content: '', encoding: 'binary', preview_type: 'image', format: null, size: 0 }
      asePreview.value = null
      previewMode.value = 'image'
      return
    }

    if (!editText && isStructureCandidate(nextPath)) {
      clearImageUrl()
      currentStructureSource.value = ASE_STRUCTURE_SOURCE
      previewMode.value = 'structure'
      if (preview.value?.path !== nextPath) preview.value = null
      try {
        const structure = await readStructureWithConfirmation(nextPath, ASE_STRUCTURE_SOURCE, structureFormat(nextPath), nextStructurePreviewSignal())
        if (!isCurrentRequest()) return
        if (structure) asePreview.value = structure
        return
      } catch (error) {
        if (!isCurrentRequest() || isAbortError(error)) return
        previewError.value = previewApiErrorMessage(error)
        if (isBinaryStructureFile(nextPath, structureFormat(nextPath))) {
          ElMessage.error(previewError.value)
          return
        }
        previewMode.value = 'text'
      }
    }
    currentStructureSource.value = ASE_STRUCTURE_SOURCE
    clearImageUrl()
    const file = await readTextWithConfirmation(nextPath)
    if (!isCurrentRequest()) return
    preview.value = file
    asePreview.value = null
    previewMode.value = 'text'
  } catch (error) {
    if (!isCurrentRequest()) return
    preview.value = null
    asePreview.value = null
    if (!isAbortError(error)) ElMessage.error(previewApiErrorMessage(error))
  } finally {
    if (isCurrentRequest()) loading.value = false
  }
}

function handleDraftChange(text: string, changed: boolean) {
  draft.value = text
  dirty.value = changed
  if (!changed || !loading.value) return
  previewRequestSerial++
  abortStructurePreviewRequest()
  loading.value = false
}

async function refreshPreview(discardDraft = false) {
  const path = tracked.path || activePath.value
  if (!path || saving.value || (dirty.value && !discardDraft)) return
  const requestId = ++previewRequestSerial
  abortStructurePreviewRequest()
  loading.value = true
  try {
    if (previewMode.value === 'text') {
      const file = await readTextWithConfirmation(path)
      if (!file || requestId !== previewRequestSerial) return
      preview.value = file
      draft.value = null
      dirty.value = false
      asePreview.value = null
    } else if (previewMode.value === 'image') {
      const url = await readImageWithConfirmation(path)
      if (!url) return
      if (requestId !== previewRequestSerial) {
        URL.revokeObjectURL(url)
        return
      }
      clearImageUrl()
      previewImageUrl.value = url
      void resetPreviewVersion(tracked)
    } else {
      const structure = await readStructureWithConfirmation(path, currentStructureSource.value, structureFormat(path), nextStructurePreviewSignal())
      if (!structure || requestId !== previewRequestSerial) return
      asePreview.value = structure
      preview.value = null
    }
    previewError.value = null
  } catch (error) {
    if (requestId === previewRequestSerial && !isAbortError(error)) ElMessage.error(previewApiErrorMessage(error))
  } finally {
    if (requestId === previewRequestSerial) loading.value = false
  }
}

async function setPreviewMode(mode: PreviewMode) {
  const path = activePath.value
  if (!path || saving.value || dirty.value) return
  const requestId = ++previewRequestSerial
  const isCurrentRequest = () => requestId === previewRequestSerial
  abortStructurePreviewRequest()
  if (mode === previewMode.value) {
    loading.value = false
    return
  }
  loading.value = true
  try {
    if (mode === 'structure') {
      const structure = await readStructureWithConfirmation(path, currentStructureSource.value, structureFormat(path), nextStructurePreviewSignal())
      if (!isCurrentRequest() || !structure) return
      asePreview.value = structure
    } else if (mode === 'image') {
      const url = await readImageWithConfirmation(path)
      if (!isCurrentRequest()) {
        if (url) URL.revokeObjectURL(url)
        return
      }
      if (!url) return
      clearImageUrl()
      previewImageUrl.value = url
    } else if (mode === 'text' && (preview.value?.path !== path || !isTextFileResponse(preview.value))) {
      const file = await readTextWithConfirmation(path)
      if (!isCurrentRequest() || !isTextFileResponse(file)) return
      preview.value = file
      draft.value = null
    }
    previewMode.value = mode
  } catch (error) {
    if (isCurrentRequest() && !isAbortError(error)) ElMessage.error(previewApiErrorMessage(error))
  } finally {
    if (isCurrentRequest()) loading.value = false
  }
}

async function savePreview(content: string) {
  const file = preview.value
  if (saving.value || previewMode.value !== 'text' || !isTextFileResponse(file) || file.path !== activePath.value) return
  saving.value = true
  const savedContent = normalizeTextLineEndings(content)
  try {
    await writeFile(file.path, savedContent, { encoding: file.encoding })
    ElMessage.success(t('message.saved'))
    if (activePath.value !== file.path) return
    // Keep edits typed after Save; only advance the saved baseline.
    if (draft.value === content || draft.value === null) draft.value = savedContent
    preview.value = { ...file, content: savedContent }
    dirty.value = draft.value !== savedContent
    void resetPreviewVersion(tracked)
  } catch (error) {
    ElMessage.error(error instanceof Error ? error.message : t('message.saveFailed'))
  } finally {
    saving.value = false
  }
}

async function readTextWithConfirmation(path: string) {
  try {
    return await readFile(path, forcedText.has(path))
  } catch (error) {
    if (!isLargePreviewError(error, 'FILE_TOO_LARGE')) throw error
    const confirmed = await confirmLargePreview(error, 'text')
    if (!confirmed) return null
    forcedText.add(path)
    return readFile(path, true)
  }
}

async function readImageWithConfirmation(path: string, force = false): Promise<string | null> {
  try {
    return URL.createObjectURL((await readImage(path, force)).blob)
  } catch (error) {
    if (!isLargePreviewError(error, 'IMAGE_TOO_LARGE')) throw error
    if (!await confirmLargePreview(error, 'image')) return null
    return readImageWithConfirmation(path, true)
  }
}

function clearImageUrl() {
  if (!previewImageUrl.value) return
  URL.revokeObjectURL(previewImageUrl.value)
  previewImageUrl.value = null
}

async function readStructureWithConfirmation(path: string, source: StructureSource, format?: string | null, signal?: AbortSignal) {
  const cacheKey = `${source.id}:${path}`
  try {
    return await readStructurePreview(source, path, format, forcedStructure.has(cacheKey), { signal })
  } catch (error) {
    if (isAbortError(error)) throw error
    if (!isLargePreviewError(error, 'STRUCTURE_FILE_TOO_LARGE')) throw error
    const confirmed = await confirmLargePreview(error, 'structure')
    throwIfAborted(signal)
    if (!confirmed) return null
    forcedStructure.add(cacheKey)
    return readStructurePreview(source, path, format, true, { signal })
  }
}

function propMetadataApplies(path: string) {
  return Boolean(props.path && path === props.path)
}

function localMetadataApplies(path: string) {
  return localMetadataPath.value === path
}

function metadataPreviewType(path: string) {
  if (localMetadataApplies(path)) return localPreviewType.value
  return propMetadataApplies(path) ? props.previewType : null
}

function structureFormat(path: string) {
  if (localMetadataApplies(path)) return localFormat.value
  return propMetadataApplies(path) ? props.format : null
}

function isStructureCandidate(path: string) {
  return isStructurePreviewPath(path, metadataPreviewType(path))
}

onBeforeUnmount(() => {
  navigationRequest++
  previewRequestSerial++
  abortStructurePreviewRequest()
  clearImageUrl()
})

function applyLocalMetadata(path: string, metadata?: PreviewMetadata) {
  if (!metadata) {
    clearLocalMetadata()
    return
  }
  localMetadataPath.value = path
  localPreviewType.value = metadata.previewType ?? null
  localFormat.value = metadata.format ?? null
}

function clearLocalMetadata() {
  localMetadataPath.value = null
  localPreviewType.value = null
  localFormat.value = null
}

function handlePreviewDragOver(event: DragEvent) {
  if (!hasChemSSHFileDrag(event)) return
  event.preventDefault()
  if (event.dataTransfer) event.dataTransfer.dropEffect = 'copy'
}

async function resolvePreviewProviderByPath(path: string) {
  const providers = props.previewProviders
  if (!providers || providers.length === 0) return null
  const item = providerCandidateItem(path)
  const candidate = providers.filter(provider => providerMatchesItem(provider, item))
  for (const provider of candidate) {
    if (!provider.probe?.apiPath || !provider.apiBase) return provider
    try {
      const response = await request<PreviewProbeResponse>(`${provider.apiBase}${provider.probe.apiPath}`, {
        method: provider.probe.method ?? 'POST',
        body: JSON.stringify({ path, item })
      })
      if (response.can_preview) return provider
    } catch {
      // Ignore failed probes.
    }
  }
  return null
}

function providerCandidateItem(path: string): FileItem {
  const name = pathBaseName(path)
  const previewType = metadataPreviewType(path) ?? (isStructurePreviewPath(path, null) ? 'structure' : 'file')
  return {
    name,
    path,
    type: 'file',
    size: null,
    mtime: '',
    extension: extensionFromName(name),
    preview_type: previewType,
    format: structureFormat(path)
  }
}

function providerStructureSource(provider: FilePreviewProvider): StructureSource | null {
  const source = provider.open?.structureSource
  if (!source?.apiBase) return null
  return source
}

function handlePreviewDrop(event: DragEvent) {
  if (hasChemSSHFileDrag(event)) event.preventDefault()
  const payload = readChemSSHFileDrag(event.dataTransfer)
  const item = payload?.items[0]
  const path = item?.path ?? payload?.paths[0]
  if (!path) return
  event.preventDefault()
  void openPath(path, {
    previewType: item?.preview_type ?? null,
    format: item?.format ?? null
  })
}

</script>
