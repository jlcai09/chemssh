<template>
  <div class="file-preview">
    <div class="preview-chrome">
    <div v-if="previewTabs.length > 0" class="preview-tabbar" role="tablist" :aria-label="t('preview.tabsLabel')">
      <div
        v-for="tab in previewTabs"
        :key="tab.id"
        class="preview-tab"
        :class="{ 'is-active': tab.id === activeTabId, 'is-dirty': tab.dirty }"
        role="tab"
        tabindex="0"
        :aria-selected="tab.id === activeTabId"
        :title="tab.path"
        @click="$emit('select-tab', tab.id)"
        @auxclick.middle.prevent="$emit('close-tab', tab.id)"
        @keydown.enter.prevent="$emit('select-tab', tab.id)"
        @keydown.space.prevent="$emit('select-tab', tab.id)"
      >
        <span v-if="tab.dirty" class="preview-tab-dirty-dot" :title="t('preview.statusUnsaved')" />
        <span class="preview-tab-name">{{ tab.name }}</span>
        <span v-if="tab.parentHint" class="preview-tab-parent">{{ tab.parentHint }}</span>
        <button
          class="preview-tab-close"
          type="button"
          :aria-label="t('preview.closeTab')"
          @click.stop="$emit('close-tab', tab.id)"
        >
          <el-icon><Close /></el-icon>
        </button>
      </div>
    </div>

    <div class="preview-header" :class="{ 'has-mode-switch': Boolean(structureCandidate && displayPath) }">
      <el-segmented
        v-if="structureCandidate && displayPath"
        :model-value="mode"
        :options="modeOptions"
        size="small"
        @update:model-value="handleModeChange"
      />
      <div class="preview-title" :title="displayPath || displayName">
        <span class="eyebrow">{{ previewTypeLabel }}</span>
        <div class="preview-title-line">
          <strong>{{ displayName }}</strong>
          <span v-if="parentPathHint" class="preview-parent-hint">{{ parentPathHint }}</span>
        </div>
        <span v-if="structureError" class="preview-error">{{ structureError }}</span>
      </div>
      <div class="preview-actions">
        <el-tooltip v-if="displayPath && showLocateAction" :content="t('preview.locateInFiles')" placement="bottom" popper-class="chemssh-passive-tooltip" :enterable="false" :show-after="500">
          <el-button :icon="FolderOpened" circle size="small" @click="$emit('locate-file', displayPath)" />
        </el-tooltip>
        <el-tooltip v-if="displayPath && showSendToCanvas" :content="t('canvas.sendToCanvas')" placement="bottom" popper-class="chemssh-passive-tooltip" :enterable="false" :show-after="500">
          <el-button :icon="Grid" circle size="small" @click="$emit('send-to-canvas', displayPath)" />
        </el-tooltip>
        <el-tooltip v-if="canEditText" :content="t('toolbar.refresh')" placement="bottom" popper-class="chemssh-passive-tooltip" :enterable="false" :show-after="500">
          <el-button :icon="Refresh" circle size="small" @click="refreshText" />
        </el-tooltip>
        <el-tooltip v-if="canEditText" :content="editingEnabled ? t('preview.readonly') : t('preview.edit')" placement="bottom" popper-class="chemssh-passive-tooltip" :enterable="false" :show-after="500">
          <el-button
            :icon="EditPen"
            circle
            size="small"
            :type="editingEnabled ? 'success' : 'default'"
            @click="toggleEditing"
          />
        </el-tooltip>
        <el-tooltip v-if="canEditText" :content="saveTooltip" placement="bottom" popper-class="chemssh-passive-tooltip" :enterable="false" :show-after="500">
          <el-button
            :icon="SaveIcon"
            class="preview-save-button"
            :class="saveButtonClass"
            circle
            :type="saveButtonType"
            size="small"
            :aria-disabled="!canSave"
            @click="handleSaveClick"
          />
        </el-tooltip>
        <PreviewAutoOpenSettingsPopover
          v-if="autoOpenSettings"
          :settings="autoOpenSettings"
          :terminals="autoOpenTerminals ?? []"
          @change="handleAutoOpenSettingsChange"
        />
        <el-tooltip v-if="canOpenPopout" :content="t('preview.openExternal')" placement="bottom" popper-class="chemssh-passive-tooltip" :enterable="false" :show-after="500">
          <el-button :icon="FullScreen" circle size="small" @click="popoutOpen = true" />
        </el-tooltip>
      </div>
    </div>
    </div>

    <div v-if="loading && !showStructurePane && !showTextPane" class="preview-loading">
      <el-skeleton :rows="7" animated />
    </div>

    <Teleport :disabled="!shouldTeleportToPopout" :to="popoutPaneContainer ?? 'body'">
      <component
        :is="moleculeViewer"
        v-if="moleculeViewer"
        v-show="showStructurePane"
        :class="shouldTeleportToPopout ? 'preview-popout-pane' : 'preview-pane'"
        :ase-preview="aseStructure"
        :active="showStructurePane"
        @refresh="$emit('refresh')"
        @render-start="handleStructureRenderStart"
        @render-complete="handleStructureRenderComplete"
      />

      <div
        v-if="textPaneMounted"
        v-show="showTextPane"
        :class="[shouldTeleportToPopout ? 'preview-popout-pane' : 'preview-pane', 'text-editor-wrap']"
        @dblclick="handleTextWrapDblClick"
      >
        <MonacoTextEditor
          v-model="draft"
          class="text-editor"
          :path="file?.path"
          :readonly="!editingEnabled"
          @save="handleSaveClick"
        />
        <div
          class="editor-status-badge"
          :class="editorStatusClass"
          :title="!editingEnabled ? t('preview.dblClickToEdit') : undefined"
          aria-live="polite"
          @click="!editingEnabled && enableEditing()"
        >
          {{ editorStatusLabel }}
        </div>
      </div>
    </Teleport>

    <div v-if="showStructureLoadingOverlay" class="structure-loading-overlay" aria-live="polite" :aria-busy="!structureModuleFailed">
      <template v-if="structureModuleFailed">
        <span>{{ t('preview.structureModuleFailed') }}</span>
        <el-button class="structure-module-retry" size="small" @click="loadStructurePane">{{ t('toolbar.refresh') }}</el-button>
      </template>
      <template v-else>
        <el-icon class="structure-loading-spinner"><Loading /></el-icon>
        <span>{{ t('common.loading') }}</span>
      </template>
    </div>

    <div v-if="showStructureErrorWarning" class="preview-structure-warning" role="status">
      <el-icon><WarningFilled /></el-icon>
      <span>{{ t('viewer.vaspOutcarMdWarning') }}</span>
    </div>

    <div v-if="showEmptyState" class="empty-state">
      <el-empty :description="t('preview.empty')" />
    </div>

    <Teleport to="body">
      <div v-if="popoutOpen" class="preview-popout-panel" role="dialog" aria-modal="true" tabindex="-1">
        <div class="preview-popout-toolbar">
          <el-segmented
            v-if="structureCandidate && displayPath"
            :model-value="mode"
            :options="modeOptions"
            size="small"
            @update:model-value="handleModeChange"
          />
          <div class="preview-title">
            <span class="eyebrow">{{ previewTypeLabel }}</span>
            <strong>{{ displayName }}</strong>
            <span v-if="structureError" class="preview-error">{{ structureError }}</span>
          </div>
          <div class="preview-actions">
            <el-tooltip v-if="canEditText" :content="t('toolbar.refresh')" placement="bottom" popper-class="chemssh-passive-tooltip" :enterable="false" :show-after="500">
              <el-button :icon="Refresh" circle size="small" @click="refreshText" />
            </el-tooltip>
            <el-tooltip v-if="canEditText" :content="t('preview.edit')" placement="bottom" popper-class="chemssh-passive-tooltip" :enterable="false" :show-after="500">
              <el-button
                :icon="EditPen"
                circle
                size="small"
                :type="editingEnabled ? 'success' : 'default'"
                @click="enableEditing"
              />
            </el-tooltip>
            <el-tooltip v-if="canEditText" :content="saveTooltip" placement="bottom" popper-class="chemssh-passive-tooltip" :enterable="false" :show-after="500">
              <el-button
                :icon="SaveIcon"
                class="preview-save-button"
                :class="saveButtonClass"
                circle
                :type="saveButtonType"
                size="small"
                :aria-disabled="!canSave"
                @click="handleSaveClick"
              />
            </el-tooltip>
            <PreviewAutoOpenSettingsPopover
              v-if="autoOpenSettings"
              :settings="autoOpenSettings"
              :terminals="autoOpenTerminals ?? []"
              @change="handleAutoOpenSettingsChange"
            />
            <el-tooltip :content="t('preview.exitExternal')" placement="bottom" popper-class="chemssh-passive-tooltip" :enterable="false" :show-after="500">
              <el-button :icon="ScaleToOriginal" circle size="small" @click="popoutOpen = false" />
            </el-tooltip>
          </div>
        </div>

        <div class="preview-popout-content">
          <div v-if="showPopoutLoadingOverlay" class="preview-popout-loading" aria-live="polite" aria-busy="true">
            <el-icon class="structure-loading-spinner"><Loading /></el-icon>
            <span>{{ t('common.loading') }}</span>
          </div>

          <div ref="popoutPaneContainer" class="preview-popout-pane" />

          <div v-if="showPopoutStructureLoadingOverlay" class="structure-loading-overlay" aria-live="polite" :aria-busy="!structureModuleFailed">
            <template v-if="structureModuleFailed">
              <span>{{ t('preview.structureModuleFailed') }}</span>
              <el-button class="structure-module-retry" size="small" @click="loadStructurePane">{{ t('toolbar.refresh') }}</el-button>
            </template>
            <template v-else>
              <el-icon class="structure-loading-spinner"><Loading /></el-icon>
              <span>{{ t('common.loading') }}</span>
            </template>
          </div>
        </div>
      </div>
    </Teleport>
  </div>
</template>

<script setup lang="ts">
import { computed, defineAsyncComponent, defineComponent, h, ref, shallowRef, watch } from 'vue'
import { Close, EditPen, FolderOpened, FullScreen, Grid, Loading, Refresh, ScaleToOriginal, WarningFilled } from '@element-plus/icons-vue'
import type { FileReadResponse } from '../api/files'
import { t } from '../i18n'
import type { AsePreviewResponse } from '../types/structure'
import type { PreviewAutoOpenSettings, PreviewAutoOpenTerminalOption } from '../api/previewAutoOpen'
import PreviewAutoOpenSettingsPopover from './PreviewAutoOpenSettingsPopover.vue'
// Monaco 体积巨大，异步加载以确保其主包与 CSS 不进入首屏，仅在实际打开文本文件预览时才拉取。
const MonacoTextEditor = defineAsyncComponent(() => import('./MonacoTextEditor.vue'))

type PreviewMode = 'structure' | 'text'
type SaveState = 'readonly' | 'saved' | 'unsaved'

export type PreviewTabItem = {
  id: string
  path: string
  name: string
  parentHint: string
  dirty: boolean
  mode: PreviewMode
}

const props = defineProps<{
  file?: FileReadResponse | null
  aseStructure?: AsePreviewResponse | null
  mode?: PreviewMode
  loading?: boolean
  structureCandidate?: boolean
  structureError?: string | null
  autoOpenSettings?: PreviewAutoOpenSettings | null
  autoOpenTerminals?: PreviewAutoOpenTerminalOption[]
  workspaceRoot?: string | null
  tabs?: PreviewTabItem[]
  activeTabId?: string | null
  initialDraft?: string | null
  initialEditing?: boolean
  showLocateAction?: boolean
  showSendToCanvas?: boolean
}>()

const emit = defineEmits<{
  refresh: []
  save: [content: string]
  'update:mode': [mode: PreviewMode]
  'update:auto-open-settings': [settings: PreviewAutoOpenSettings]
  'select-tab': [tabId: string]
  'close-tab': [tabId: string]
  'draft-change': [draft: string, dirty: boolean, editing: boolean]
  'locate-file': [path: string]
  'send-to-canvas': [path: string]
}>()

const SaveIcon = defineComponent({
  name: 'SaveIcon',
  setup() {
    return () =>
      h('svg', { viewBox: '0 0 1024 1024', xmlns: 'http://www.w3.org/2000/svg' }, [
        h('path', {
          fill: 'currentColor',
          d: 'M192 96h574.6L864 193.4V928H192V96zm64 64v704h80V544h352v320h112V220l-60-60h-36v288H320V160h-64zm128 0v224h256V160H384zm16 448v256h224V608H400z'
        })
      ])
  }
})

const draft = ref('')
const editingEnabled = ref(false)
const currentFilePath = ref<string | null>(null)
const moleculeViewer = shallowRef<typeof import('./MoleculeViewer.vue')['default']>()
const structureModuleLoading = ref(false)
const structureModuleFailed = ref(false)
const textPaneMounted = ref(false)
const structureRenderPending = ref(false)
const popoutOpen = ref(false)
const popoutPaneContainer = ref<HTMLElement | null>(null)
const shouldTeleportToPopout = ref(false)

const previewTabs = computed(() => props.tabs ?? [])
let syncingExternalFile = false

watch(
  () => [props.file, props.initialDraft, props.initialEditing] as const,
  ([file, initialDraft, initialEditing]) => {
    syncingExternalFile = true
    const nextPath = file?.path ?? null
    const pathChanged = nextPath !== currentFilePath.value
    currentFilePath.value = nextPath
    draft.value = typeof initialDraft === 'string' ? initialDraft : (file?.content ?? '')
    if (pathChanged) {
      editingEnabled.value = Boolean(initialEditing)
    } else if (typeof initialEditing === 'boolean' && initialEditing) {
      editingEnabled.value = true
    }
    syncingExternalFile = false
  },
  { immediate: true }
)

watch(
  [draft, editingEnabled],
  ([nextDraft, nextEditing]) => {
    if (syncingExternalFile || !props.file) return
    emit('draft-change', nextDraft, nextDraft !== props.file.content, nextEditing)
  }
)

watch(
  () => props.mode,
  () => {
    if (props.mode !== 'text') editingEnabled.value = false
  }
)

const canEditText = computed(() => props.mode === 'text' && Boolean(props.file))
const dirty = computed(() => props.mode === 'text' && Boolean(props.file) && draft.value !== props.file?.content)
const canSave = computed(() => editingEnabled.value && dirty.value)
const showStructurePane = computed(() => props.mode === 'structure' && Boolean(props.aseStructure))
const showTextPane = computed(() => props.mode === 'text' && Boolean(props.file))
const showPopoutStructurePane = computed(() => popoutOpen.value && showStructurePane.value)
const showEmptyState = computed(() => !props.loading && !showStructurePane.value && !showTextPane.value)
const showStructureLoadingOverlay = computed(() => showStructurePane.value && (props.loading || structureModuleLoading.value || structureRenderPending.value || structureModuleFailed.value))
const showPopoutStructureLoadingOverlay = computed(() => showPopoutStructurePane.value && (props.loading || structureModuleLoading.value || structureRenderPending.value || structureModuleFailed.value))
const showPopoutLoadingOverlay = computed(() => popoutOpen.value && props.loading && !showStructurePane.value && !showTextPane.value)
const showStructureErrorWarning = computed(() => Boolean(props.structureError && isOutcarPath(displayPath.value)))
const canOpenPopout = computed(() =>
  showStructurePane.value ||
  showTextPane.value ||
  (popoutOpen.value && props.loading && Boolean(props.file || props.aseStructure))
)

watch(
  showStructurePane,
  active => {
    if (active) void loadStructurePane()
  },
  { immediate: true }
)

async function loadStructurePane() {
  if (moleculeViewer.value || structureModuleLoading.value) return
  structureModuleFailed.value = false
  structureModuleLoading.value = true
  try {
    moleculeViewer.value = (await import('./MoleculeViewer.vue')).default
  } catch {
    structureModuleFailed.value = true
  } finally {
    structureModuleLoading.value = false
  }
}

watch(
  showTextPane,
  active => {
    if (active) textPaneMounted.value = true
  },
  { immediate: true }
)

watch(
  [popoutOpen, popoutPaneContainer],
  ([open, container]) => {
    shouldTeleportToPopout.value = Boolean(open && container)
  },
  { immediate: true }
)

watch(
  () => [props.loading, props.mode, props.aseStructure] as const,
  ([loading, mode, structure], previous) => {
    if (loading && mode === 'structure' && structure) {
      structureRenderPending.value = true
    } else if (mode !== 'structure' || !structure) {
      structureRenderPending.value = false
    } else if (!loading && previous?.[0] && structure === previous[2]) {
      structureRenderPending.value = false
    }
  }
)

watch(
  canOpenPopout,
  canOpen => {
    if (!canOpen) popoutOpen.value = false
  }
)
const editorStatusClass = computed(() => {
  return `is-${saveState.value}`
})
const editorStatusLabel = computed(() => {
  return saveStateLabel.value
})
const saveState = computed<SaveState>(() => {
  if (!editingEnabled.value) return 'readonly'
  return dirty.value ? 'unsaved' : 'saved'
})
const saveStateLabel = computed(() => {
  if (saveState.value === 'readonly') return t('preview.readonly')
  return saveState.value === 'unsaved' ? t('preview.statusUnsaved') : t('preview.statusSaved')
})
const saveTooltip = computed(() => saveStateLabel.value)
const saveButtonType = computed(() => {
  if (saveState.value === 'saved') return 'success'
  if (saveState.value === 'unsaved') return 'danger'
  return undefined
})
const saveButtonClass = computed(() => `is-${saveState.value}`)

const modeOptions = computed(() => [
  { label: t('preview.type.structure'), value: 'structure' },
  { label: t('preview.type.text'), value: 'text' }
])

const displayName = computed(() => {
  if (props.mode === 'text') return props.file?.name ?? t('file.noFileSelected')
  if (props.mode === 'structure') return props.aseStructure?.name ?? t('file.noFileSelected')
  return props.file?.name ?? props.aseStructure?.name ?? t('file.noFileSelected')
})
const displayPath = computed(() => {
  if (props.mode === 'text') return props.file?.path ?? ''
  if (props.mode === 'structure') return props.aseStructure?.path ?? ''
  return props.file?.path ?? props.aseStructure?.path ?? ''
})

const parentPathHint = computed(() => {
  const full = displayPath.value.trim()
  if (!full) return ''
  const sep = full.includes('\\') && !full.startsWith('/') ? '\\' : '/'
  const idx = full.lastIndexOf(sep)
  if (idx <= 0) return ''
  const parent = full.slice(0, idx)
  const root = (props.workspaceRoot ?? '').trim().replace(/[\\/]+$/, '')
  if (root && parent === root) return '~'
  if (root && parent.startsWith(`${root}${sep}`)) {
    return `~${parent.slice(root.length)}`
  }
  return parent
})

function isOutcarPath(path: string) {
  const name = path.split(/[\\/]/).pop()?.toUpperCase() ?? ''
  return name.includes('OUTCAR')
}

function enableEditing() {
  editingEnabled.value = true
}

function toggleEditing() {
  if (editingEnabled.value && dirty.value) return
  editingEnabled.value = !editingEnabled.value
}

function handleTextWrapDblClick() {
  if (!editingEnabled.value && canEditText.value) {
    enableEditing()
  }
}

function refreshText() {
  editingEnabled.value = false
  emit('refresh')
}

function handleSaveClick() {
  if (!canSave.value) return
  emit('save', draft.value)
}

function handleStructureRenderStart() {
  if (showStructurePane.value) structureRenderPending.value = true
}

function handleStructureRenderComplete() {
  structureRenderPending.value = false
}

function handleModeChange(value: string | number | boolean) {
  if (value === 'structure' || value === 'text') {
    emit('update:mode', value)
  }
}

function handleAutoOpenSettingsChange(settings: PreviewAutoOpenSettings) {
  emit('update:auto-open-settings', settings)
}

const previewTypeLabel = computed(() => {
  if (props.mode === 'structure' && props.aseStructure) return t('preview.type.structure')
  if (!props.file) return t('preview.type.preview')
  if (props.mode === 'text') return t('preview.type.text')
  if (props.mode === 'structure' && props.file.preview_type === 'structure') return t('preview.type.structure')
  if (props.file.preview_type === 'directory') return t('preview.type.directory')
  return t('preview.type.file')
})
</script>
