<template>
  <div class="file-preview">
    <div class="preview-chrome">
    <div v-if="previewTabs.length > 0" class="preview-tabbar" role="tablist" :aria-label="t('preview.tabsLabel')">
      <div
        v-for="tab in previewTabs"
        :key="tab.id"
        class="preview-tab"
        :class="{
          'is-active': tab.id === activeTabId,
          'is-dirty': tab.dirty,
          'is-dragging': draggingTabId === tab.id,
          'is-reorder-target': reorderTargetTabId === tab.id
        }"
        role="tab"
        tabindex="0"
        draggable="true"
        :aria-selected="tab.id === activeTabId"
        :title="tab.path"
        @click="$emit('select-tab', tab.id)"
        @auxclick.middle.prevent="$emit('close-tab', tab.id)"
        @contextmenu.prevent="openTabContextMenu(tab, $event)"
        @keydown.enter.prevent="$emit('select-tab', tab.id)"
        @keydown.space.prevent="$emit('select-tab', tab.id)"
        @dragstart="handleTabDragStart(tab.id, $event)"
        @dragover="handleTabDragOver(tab.id, $event)"
        @dragleave="handleTabDragLeave(tab.id)"
        @drop="handleTabDrop(tab.id, $event)"
        @dragend="handleTabDragEnd"
      >
        <span v-if="tab.dirty" class="preview-tab-dirty-dot" :title="t('preview.statusUnsaved')" />
        <el-icon v-if="tab.externalChanged" class="preview-updated-icon" :title="t('preview.updated')"><Refresh /></el-icon>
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

    <div
      class="preview-header"
      :class="{
        'has-mode-switch': Boolean((structureCandidate || imageCandidate || scientificKind) && displayPath),
        'has-tabs': previewTabs.length > 0
      }"
    >
      <el-segmented
        v-if="(structureCandidate || imageCandidate || scientificKind) && displayPath"
        :model-value="mode"
        :options="modeOptions"
        size="small"
        @update:model-value="handleModeChange"
      />
      <div class="preview-title" :title="displayPath || displayName">
        <span class="eyebrow">{{ previewTypeLabel }}</span>
        <div class="preview-title-line">
          <strong v-if="previewTabs.length === 0 || !parentPathHint">{{ displayName }}</strong>
          <span v-if="parentPathHint" class="preview-parent-hint">{{ parentPathHint }}</span>
        </div>
        <span v-if="structureError" class="preview-error" :title="structureError">{{ structureError }}</span>
      </div>
      <div class="preview-actions">
        <el-tooltip v-if="displayPath && showLocateAction" :content="t('preview.locateInFiles')" placement="bottom" popper-class="chemssh-passive-tooltip" :enterable="false" :show-after="500">
          <el-button :icon="FolderOpened" circle size="small" @click="$emit('locate-file', displayPath)" />
        </el-tooltip>
        <el-tooltip v-if="displayPath && showSendToCanvas" :content="t('canvas.sendToCanvas')" placement="bottom" popper-class="chemssh-passive-tooltip" :enterable="false" :show-after="500">
          <el-button :icon="Grid" circle size="small" @click="$emit('send-to-canvas', displayPath)" />
        </el-tooltip>
        <el-tooltip v-if="canEditText" :content="wordWrapEnabled ? t('preview.wordWrapDisable') : t('preview.wordWrapEnable')" placement="bottom" popper-class="chemssh-passive-tooltip" :enterable="false" :show-after="500">
          <el-button
            :icon="WordWrapIcon"
            circle
            size="small"
            :type="wordWrapEnabled ? 'primary' : 'default'"
            :plain="wordWrapEnabled"
            :aria-pressed="wordWrapEnabled"
            @click="toggleWordWrap"
          />
        </el-tooltip>
        <el-tooltip v-if="canRefreshPreview" :content="t('toolbar.refresh')" placement="bottom" popper-class="chemssh-passive-tooltip" :enterable="false" :show-after="500">
          <el-button :icon="Refresh" circle size="small" :loading="Boolean(loading)" @click="requestReload" />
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
    <div v-if="externalChanged && !popoutOpen" class="preview-update-notice" role="status">
      <span>{{ t('preview.updated') }}</span>
      <el-button :icon="Refresh" size="small" :disabled="loading" @click="requestReload">{{ t('preview.reload') }}</el-button>
    </div>
    </div>

    <div v-if="loading && !showStructurePane && !showTextPane && !showImagePane" class="preview-loading">
      <el-skeleton :rows="7" animated />
    </div>

    <Teleport :disabled="!shouldTeleportToPopout" :to="popoutPaneContainer ?? 'body'">
      <div
        v-if="imageCandidate && imageUrl"
        v-show="mode === 'image'"
        :class="shouldTeleportToPopout ? 'preview-popout-pane image-preview-pane' : 'preview-pane image-preview-pane'"
      >
        <img :src="imageUrl" :alt="displayName" decoding="async" class="image-preview" />
      </div>
      <component
        :is="moleculeViewer"
        v-if="moleculeViewer"
        v-show="showStructurePane"
        :class="shouldTeleportToPopout ? 'preview-popout-pane' : 'preview-pane'"
        :ase-preview="aseStructure"
        :active="showStructurePane"
        @refresh="requestReload"
        @render-start="handleStructureRenderStart"
        @render-complete="handleStructureRenderComplete"
      />
      <ScientificPreview
        v-if="scientificKind && (mode === 'frequencies' || mode === 'volume')"
        :key="`${scientificPath || displayPath}:${mode}`"
        :path="scientificPath || displayPath"
        :kind="scientificViewMode"
        :initial-volume="initialVolume"
        v-show="showScientificPane"
        class="preview-pane scientific-preview-host"
      />

      <div
        v-if="textPaneMounted"
        v-show="showTextPane"
        :class="[shouldTeleportToPopout ? 'preview-popout-pane' : 'preview-pane', 'text-editor-wrap']"
        @dblclick="handleTextWrapDblClick"
      >
        <CodeMirrorTextEditor
          :key="activeTabId || file?.path"
          v-model="draft"
          class="text-editor"
          :path="file?.path"
          :readonly="!editingEnabled"
          :word-wrap="wordWrapEnabled"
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
            v-if="(structureCandidate || imageCandidate || scientificKind) && displayPath"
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
            <el-button v-if="externalChanged" :icon="Refresh" size="small" :disabled="loading" @click="requestReload">
              {{ t('preview.updated') }} · {{ t('preview.reload') }}
            </el-button>
            <el-tooltip v-if="canEditText" :content="wordWrapEnabled ? t('preview.wordWrapDisable') : t('preview.wordWrapEnable')" placement="bottom" popper-class="chemssh-passive-tooltip" :enterable="false" :show-after="500">
              <el-button
                :icon="WordWrapIcon"
                circle
                size="small"
                :type="wordWrapEnabled ? 'primary' : 'default'"
                :plain="wordWrapEnabled"
                :aria-pressed="wordWrapEnabled"
                @click="toggleWordWrap"
              />
            </el-tooltip>
            <el-tooltip v-if="canRefreshPreview" :content="t('toolbar.refresh')" placement="bottom" popper-class="chemssh-passive-tooltip" :enterable="false" :show-after="500">
              <el-button :icon="Refresh" circle size="small" :loading="Boolean(loading)" @click="requestReload" />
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

      <div
        v-if="tabContextMenu.visible && tabContextMenu.tabId"
        class="file-context-menu"
        :style="{ left: `${tabContextMenu.x}px`, top: `${tabContextMenu.y}px` }"
        role="menu"
        @click.stop
        @contextmenu.prevent
      >
        <button class="context-menu-item" type="button" role="menuitem" @click="duplicateContextTab">
          <el-icon><CopyDocument /></el-icon>
          <span>{{ t('tabMenu.duplicate') }}</span>
          <span />
        </button>
        <button class="context-menu-item" type="button" role="menuitem" @click="copyContextTabPath">
          <el-icon><CopyDocument /></el-icon>
          <span>{{ t('tabMenu.copyPath') }}</span>
          <span />
        </button>
        <span class="context-menu-separator" role="separator" />
        <button class="context-menu-item is-danger" type="button" role="menuitem" @click="closeContextTab">
          <el-icon><Close /></el-icon>
          <span>{{ t('tabMenu.close') }}</span>
          <span />
        </button>
        <button
          class="context-menu-item"
          type="button"
          role="menuitem"
          :disabled="!canCloseRightContextTabs"
          @click="closeRightContextTabs"
        >
          <span />
          <span>{{ t('tabMenu.closeRight') }}</span>
          <span />
        </button>
        <button
          class="context-menu-item"
          type="button"
          role="menuitem"
          :disabled="!canCloseOtherContextTabs"
          @click="closeOtherContextTabs"
        >
          <span />
          <span>{{ t('tabMenu.closeOthers') }}</span>
          <span />
        </button>
        <button
          class="context-menu-item is-danger"
          type="button"
          role="menuitem"
          :disabled="previewTabs.length === 0"
          @click="closeAllContextTabs"
        >
          <span />
          <span>{{ t('tabMenu.closeAll') }}</span>
          <span />
        </button>
      </div>
    </Teleport>
  </div>
</template>

<script setup lang="ts">
import { isTextFileResponse } from '../api/previewUtils'
import { computed, defineAsyncComponent, defineComponent, h, onBeforeUnmount, onMounted, ref, shallowRef, watch } from 'vue'
import { Close, CopyDocument, EditPen, FolderOpened, FullScreen, Grid, Loading, Refresh, ScaleToOriginal, WarningFilled } from '@element-plus/icons-vue'
import { ElMessageBox } from 'element-plus'
import type { FileReadResponse } from '../api/files'
import { t } from '../i18n'
import type { AsePreviewResponse } from '../types/structure'
import type { PreviewAutoOpenSettings, PreviewAutoOpenTerminalOption } from '../api/previewAutoOpen'
import PreviewAutoOpenSettingsPopover from './PreviewAutoOpenSettingsPopover.vue'
import ScientificPreview from './canvas/ScientificPreview.vue'
import { loadChemSSHViewer, loadMoleculeViewerComponent } from '../viewer/loadViewer'
import type { ScientificPreviewKind } from '../api/fileTypes'
import type { VolumePreview } from '../api/structures'
// 文本编辑器异步加载，确保 CodeMirror 及其语言包不进入首屏，仅在实际打开文本文件预览时拉取。
const CodeMirrorTextEditor = defineAsyncComponent(() => import('./CodeMirrorTextEditor.vue'))

type PreviewMode = 'structure' | 'text' | 'image' | 'frequencies' | 'volume'
type SaveState = 'readonly' | 'saved' | 'unsaved'

export type PreviewTabItem = {
  id: string
  path: string
  name: string
  parentHint: string
  dirty: boolean
  externalChanged: boolean
  mode: PreviewMode
}

const props = defineProps<{
  file?: FileReadResponse | null
  imageUrl?: string | null
  aseStructure?: AsePreviewResponse | null
  mode?: PreviewMode
  loading?: boolean
  fileUpdated?: boolean
  structureCandidate?: boolean
  imageCandidate?: boolean
  scientificKind?: ScientificPreviewKind | null
  scientificPath?: string | null
  initialVolume?: VolumePreview
  structureError?: string | null
  autoOpenSettings?: PreviewAutoOpenSettings | null
  autoOpenTerminals?: PreviewAutoOpenTerminalOption[]
  workspaceRoot?: string | null
  tabs?: PreviewTabItem[]
  activeTabId?: string | null
  initialDraft?: string | null
  initialEditing?: boolean
  saving?: boolean
  panelVisible?: boolean
  showLocateAction?: boolean
  showSendToCanvas?: boolean
}>()

const emit = defineEmits<{
  refresh: [discardDraft: boolean]
  save: [content: string]
  'update:mode': [mode: PreviewMode]
  'update:auto-open-settings': [settings: PreviewAutoOpenSettings]
  'select-tab': [tabId: string]
  'close-tab': [tabId: string]
  'duplicate-tab': [tabId: string]
  'copy-path': [path: string]
  'close-right-tabs': [tabId: string]
  'close-other-tabs': [tabId: string]
  'close-all-tabs': []
  'reorder-tab': [sourceId: string, targetId: string]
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

const WordWrapIcon = defineComponent({
  name: 'WordWrapIcon',
  setup() {
    return () =>
      h('svg', { viewBox: '0 0 24 24', xmlns: 'http://www.w3.org/2000/svg', fill: 'none', stroke: 'currentColor', 'stroke-width': '2', 'stroke-linecap': 'round', 'stroke-linejoin': 'round' }, [
        h('line', { x1: '3', y1: '6', x2: '21', y2: '6' }),
        h('path', { d: 'M3 12h15a3 3 0 1 1 0 6h-4' }),
        h('polyline', { points: '16 15 13 18 16 21' }),
        h('line', { x1: '3', y1: '18', x2: '9', y2: '18' })
      ])
  }
})

const WORD_WRAP_STORAGE_KEY = 'chemssh.preview.wordWrap'
function readInitialWordWrap(): boolean {
  try {
    const raw = window.localStorage.getItem(WORD_WRAP_STORAGE_KEY)
    if (raw === '0' || raw === 'false') return false
  } catch {
    // ignore storage errors
  }
  return true
}

const wordWrapEnabled = ref(readInitialWordWrap())
function toggleWordWrap() {
  wordWrapEnabled.value = !wordWrapEnabled.value
  try {
    window.localStorage.setItem(WORD_WRAP_STORAGE_KEY, wordWrapEnabled.value ? '1' : '0')
  } catch {
    // ignore storage errors
  }
}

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
const currentTab = computed(() => previewTabs.value.find(tab => tab.id === props.activeTabId))
const externalChanged = computed(() => props.fileUpdated || currentTab.value?.externalChanged)
let syncingExternalFile = false

const PREVIEW_TAB_DRAG_MIME = 'application/x-chemssh-preview-tab'
const draggingTabId = ref<string | null>(null)
const reorderTargetTabId = ref<string | null>(null)
const tabContextMenu = ref<{ visible: boolean; x: number; y: number; tabId: string | null }>({
  visible: false,
  x: 0,
  y: 0,
  tabId: null
})

const contextMenuTabIndex = computed(() =>
  tabContextMenu.value.tabId
    ? previewTabs.value.findIndex(item => item.id === tabContextMenu.value.tabId)
    : -1
)
const canCloseRightContextTabs = computed(() =>
  contextMenuTabIndex.value >= 0 && contextMenuTabIndex.value < previewTabs.value.length - 1
)
const canCloseOtherContextTabs = computed(() =>
  contextMenuTabIndex.value >= 0 && previewTabs.value.length > 1
)

function openTabContextMenu(tab: PreviewTabItem, event: MouseEvent) {
  const menuWidth = 196
  const menuHeight = 268
  const x = Math.min(Math.max(8, event.clientX), Math.max(8, window.innerWidth - menuWidth - 8))
  const y = Math.min(Math.max(8, event.clientY), Math.max(8, window.innerHeight - menuHeight - 8))
  tabContextMenu.value = { visible: true, x, y, tabId: tab.id }
}

function closeTabContextMenu() {
  if (!tabContextMenu.value.visible) return
  tabContextMenu.value = { visible: false, x: 0, y: 0, tabId: null }
}

function handleTabContextKeydown(event: KeyboardEvent) {
  if (event.key === 'Escape') closeTabContextMenu()
}

function duplicateContextTab() {
  const tabId = tabContextMenu.value.tabId
  closeTabContextMenu()
  if (tabId) emit('duplicate-tab', tabId)
}

function copyContextTabPath() {
  const path = tabContextMenu.value.tabId
    ? previewTabs.value.find(tab => tab.id === tabContextMenu.value.tabId)?.path
    : null
  closeTabContextMenu()
  if (path) emit('copy-path', path)
}

function closeContextTab() {
  const tabId = tabContextMenu.value.tabId
  closeTabContextMenu()
  if (tabId) emit('close-tab', tabId)
}

function closeRightContextTabs() {
  const tabId = tabContextMenu.value.tabId
  closeTabContextMenu()
  if (tabId) emit('close-right-tabs', tabId)
}

function closeOtherContextTabs() {
  const tabId = tabContextMenu.value.tabId
  closeTabContextMenu()
  if (tabId) emit('close-other-tabs', tabId)
}

function closeAllContextTabs() {
  closeTabContextMenu()
  emit('close-all-tabs')
}

function handleTabDragStart(tabId: string, event: DragEvent) {
  if (!event.dataTransfer) return
  draggingTabId.value = tabId
  event.dataTransfer.effectAllowed = 'move'
  event.dataTransfer.setData(PREVIEW_TAB_DRAG_MIME, tabId)
}

function handleTabDragOver(targetTabId: string, event: DragEvent) {
  const types = Array.from(event.dataTransfer?.types ?? [])
  if (!types.includes(PREVIEW_TAB_DRAG_MIME) || draggingTabId.value === targetTabId) return
  event.preventDefault()
  event.stopPropagation()
  if (event.dataTransfer) event.dataTransfer.dropEffect = 'move'
  reorderTargetTabId.value = targetTabId
}

function handleTabDragLeave(targetTabId: string) {
  if (reorderTargetTabId.value === targetTabId) reorderTargetTabId.value = null
}

function handleTabDrop(targetTabId: string, event: DragEvent) {
  if (reorderTargetTabId.value === targetTabId) reorderTargetTabId.value = null
  const sourceTabId = event.dataTransfer?.getData(PREVIEW_TAB_DRAG_MIME)
  if (!sourceTabId) return
  draggingTabId.value = null
  event.preventDefault()
  event.stopPropagation()
  if (sourceTabId !== targetTabId) {
    emit('reorder-tab', sourceTabId, targetTabId)
  }
}

function handleTabDragEnd() {
  draggingTabId.value = null
  reorderTargetTabId.value = null
}

onMounted(() => {
  window.addEventListener('click', closeTabContextMenu)
  window.addEventListener('keydown', handleTabContextKeydown)
})

onBeforeUnmount(() => {
  window.removeEventListener('click', closeTabContextMenu)
  window.removeEventListener('keydown', handleTabContextKeydown)
})

watch(
  () => [props.file, props.initialDraft, props.initialEditing, props.activeTabId] as const,
  ([file, initialDraft, initialEditing]) => {
    syncingExternalFile = true
    const nextPath = file?.path ?? null
    const pathChanged = nextPath !== currentFilePath.value
    currentFilePath.value = nextPath
    draft.value = typeof initialDraft === 'string' ? initialDraft : (file?.content ?? '')
    if (pathChanged || props.activeTabId) {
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
    if (syncingExternalFile || !props.file || props.mode !== 'text') return
    emit('draft-change', nextDraft, nextDraft !== props.file.content, nextEditing)
  },
  { flush: 'sync' }
)

watch(
  () => props.mode,
  () => {
    if (props.mode !== 'text') editingEnabled.value = false
  }
)

const canEditText = computed(() => props.mode === 'text' && !props.loading && isTextFileResponse(props.file))
const canRefreshPreview = computed(() => canEditText.value || (props.mode === 'image' && Boolean(displayPath.value || props.imageUrl)))
const dirty = computed(() => props.mode === 'text' && isTextFileResponse(props.file) && draft.value !== props.file?.content)
const canSave = computed(() => canEditText.value && editingEnabled.value && dirty.value && !props.saving)
const showStructurePane = computed(() => props.mode === 'structure' && Boolean(props.aseStructure))
const showTextPane = computed(() => props.mode === 'text' && isTextFileResponse(props.file))
const showPopoutStructurePane = computed(() => popoutOpen.value && showStructurePane.value)
const showImagePane = computed(() => props.mode === 'image' && Boolean(props.imageUrl))
const showScientificPane = computed(() => Boolean(props.scientificKind && props.mode === props.scientificKind))
const scientificViewMode = computed(() => props.mode === 'volume' ? 'volume' : 'frequencies')
const showEmptyState = computed(() => !props.loading && !showStructurePane.value && !showTextPane.value && !showImagePane.value && !showScientificPane.value)
const showStructureLoadingOverlay = computed(() => showStructurePane.value && (props.loading || structureModuleLoading.value || structureRenderPending.value || structureModuleFailed.value))
const showPopoutStructureLoadingOverlay = computed(() => showPopoutStructurePane.value && (props.loading || structureModuleLoading.value || structureRenderPending.value || structureModuleFailed.value))
const showPopoutLoadingOverlay = computed(() => popoutOpen.value && props.loading && !showStructurePane.value && !showTextPane.value && !showImagePane.value)
const showStructureErrorWarning = computed(() => Boolean(props.structureError && isOutcarPath(displayPath.value)))
const canOpenPopout = computed(() =>
  showStructurePane.value ||
  showTextPane.value ||
  showImagePane.value ||
  showScientificPane.value ||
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
  void loadChemSSHViewer().catch(() => {})
  try {
    moleculeViewer.value = (await loadMoleculeViewerComponent()).default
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

watch(() => props.panelVisible, visible => {
  if (visible === false) popoutOpen.value = false
})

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
  ...(props.scientificKind === 'frequencies'
    ? [{ label: t('preview.type.structure'), value: 'structure' }, { label: t('science.frequencies'), value: 'frequencies' }]
    : props.scientificKind === 'volume'
      ? [{ label: t('science.surface'), value: 'volume' }]
      : props.imageCandidate ? [{ label: t('preview.type.image'), value: 'image' }] : [{ label: t('preview.type.structure'), value: 'structure' }]),
  { label: t('preview.type.text'), value: 'text' }
])

const displayName = computed(() => {
  if (props.mode === 'frequencies' || props.mode === 'volume') return props.file?.name ?? props.scientificPath?.split(/[\\/]/).pop() ?? t('file.noFileSelected')
  if (props.mode === 'image') return props.file?.name ?? t('file.noFileSelected')
  if (props.mode === 'text') return props.file?.name ?? t('file.noFileSelected')
  if (props.mode === 'structure') return props.aseStructure?.name ?? t('file.noFileSelected')
  return props.file?.name ?? props.aseStructure?.name ?? t('file.noFileSelected')
})
const displayPath = computed(() => {
  if (props.mode === 'frequencies' || props.mode === 'volume') return props.scientificPath ?? ''
  if (props.mode === 'image') return props.file?.path ?? ''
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

async function requestReload() {
  const discardDraft = Boolean(currentTab.value?.dirty || (props.file && draft.value !== props.file.content))
  if (discardDraft) {
    const file = props.file
    const tab = props.activeTabId
    const content = draft.value
    try {
      await ElMessageBox.confirm(t('preview.discardReload'), t('preview.statusUnsaved'), {
        type: 'warning', modalClass: 'preview-reload-confirm', confirmButtonText: t('preview.reload'), cancelButtonText: t('common.cancel')
      })
    } catch {
      return
    }
    if (file !== props.file || tab !== props.activeTabId || content !== draft.value) return
  }
  emit('refresh', discardDraft)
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
  if (value === 'structure' || value === 'text' || value === 'image' || value === 'frequencies' || value === 'volume') {
    emit('update:mode', value)
  }
}

function handleAutoOpenSettingsChange(settings: PreviewAutoOpenSettings) {
  emit('update:auto-open-settings', settings)
}

const previewTypeLabel = computed(() => {
  if (props.mode === 'frequencies') return t('science.frequencies')
  if (props.mode === 'volume') return t('science.surface')
  if (props.mode === 'image') return t('preview.type.image')
  if (props.mode === 'structure' && props.aseStructure) return t('preview.type.structure')
  if (!props.file) return t('preview.type.preview')
  if (props.mode === 'text') return t('preview.type.text')
  if (props.mode === 'structure' && props.file.preview_type === 'structure') return t('preview.type.structure')
  if (props.file.preview_type === 'directory') return t('preview.type.directory')
  return t('preview.type.file')
})
</script>
