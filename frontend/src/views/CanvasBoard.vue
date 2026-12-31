<template>
  <div class="canvas-board-view">
    <aside class="canvas-sidebar">
      <div class="canvas-sidebar-header">
        <div>
          <span class="eyebrow">{{ t('canvas.eyebrow') }}</span>
          <strong>{{ t('canvas.title') }}</strong>
        </div>
        <el-tooltip :content="t('canvas.newBoard')" placement="right" popper-class="chemssh-passive-tooltip" :enterable="false" :show-after="500">
          <el-button :icon="Plus" circle size="small" @click="createBoard" />
        </el-tooltip>
      </div>

      <div class="canvas-board-list">
        <button
          v-for="board in boardState.boards"
          :key="board.id"
          class="canvas-board-item"
          :class="{ 'is-active': board.id === boardState.activeBoardId }"
          type="button"
          @click="activateBoard(board.id)"
        >
          <span>{{ board.name }}</span>
          <small>{{ board.windows.length }} {{ t('canvas.windowCount') }}</small>
        </button>
      </div>

      <div class="canvas-sidebar-actions">
        <el-button :icon="EditPen" size="small" @click="renameActiveBoard">{{ t('canvas.renameBoard') }}</el-button>
        <el-button :icon="Delete" size="small" :disabled="boardState.boards.length <= 1" @click="deleteActiveBoard">
          {{ t('canvas.deleteBoard') }}
        </el-button>
      </div>
    </aside>

    <section class="canvas-workspace">
      <div class="canvas-toolbar">
        <div class="canvas-save-state" :class="`is-${saveStatus}`">
          <span />
          {{ saveStatusLabel }}
        </div>
        <div class="canvas-toolbar-actions">
          <el-dropdown
            v-if="favoritePaths.length > 0"
            trigger="click"
            @visible-change="(visible: boolean) => visible && refreshFavorites()"
            @command="handleOpenFavoriteWindow"
          >
            <el-button :icon="Star" size="small">{{ t('favorites.title') }}</el-button>
            <template #dropdown>
              <el-dropdown-menu>
                <el-dropdown-item v-for="fav in favoritePaths" :key="fav" :command="fav">
                  <span class="favorite-dropdown-entry" :title="fav">
                    <strong>{{ fileManagerDirectoryName(fav) || fav }}</strong>
                    <small>{{ fav }}</small>
                  </span>
                </el-dropdown-item>
              </el-dropdown-menu>
            </template>
          </el-dropdown>
          <el-dropdown trigger="click" @command="handleCreateWindowCommand">
            <el-button :icon="Plus" size="small" type="primary">{{ t('canvas.newWindow') }}</el-button>
            <template #dropdown>
              <el-dropdown-menu>
                <el-dropdown-item command="file-manager">{{ t('canvas.window.fileManager') }}</el-dropdown-item>
                <el-dropdown-item command="terminal">{{ t('canvas.window.terminal') }}</el-dropdown-item>
                <el-dropdown-item command="preview">{{ t('canvas.window.preview') }}</el-dropdown-item>
                <el-dropdown-item command="queue">{{ t('canvas.window.queue') }}</el-dropdown-item>
                <el-dropdown-item command="tail">{{ t('canvas.window.tail') }}</el-dropdown-item>
                <el-dropdown-item command="plugin">{{ t('canvas.window.plugin') }}</el-dropdown-item>
              </el-dropdown-menu>
            </template>
          </el-dropdown>
          <el-tooltip :content="t('canvas.fitView')" placement="bottom" popper-class="chemssh-passive-tooltip" :enterable="false" :show-after="500">
            <el-button :icon="Aim" circle size="small" @click="resetView" />
          </el-tooltip>
        </div>
      </div>

      <div
        ref="surfaceRef"
        class="canvas-surface"
        @wheel="handleWheel"
        @pointerdown.self="startPan"
      >
        <div
          v-if="activeBoard && activeBoard.windows.length === 0"
          class="canvas-empty"
        >
          <strong>{{ t('canvas.emptyTitle') }}</strong>
          <p>{{ t('canvas.emptyHint') }}</p>
          <el-button :icon="Plus" type="primary" @click="createWindow('file-manager')">{{ t('canvas.newWindow') }}</el-button>
        </div>

        <div class="canvas-stage" :style="stageStyle" @pointerdown.self="startPan">
          <svg
            v-if="bindingLinks.length > 0"
            class="canvas-binding-layer"
            :style="bindingLayerStyle"
            aria-hidden="true"
          >
            <g v-for="link in bindingLinks" :key="link.id" class="canvas-binding-link">
              <path :d="bindingPath(link)" :stroke="link.color" />
              <circle :cx="bindingPoint(link.startX, 'x')" :cy="bindingPoint(link.startY, 'y')" r="4" :fill="link.color" />
              <circle :cx="bindingPoint(link.endX, 'x')" :cy="bindingPoint(link.endY, 'y')" r="4" :fill="link.color" />
              <text :x="bindingLabelX(link)" :y="bindingLabelY(link)" :fill="link.color">{{ link.label }}</text>
            </g>
          </svg>
          <CanvasWindow
            v-for="{ owner, windowState } in renderedWindows"
            v-show="owner.id === activeBoard?.id"
            :key="`${owner.id}:${windowState.id}`"
            :window="windowState"
            :active="owner.id === activeBoard?.id && windowState.id === activeWindowId"
            :zoom="owner.viewport.zoom ?? 1"
            :kind-label="windowKindLabel(windowState)"
            :binding-label="windowBindingLabel(windowState)"
            :binding-color="windowBindingColor(windowState)"
            @activate="activateWindow"
            @move="moveWindow"
            @resize="resizeWindow"
            @close="closeWindow"
            @toggle-minimize="toggleMinimize"
          >
            <CanvasFileManagerWindow
              v-if="windowState.type === 'file-manager'"
              :initial-path="fileManagerPath(windowState)"
              :refresh-token="fileManagerRefreshToken(windowState.id)"
              :launcher-bridge-capabilities="launcherBridgeCapabilities"
              :workspace-root="systemInfo?.workspace_root"
              :preview-providers="previewProviders"
              @path-change="path => updateFileManagerPath(windowState.id, path)"
              @open-file="(item, editText) => openFileFromManager(windowState, item, editText)"
              @selection-change="(items, primary) => updateFileManagerSelection(windowState.id, items, primary)"
              @directories-change="paths => refreshFileManagersForDirectories(paths)"
            />
            <QueueStatus
              v-else-if="windowState.type === 'queue'"
              compact
              :workspace-root="systemInfo?.workspace_root"
              @open-workdir="path => $emit('open-workdir', path)"
            />
            <div v-else-if="windowState.type === 'tail'" class="canvas-tail-window">
              <LogViewer
                :path="tailPath(windowState)"
                :initial-lines="tailLines(windowState)"
                @lines-change="lines => updateTailLines(windowState.id, lines)"
              >
                <template #header-actions>
                  <el-dropdown
                    trigger="click"
                    placement="bottom"
                    @command="handleTailBindingChange(windowState.id, $event)"
                  >
                    <button
                      class="terminal-tab-icon terminal-tab-bind canvas-tail-bind-button"
                      :class="{ 'is-bound': Boolean(boundFileManagerId(windowState)) }"
                      type="button"
                      :style="bindingButtonStyle(windowState)"
                      :title="tailBindingHint(windowState)"
                      :aria-label="t('canvas.binding.selectFileManager')"
                    >
                      <el-icon><Link /></el-icon>
                    </button>
                    <template #dropdown>
                      <el-dropdown-menu>
                        <el-dropdown-item command="">{{ t('canvas.binding.none') }}</el-dropdown-item>
                        <el-dropdown-item
                          v-for="manager in fileManagerTargets"
                          :key="manager.id"
                          :command="manager.id"
                        >
                          <span class="canvas-binding-option">
                            <span class="canvas-binding-dot" :style="{ background: manager.color }" />
                            <span>{{ manager.title }}</span>
                          </span>
                        </el-dropdown-item>
                      </el-dropdown-menu>
                    </template>
                  </el-dropdown>
                </template>
              </LogViewer>
            </div>
            <TerminalPanel
              v-else-if="windowState.type === 'terminal'"
              :layout-version="terminalLayoutVersion"
              :workspace-root="systemInfo?.workspace_root"
              :allow-outside-root="systemInfo?.allow_outside_root"
              :file-managers="fileManagerTargetsFor(owner)"
              :panel-visible="owner.id === activeBoard?.id"
              :recovery-panel-id="JSON.stringify(['canvas', owner.id, windowState.id])"
              :initial-bindings="terminalBindingSummary(windowState)"
              @bound-cwd-change="(managerId, path) => updateFileManagerPath(managerId, path, owner.id)"
              @refresh-file-manager="(managerId, path) => refreshFileManagerFromTerminal(managerId, path, owner.id)"
              @binding-summary-change="summary => updateTerminalBindingSummary(windowState.id, summary, owner.id)"
            />
            <CanvasPreviewWindow
              v-else-if="windowState.type === 'preview'"
              :ref="instance => bindPreviewWindow(owner.id, windowState.id, instance)"
              :path="previewPath(windowState)"
              :preview-type="previewType(windowState)"
              :format="previewFormat(windowState)"
              :initial-editing-path="previewEditingPaths[windowState.id]"
              :panel-visible="owner.id === activeBoard?.id"
              :preview-providers="previewProviders"
              @path-change="(path, metadata) => updatePreviewPath(windowState.id, path, metadata, owner.id)"
            />
            <CanvasPluginWindow
              v-else-if="windowState.type === 'plugin'"
              :instance-id="windowState.id"
              :plugin-id="pluginPayloadString(windowState, 'pluginId')"
              :panel-id="pluginPayloadString(windowState, 'panelId')"
              :asset-url="pluginPayloadString(windowState, 'assetUrl')"
              :api-base="pluginPayloadString(windowState, 'apiBase')"
              @payload-change="payload => updatePluginPayload(windowState.id, payload)"
              @title-change="title => updateWindowTitle(windowState.id, title)"
              @register-provider="registerPreviewProvider"
              @unregister-provider="unregisterPreviewProvider"
            />
            <div v-else class="canvas-placeholder">
              <strong>{{ windowState.title }}</strong>
              <p>{{ t('canvas.placeholder') }}</p>
            </div>
          </CanvasWindow>
        </div>

        <div class="canvas-zoom-controls">
          <el-button :icon="Minus" circle size="small" @click="zoomBy(0.9)" />
          <span>{{ Math.round((activeBoard?.viewport.zoom ?? 1) * 100) }}%</span>
          <el-button :icon="Plus" circle size="small" @click="zoomBy(1.1)" />
        </div>
      </div>
    </section>
  </div>
</template>

<script setup lang="ts">
import { computed, onBeforeUnmount, onMounted, ref, watch } from 'vue'
import { storeToRefs } from 'pinia'
import { ElMessage, ElMessageBox } from 'element-plus'
import { Aim, Delete, EditPen, Link, Minus, Plus, Star } from '@element-plus/icons-vue'
import { heartbeatClientCache, loadClientCache, saveCanvasBoards } from '../api/clientCache'
import {
  configureClientPreferencesScope,
  getClientPreferences,
  saveClientPreferencesPatch,
  setClientPreferencesState
} from '../api/clientPreferences'
import {
  loadLauncherBridgeCapabilities,
  parentDirectoryPath,
  type LauncherBridgeCapabilities,
  type LauncherBridgeSyncEvent
} from '../api/launcherBridge'
import QueueStatus from '../components/QueueStatus.vue'
import LogViewer from '../components/LogViewer.vue'
import TerminalPanel from '../components/terminal/TerminalPanel.vue'
import CanvasFileManagerWindow from '../components/canvas/CanvasFileManagerWindow.vue'
import CanvasPluginWindow from '../components/canvas/CanvasPluginWindow.vue'
import CanvasPreviewWindow from '../components/canvas/CanvasPreviewWindow.vue'
import CanvasWindow from '../components/canvas/CanvasWindow.vue'
import { t } from '../i18n'
import {
  createWorkspaceScope,
  sanitizeCanvasBoardStateForWorkspace,
  scopedLocalStorageKey,
  workspacePathOrRoot
} from '../api/workspaceScope'
import {
  DEFAULT_CANVAS_VIEWPORT,
  CANVAS_WINDOW_MINIMIZED_HEIGHT,
  createDefaultBoardState,
  newIdToken,
  type CanvasBoard,
  type CanvasBoardState,
  type CanvasFileManagerBindingTarget,
  type CanvasTerminalTabBinding,
  type CanvasWindowState,
  type CanvasWindowType
} from '../types/canvasBoard'
import type { FileItem, PreviewType } from '../api/files'
import { isTailCandidate } from '../api/fileTypes'
import type { FilePreviewProvider } from '../api/filePreviewProviders'
import { useCanvasViewport } from '../composables/useCanvasViewport'
import { useSystemStore } from '../stores/system'

type CanvasOpenRequest = {
  id: number
  kind: 'file-manager' | 'preview'
  path: string
  previewType?: string | null
  format?: string | null
}

const props = defineProps<{
  openRequest?: CanvasOpenRequest | null
}>()

defineEmits<{
  'open-workdir': [path: string]
}>()

const systemStore = useSystemStore()
const { systemInfo: systemStoreInfo, syncEvents: systemStoreSyncEvents } = storeToRefs(systemStore)
const systemInfo = computed(() => systemStoreInfo.value)
const syncEvents = computed(() => systemStoreSyncEvents.value)

type SaveStatus = 'saved' | 'dirty' | 'saving' | 'error'

const LOCAL_BOARDS_KEY = 'chemssh.canvas.boards.v1'
const BINDING_ANCHOR_MAX_HEIGHT = 220
const BINDING_COLORS = ['#176b87', '#168a45', '#b54708', '#7a4fb4', '#c11574', '#0e7490']

const surfaceRef = ref<HTMLElement | null>(null)
const boardState = ref<CanvasBoardState>(createDefaultBoardState())
const defaultTailLines = ref(20)
const favoritePaths = ref<string[]>([])
let handledOpenRequestId = 0
const activeWindowId = ref<string | null>(null)
const saveStatus = ref<SaveStatus>('saved')
const terminalLayoutVersion = ref(0)
const fileManagerRefreshTokens = ref<Record<string, number>>({})
const launcherBridgeCapabilities = ref<LauncherBridgeCapabilities | null>(null)
const previewProviders = ref<FilePreviewProvider[]>([])
const previewProviderRegistrations = ref<Record<string, Record<string, FilePreviewProvider>>>({})
let saveTimer: number | undefined
let pendingBoardSave: { signature: string; promise: Promise<void> } | undefined
let heartbeatTimer: number | undefined
let hydrated = false
let mounted = false

const activeBoard = computed(() => {
  return boardState.value.boards.find(board => board.id === boardState.value.activeBoardId) ?? boardState.value.boards[0] ?? null
})

const visitedBoards = new Set<string>()
watch(() => activeBoard.value?.id, id => { if (id) visitedBoards.add(id) }, { immediate: true, flush: 'sync' })
const renderedWindows = computed(() => boardState.value.boards.flatMap(owner =>
  owner.windows
    .filter(windowState => owner.id === activeBoard.value?.id ||
      (visitedBoards.has(owner.id) && (windowState.type === 'terminal' || windowState.type === 'preview')))
    .map(windowState => ({ owner, windowState }))
))

type CanvasPreviewHandle = { confirmDiscard: () => Promise<boolean> }
const previewWindows = new Map<string, CanvasPreviewHandle>()
function bindPreviewWindow(boardId: string, windowId: string, instance: unknown) {
  const key = `${boardId}:${windowId}`
  if (instance) previewWindows.set(key, instance as CanvasPreviewHandle)
  else previewWindows.delete(key)
}
function confirmPreviewDiscard(boardId: string, windowId: string) {
  return previewWindows.get(`${boardId}:${windowId}`)?.confirmDiscard() ?? Promise.resolve(true)
}

const { resetView, zoomBy, handleWheel, startPan } = useCanvasViewport(
  surfaceRef,
  activeBoard,
  () => {
    terminalLayoutVersion.value += 1
  }
)

const stageStyle = computed(() => {
  const viewport = activeBoard.value?.viewport ?? DEFAULT_CANVAS_VIEWPORT
  return {
    transform: `translate(${viewport.x}px, ${viewport.y}px) scale(${viewport.zoom})`
  }
})

const saveStatusLabel = computed(() => {
  if (saveStatus.value === 'saving') return t('canvas.saving')
  if (saveStatus.value === 'dirty') return t('canvas.unsaved')
  if (saveStatus.value === 'error') return t('canvas.saveFailed')
  return t('canvas.saved')
})

const fileManagerTargets = computed(() => fileManagerTargetsFor(activeBoard.value))

function fileManagerTargetsFor(board: CanvasBoard | null): CanvasFileManagerBindingTarget[] {
  return (board?.windows ?? [])
    .filter(windowState => windowState.type === 'file-manager')
    .map((windowState, index) => ({
      id: windowState.id,
      title: fileManagerDisplayLabel(windowState, index),
      path: fileManagerPath(windowState),
      color: fileManagerColor(windowState, index)
    }))
}

type BindingLink = {
  id: string
  startX: number
  startY: number
  endX: number
  endY: number
  color: string
  label: string
}

const bindingLinks = computed<BindingLink[]>(() => {
  const board = activeBoard.value
  if (!board) return []
  const fileManagers = new Map(fileManagerTargets.value.map(item => [item.id, item]))
  const windows = new Map(board.windows.map(windowState => [windowState.id, windowState]))
  const links: BindingLink[] = []

  for (const windowState of board.windows) {
    if (windowState.type === 'tail') {
      const managerId = boundFileManagerId(windowState)
      const manager = managerId ? fileManagers.get(managerId) : null
      const source = manager ? windows.get(manager.id) : null
      if (!manager || !source) continue
      links.push(createBindingLink(source, windowState, manager.color, t('canvas.window.tail'), `${source.id}:${windowState.id}`))
    }

    if (windowState.type === 'terminal') {
      const grouped = terminalBindingGroups(windowState)
      for (const group of grouped) {
        const manager = fileManagers.get(group.managerId)
        const source = manager ? windows.get(manager.id) : null
        if (!manager || !source) continue
        links.push(createBindingLink(source, windowState, manager.color, group.label, `${source.id}:${windowState.id}:${group.managerId}`))
      }
    }
  }

  return links
})

const bindingLayerBounds = computed(() => {
  const links = bindingLinks.value
  if (links.length === 0) return { left: 0, top: 0, width: 1, height: 1 }
  const xs = links.flatMap(link => [link.startX, link.endX])
  const ys = links.flatMap(link => [link.startY, link.endY])
  const left = Math.min(...xs) - 80
  const top = Math.min(...ys) - 50
  const right = Math.max(...xs) + 80
  const bottom = Math.max(...ys) + 50
  return {
    left,
    top,
    width: Math.max(1, right - left),
    height: Math.max(1, bottom - top)
  }
})

const bindingLayerStyle = computed(() => {
  const bounds = bindingLayerBounds.value
  return {
    left: `${bounds.left}px`,
    top: `${bounds.top}px`,
    width: `${bounds.width}px`,
    height: `${bounds.height}px`
  }
})

async function initializeCanvasBoard() {
  if (!mounted || hydrated || !systemInfo.value) return
  configureClientPreferencesScope(createWorkspaceScope(systemInfo.value))
  await hydrate()
  if (!mounted) return
  void loadLauncherBridge()
  void heartbeatClientCache().catch(() => undefined)
  heartbeatTimer = window.setInterval(() => {
    void heartbeatClientCache().catch(() => undefined)
  }, 5 * 60 * 1000)
}

let pointerActive = false
let lastSavedSignature = ''

function handleGlobalPointerDown() {
  pointerActive = true
}

function handleGlobalPointerUp() {
  pointerActive = false
}

onMounted(() => {
  mounted = true
  window.addEventListener('pointerdown', handleGlobalPointerDown, true)
  window.addEventListener('pointerup', handleGlobalPointerUp, true)
  window.addEventListener('pointercancel', handleGlobalPointerUp, true)
  void initializeCanvasBoard()
})

watch(
  () => systemInfo.value?.workspace_root,
  () => {
    void initializeCanvasBoard()
  }
)

onBeforeUnmount(() => {
  mounted = false
  window.removeEventListener('pointerdown', handleGlobalPointerDown, true)
  window.removeEventListener('pointerup', handleGlobalPointerUp, true)
  window.removeEventListener('pointercancel', handleGlobalPointerUp, true)
  void persistBoardState()
  if (heartbeatTimer) window.clearInterval(heartbeatTimer)
})

watch(
  boardState,
  () => {
    if (!hydrated) return
    markDirty()
  },
  { deep: true }
)

async function hydrate() {
  const localBoards = readLocalBoards()
  if (localBoards) boardState.value = localBoards
  defaultTailLines.value = getClientPreferences().logs?.tailLines ?? 20

  try {
    const cache = await loadClientCache()
    if (!mounted) return
    boardState.value = normalizeBoardState(cache.boards)
    setClientPreferencesState(cache.preferences)
    defaultTailLines.value = getClientPreferences().logs?.tailLines ?? 20
    lastSavedSignature = boardPersistenceSignature(boardState.value)
    saveLocalBoards()
    saveStatus.value = 'saved'
  } catch {
    if (mounted) boardState.value = normalizeBoardState(boardState.value)
  } finally {
    if (mounted) {
      hydrated = true
      refreshFavorites()
      if (props.openRequest && props.openRequest.id !== handledOpenRequestId) {
        applyOpenRequest(props.openRequest)
      }
    }
  }
}

function refreshFavorites() {
  const saved = getClientPreferences().workspace?.favoritePaths
  favoritePaths.value = Array.isArray(saved) ? [...saved] : []
}

function openFileManagerWindowAt(path: string) {
  const board = activeBoard.value
  if (!board || !path) return
  const existing = board.windows.find(
    win => win.type === 'file-manager' && String(win.payload?.path ?? '') === path
  )
  if (existing) {
    existing.minimized = false
    activateWindow(existing.id)
    return
  }
  createWindow('file-manager')
  const created = board.windows[board.windows.length - 1]
  if (created && created.type === 'file-manager') {
    updateFileManagerPath(created.id, path)
  }
}

function handleOpenFavoriteWindow(command: string | number | boolean) {
  const path = String(command ?? '').trim()
  if (path) openFileManagerWindowAt(path)
}

function applyOpenRequest(request: CanvasOpenRequest) {
  const board = activeBoard.value
  if (!board || !request.path) return
  handledOpenRequestId = request.id
  if (request.kind === 'file-manager') {
    openFileManagerWindowAt(request.path)
    return
  }
  const existing = board.windows.find(
    win => win.type === 'preview' && String(win.payload?.path ?? '') === request.path
  )
  if (existing) {
    existing.minimized = false
    activateWindow(existing.id)
    return
  }
  createWindow('preview')
  const created = board.windows[board.windows.length - 1]
  if (created && created.type === 'preview') {
    created.title = request.path.split(/[\\/]/).pop() || t('canvas.window.preview')
    created.payload = {
      ...(created.payload ?? {}),
      path: request.path,
      ...(request.previewType ? { previewType: request.previewType } : {}),
      ...(request.format ? { format: request.format } : {})
    }
    board.updatedAt = new Date().toISOString()
  }
}

watch(
  () => props.openRequest?.id,
  () => {
    refreshFavorites()
    if (hydrated && props.openRequest && props.openRequest.id !== handledOpenRequestId) {
      applyOpenRequest(props.openRequest)
    }
  }
)

function createBoard() {
  const now = new Date().toISOString()
  const index = boardState.value.boards.length + 1
  const board: CanvasBoard = {
    id: `board_${newIdToken()}`,
    name: `${t('canvas.board')} ${index}`,
    createdAt: now,
    updatedAt: now,
    viewport: { ...DEFAULT_CANVAS_VIEWPORT },
    windows: []
  }
  boardState.value.boards.push(board)
  boardState.value.activeBoardId = board.id
  activeWindowId.value = null
}

function activateBoard(boardId: string) {
  boardState.value.activeBoardId = boardId
  if (hydrated) {
    void saveClientPreferencesPatch({ version: 1, canvas: { lastBoardId: boardId } }).catch(() => undefined)
  }
  activeWindowId.value = null
  terminalLayoutVersion.value += 1
}

async function renameActiveBoard() {
  const board = activeBoard.value
  if (!board) return
  try {
    const result = await ElMessageBox.prompt(t('canvas.boardName'), t('canvas.renameBoard'), {
      inputValue: board.name,
      confirmButtonText: t('common.confirm'),
      cancelButtonText: t('common.cancel')
    })
    const name = result.value.trim()
    if (!name) return
    board.name = name
    board.updatedAt = new Date().toISOString()
  } catch {
    // User cancelled.
  }
}

async function deleteActiveBoard() {
  const board = activeBoard.value
  if (!board || boardState.value.boards.length <= 1) return
  try {
    await ElMessageBox.confirm(t('canvas.deleteBoardConfirm', { name: board.name }), t('prompt.confirmDelete'), {
      type: 'warning',
      confirmButtonText: t('common.confirm'),
      cancelButtonText: t('common.cancel')
    })
  } catch {
    return
  }
  for (const windowState of board.windows) {
    if (windowState.type === 'preview' && !await confirmPreviewDiscard(board.id, windowState.id)) return
  }
  visitedBoards.delete(board.id)
  boardState.value.boards = boardState.value.boards.filter(item => item.id !== board.id)
  boardState.value.activeBoardId = boardState.value.boards[0]?.id ?? null
  activeWindowId.value = null
}

function createWindow(rawType: string) {
  const type = normalizeWindowType(rawType)
  const board = activeBoard.value
  const surface = surfaceRef.value
  if (!type || !board || !surface) return
  const rect = surface.getBoundingClientRect()
  const width = type === 'terminal' ? 680 : type === 'queue' ? 720 : type === 'file-manager' ? 620 : 520
  const height = type === 'terminal' ? 630 : type === 'queue' ? 690 : type === 'file-manager' ? 645 : 510
  const x = (rect.width / 2 - board.viewport.x) / board.viewport.zoom - width / 2
  const y = (rect.height / 2 - board.viewport.y) / board.viewport.zoom - height / 2
  const payload = defaultPayload(type, board)
  const windowState: CanvasWindowState = {
    id: `window_${newIdToken()}`,
    type,
    title: initialWindowTitle(type, payload),
    x,
    y,
    width,
    height,
    zIndex: nextZIndex(board),
    payload
  }
  board.windows.push(windowState)
  board.updatedAt = new Date().toISOString()
  activeWindowId.value = windowState.id
  terminalLayoutVersion.value += 1
}

function handleCreateWindowCommand(command: string | number | boolean) {
  createWindow(String(command))
}

function registerPreviewProvider(provider: FilePreviewProvider, ownerId = provider.id) {
  previewProviderRegistrations.value = {
    ...previewProviderRegistrations.value,
    [provider.id]: {
      ...(previewProviderRegistrations.value[provider.id] ?? {}),
      [ownerId]: provider
    }
  }
  syncPreviewProviders()
}

function unregisterPreviewProvider(providerId: string, ownerId = providerId) {
  const registrations = { ...previewProviderRegistrations.value }
  const owners = { ...(registrations[providerId] ?? {}) }
  delete owners[ownerId]
  if (Object.keys(owners).length > 0) {
    registrations[providerId] = owners
  } else {
    delete registrations[providerId]
  }
  previewProviderRegistrations.value = registrations
  syncPreviewProviders()
}

function syncPreviewProviders() {
  previewProviders.value = Object.values(previewProviderRegistrations.value)
    .map(registrations => {
      const providers = Object.values(registrations)
      return providers[providers.length - 1]
    })
    .filter((provider): provider is FilePreviewProvider => Boolean(provider))
    .sort((left, right) => (right.priority ?? 0) - (left.priority ?? 0))
}

function activateWindow(windowId: string) {
  const board = activeBoard.value
  const target = board?.windows.find(item => item.id === windowId)
  if (!board || !target) return
  activeWindowId.value = windowId
  const alreadyOnTop = board.windows.every(item => item.id === target.id || item.zIndex < target.zIndex)
  if (alreadyOnTop) return
  target.zIndex = nextZIndex(board)
}

function moveWindow(windowId: string, x: number, y: number) {
  const nextX = Math.round(x)
  const nextY = Math.round(y)
  const current = activeBoard.value?.windows.find(item => item.id === windowId)
  if (!current || (current.x === nextX && current.y === nextY)) return
  updateWindow(windowId, windowState => {
    windowState.x = nextX
    windowState.y = nextY
  })
}

function resizeWindow(windowId: string, width: number, height: number) {
  const nextW = Math.round(width)
  const nextH = Math.round(height)
  const current = activeBoard.value?.windows.find(item => item.id === windowId)
  if (!current || (current.width === nextW && current.height === nextH)) return
  updateWindow(windowId, windowState => {
    windowState.width = nextW
    windowState.height = nextH
  })
  terminalLayoutVersion.value += 1
}

async function closeWindow(windowId: string) {
  const board = activeBoard.value
  if (!board || !await confirmPreviewDiscard(board.id, windowId)) return
  delete previewEditingPaths.value[windowId]
  board.windows = board.windows.filter(item => item.id !== windowId)
  if (activeWindowId.value === windowId) activeWindowId.value = null
}

function toggleMinimize(windowId: string) {
  updateWindow(windowId, windowState => {
    windowState.minimized = !windowState.minimized
  })
  terminalLayoutVersion.value += 1
}

function updateTailPath(windowId: string, path: string) {
  const current = activeBoard.value?.windows.find(item => item.id === windowId)
  const nextTitle = path ? path.split(/[\\/]/).pop() || t('canvas.window.tail') : t('canvas.window.tail')
  if (current && current.payload?.path === path && current.title === nextTitle) return
  updateWindow(windowId, windowState => {
    windowState.payload = { ...(windowState.payload ?? {}), path }
    windowState.title = nextTitle
  })
}

function updateFileManagerPath(windowId: string, path: string, boardId = activeBoard.value?.id) {
  const current = boardState.value.boards.find(board => board.id === boardId)?.windows.find(item => item.id === windowId)
  const nextTitle = fileManagerDirectoryName(path) || t('canvas.window.fileManager')
  if (current && current.payload?.path === path && current.title === nextTitle) return
  updateWindow(windowId, windowState => {
    windowState.payload = { ...(windowState.payload ?? {}), path }
    windowState.title = nextTitle
  }, boardId)
}

function fileManagerRefreshToken(windowId: string) {
  return fileManagerRefreshTokens.value[windowId] ?? 0
}

function refreshFileManagersForDirectories(paths: string[], boardId = activeBoard.value?.id) {
  const changed = new Set(paths.map(normalizePath).filter(Boolean))
  if (changed.size === 0) return
  const next = { ...fileManagerRefreshTokens.value }
  const board = boardState.value.boards.find(item => item.id === boardId)
  for (const windowState of board?.windows ?? []) {
    if (windowState.type !== 'file-manager') continue
    if (!changed.has(normalizePath(fileManagerPath(windowState)))) continue
    next[windowState.id] = (next[windowState.id] ?? 0) + 1
  }
  fileManagerRefreshTokens.value = next
}

function refreshFileManagerFromTerminal(managerId: string | null, path: string, boardId: string) {
  if (!managerId) {
    refreshFileManagersForDirectories([path], boardId)
    return
  }
  updateFileManagerPath(managerId, path, boardId)
  fileManagerRefreshTokens.value = {
    ...fileManagerRefreshTokens.value,
    [managerId]: (fileManagerRefreshTokens.value[managerId] ?? 0) + 1
  }
}

async function loadLauncherBridge() {
  launcherBridgeCapabilities.value = await loadLauncherBridgeCapabilities()
}

// Watch for sync events from App.vue (centralized handling)
watch(
  () => syncEvents.value,
  (events) => {
    if (!events || events.length === 0) return
    handleLauncherSyncEvents(events)
  }
)

function handleLauncherSyncEvents(events: LauncherBridgeSyncEvent[]) {
  const directories = new Set<string>()

  for (const event of events) {
    // Skip error events (already handled by App.vue)
    if (event.status !== 'done') continue

    const directory = parentDirectoryPath(event.remote_path)
    if (directory) directories.add(directory)
  }

  if (directories.size > 0) refreshFileManagersForDirectories(Array.from(directories))
  // Note: success/error messages are handled by App.vue
}

function updatePreviewPath(windowId: string, path: string, metadata?: { previewType?: PreviewType | null; format?: string | null }, boardId = activeBoard.value?.id) {
  updateWindow(windowId, windowState => {
    const previousPath = typeof windowState.payload?.path === 'string' ? windowState.payload.path : ''
    windowState.payload = {
      ...(windowState.payload ?? {}),
      path,
      previewType: metadata ? (metadata.previewType ?? null) : (previousPath === path ? windowState.payload?.previewType : null),
      format: metadata ? (metadata.format ?? null) : (previousPath === path ? windowState.payload?.format : null)
    }
    windowState.title = path ? path.split(/[\\/]/).pop() || t('canvas.window.preview') : t('canvas.window.preview')
  }, boardId)
}

function previewPath(windowState: CanvasWindowState) {
  const path = windowState.payload?.path
  return typeof path === 'string' ? path : ''
}

function previewType(windowState: CanvasWindowState): PreviewType | null {
  const value = windowState.payload?.previewType
  return value === 'text' || value === 'structure' || value === 'file' || value === 'directory' ? value : null
}

function previewFormat(windowState: CanvasWindowState) {
  const value = windowState.payload?.format
  return typeof value === 'string' ? value : null
}

function updatePluginPayload(windowId: string, payload: Record<string, unknown>) {
  updateWindow(windowId, windowState => {
    windowState.payload = { ...(windowState.payload ?? {}), ...payload }
  })
}

function updateWindowTitle(windowId: string, title: string) {
  updateWindow(windowId, windowState => {
    windowState.title = title || windowTitle(windowState.type)
  })
}

function pluginPayloadString(windowState: CanvasWindowState, key: string) {
  const value = windowState.payload?.[key]
  return typeof value === 'string' ? value : null
}

function fileManagerPath(windowState: CanvasWindowState) {
  const path = windowState.payload?.path
  if (typeof path === 'string') return workspacePathOrRoot(path, systemInfo.value?.workspace_root, systemInfo.value?.allow_outside_root)
  return systemInfo.value?.workspace_root ?? ''
}

function fileManagerDirectoryName(path: string) {
  const normalized = path.trim().replace(/[\\/]+$/, '')
  if (!normalized) return ''
  const parts = normalized.split(/[\\/]/).filter(Boolean)
  return parts[parts.length - 1] || normalized
}

function fileManagerDisplayLabel(windowState: CanvasWindowState, index: number) {
  const number = fileManagerNumber(windowState, index)
  return `${t('canvas.window.fileManager')} ${number}`
}

function fileManagerNumber(windowState: CanvasWindowState, fallbackIndex = 0) {
  const value = windowState.payload?.bindingNumber
  return typeof value === 'number' && Number.isFinite(value) && value > 0 ? value : fallbackIndex + 1
}

function fileManagerColor(windowState: CanvasWindowState, fallbackIndex = 0) {
  const value = windowState.payload?.bindingColor
  if (typeof value === 'string' && value) return value
  return BINDING_COLORS[fallbackIndex % BINDING_COLORS.length]
}

function nextFileManagerNumber(board: CanvasBoard) {
  const numbers = board.windows
    .filter(windowState => windowState.type === 'file-manager')
    .map(windowState => {
      const value = windowState.payload?.bindingNumber
      return typeof value === 'number' && Number.isFinite(value) ? value : 0
    })
  return Math.max(0, ...numbers) + 1
}

const previewEditingPaths = ref<Record<string, string>>({})

function openFileFromManager(sourceWindow: CanvasWindowState, item: FileItem, editText = false) {
  const created = createWindowNear('preview', sourceWindow)
  if (created) {
    setPreviewWindowPayload(created, item)
    if (editText) previewEditingPaths.value[created.id] = item.path
    created.title = item.name || t('canvas.window.preview')
  }
}

function setPreviewWindowPayload(windowState: CanvasWindowState, item: FileItem) {
  windowState.payload = {
    ...(windowState.payload ?? {}),
    path: item.path,
    previewType: item.preview_type,
    format: item.format ?? null
  }
}

function updateFileManagerSelection(windowId: string, items: FileItem[], primary: FileItem | null) {
  const selectedTailFile = primary && isTailCandidate(primary)
    ? primary
    : items.find(isTailCandidate)
  updateWindow(windowId, windowState => {
    windowState.payload = {
      ...(windowState.payload ?? {}),
      selectedPaths: items.map(item => item.path),
      selectedLogPath: selectedTailFile?.path ?? null
    }
  })

  if (!selectedTailFile) return
  for (const windowState of activeBoard.value?.windows ?? []) {
    if (windowState.type === 'tail' && boundFileManagerId(windowState) === windowId) {
      updateTailPath(windowState.id, selectedTailFile.path)
    }
  }
}

function createWindowNear(type: CanvasWindowType, sourceWindow: CanvasWindowState) {
  const board = activeBoard.value
  if (!board) return null
  const payload = defaultPayload(type, board)
  const windowState: CanvasWindowState = {
    id: `window_${newIdToken()}`,
    type,
    title: initialWindowTitle(type, payload),
    x: sourceWindow.x + 34,
    y: sourceWindow.y + 34,
    width: type === 'tail' ? 520 : 560,
    height: type === 'tail' ? 510 : 540,
    zIndex: nextZIndex(board),
    payload
  }
  board.windows.push(windowState)
  board.updatedAt = new Date().toISOString()
  activeWindowId.value = windowState.id
  return windowState
}

function updateTailLines(windowId: string, lines: number) {
  updateWindow(windowId, windowState => {
    windowState.payload = { ...(windowState.payload ?? {}), lines }
  })
  defaultTailLines.value = lines
  if (hydrated) {
    void saveClientPreferencesPatch({ version: 1, logs: { tailLines: lines } }).catch(() => undefined)
  }
}

function boundFileManagerId(windowState: CanvasWindowState) {
  const value = windowState.payload?.boundFileManagerId
  return typeof value === 'string' && value ? value : null
}

function setWindowBinding(windowId: string, managerId: string) {
  const safeManagerId = managerId || null
  updateWindow(windowId, windowState => {
    windowState.payload = {
      ...(windowState.payload ?? {}),
      boundFileManagerId: safeManagerId
    }
  })
  if (!safeManagerId) return
  const windowState = activeBoard.value?.windows.find(item => item.id === windowId)
  if (windowState?.type !== 'tail') return
  const manager = activeBoard.value?.windows.find(item => item.id === safeManagerId)
  const selectedLogPath = manager?.payload?.selectedLogPath
  if (typeof selectedLogPath === 'string' && selectedLogPath) updateTailPath(windowId, selectedLogPath)
}

function handleTailBindingChange(windowId: string, value: unknown) {
  setWindowBinding(windowId, typeof value === 'string' ? value : '')
}

function tailBindingHint(windowState: CanvasWindowState) {
  const managerId = boundFileManagerId(windowState)
  if (!managerId) return t('canvas.binding.tailUnbound')
  const manager = fileManagerTargets.value.find(item => item.id === managerId)
  if (!manager) return t('canvas.binding.missing')
  return manager.path || t('canvas.binding.noPath')
}

function updateTerminalBindingSummary(windowId: string, summary: CanvasTerminalTabBinding[], boardId: string) {
  updateWindow(windowId, windowState => {
    windowState.payload = {
      ...(windowState.payload ?? {}),
      tabBindings: summary
    }
  }, boardId)
}

function terminalBindingSummary(windowState: CanvasWindowState): CanvasTerminalTabBinding[] {
  const raw = windowState.payload?.tabBindings
  if (!Array.isArray(raw)) return []
  return raw.flatMap(item => {
    if (!item || typeof item !== 'object') return []
    const value = item as Partial<CanvasTerminalTabBinding>
    if (typeof value.tabId !== 'string') return []
    return [{
      tabId: value.tabId,
      title: typeof value.title === 'string' ? value.title : t('canvas.window.terminal'),
      cwd: typeof value.cwd === 'string' ? value.cwd : '',
      syncMode: value.syncMode === 'follow' || value.syncMode === 'bidirectional' ? value.syncMode : 'off',
      boundFileManagerId: typeof value.boundFileManagerId === 'string' ? value.boundFileManagerId : null,
      active: value.active === true
    }]
  })
}

function terminalBindingGroups(windowState: CanvasWindowState) {
  const groups = new Map<string, CanvasTerminalTabBinding[]>()
  for (const tab of terminalBindingSummary(windowState)) {
    if (!tab.boundFileManagerId) continue
    groups.set(tab.boundFileManagerId, [...(groups.get(tab.boundFileManagerId) ?? []), tab])
  }
  return Array.from(groups.entries()).map(([managerId, tabs]) => ({
    managerId,
    label: tabs.length === 1
      ? tabs[0].title
      : t('canvas.binding.terminalTabs', { count: tabs.length })
  }))
}

function windowBindingLabel(windowState: CanvasWindowState) {
  if (windowState.type === 'tail') {
    const manager = fileManagerTargets.value.find(item => item.id === boundFileManagerId(windowState))
    return manager ? manager.title : ''
  }
  if (windowState.type === 'terminal') {
    const boundTabs = terminalBindingSummary(windowState).filter(tab => tab.boundFileManagerId)
    if (boundTabs.length === 0) return ''
    return boundTabs.length === 1
      ? boundTabs[0].title
      : t('canvas.binding.terminalTabs', { count: boundTabs.length })
  }
  if (windowState.type === 'file-manager') {
    const linkedCount = bindingLinks.value.filter(link => link.id.startsWith(`${windowState.id}:`)).length
    return linkedCount > 0 ? t('canvas.binding.linkedCount', { count: linkedCount }) : ''
  }
  return ''
}

function windowBindingColor(windowState: CanvasWindowState) {
  if (windowState.type === 'file-manager') {
    return fileManagerTargets.value.find(item => item.id === windowState.id)?.color
  }
  const managerId = boundFileManagerId(windowState) ?? terminalBindingSummary(windowState).find(tab => tab.boundFileManagerId)?.boundFileManagerId
  return fileManagerTargets.value.find(item => item.id === managerId)?.color
}

function windowKindLabel(windowState: CanvasWindowState) {
  if (windowState.type !== 'file-manager') return ''
  const index = fileManagerTargets.value.findIndex(item => item.id === windowState.id)
  return fileManagerDisplayLabel(windowState, index >= 0 ? index : 0)
}

function bindingButtonStyle(windowState: CanvasWindowState) {
  return { '--binding-color': windowBindingColor(windowState) || '#98a2b3' }
}

function createBindingLink(source: CanvasWindowState, target: CanvasWindowState, color: string, label: string, id: string): BindingLink {
  return {
    id,
    startX: source.x + source.width,
    startY: bindingAnchorY(source),
    endX: target.x,
    endY: bindingAnchorY(target),
    color,
    label
  }
}

function bindingAnchorY(windowState: CanvasWindowState) {
  const visibleHeight = windowState.minimized ? CANVAS_WINDOW_MINIMIZED_HEIGHT : windowState.height
  return windowState.y + Math.min(visibleHeight, BINDING_ANCHOR_MAX_HEIGHT) / 2
}

function bindingPoint(value: number, axis: 'x' | 'y') {
  const bounds = bindingLayerBounds.value
  return axis === 'x' ? value - bounds.left : value - bounds.top
}

function bindingPath(link: BindingLink) {
  const x1 = bindingPoint(link.startX, 'x')
  const y1 = bindingPoint(link.startY, 'y')
  const x2 = bindingPoint(link.endX, 'x')
  const y2 = bindingPoint(link.endY, 'y')

  // 计算距离和控制点
  const dx = x2 - x1
  const dy = y2 - y1
  const distance = Math.sqrt(dx * dx + dy * dy)

  // 类似 iPad 台前调度的优雅曲线
  // 使用更大的水平偏移和轻微的垂直弧度
  const horizontalCurve = Math.max(60, Math.min(200, distance * 0.4))
  const verticalOffset = Math.max(20, Math.min(60, Math.abs(dy) * 0.15))

  // 创建平滑的 S 形曲线
  const cp1x = x1 + horizontalCurve
  const cp1y = y1 + (dy > 0 ? verticalOffset : -verticalOffset)
  const cp2x = x2 - horizontalCurve
  const cp2y = y2 - (dy > 0 ? verticalOffset : -verticalOffset)

  return `M ${x1} ${y1} C ${cp1x} ${cp1y}, ${cp2x} ${cp2y}, ${x2} ${y2}`
}

function bindingLabelX(link: BindingLink) {
  return (bindingPoint(link.startX, 'x') + bindingPoint(link.endX, 'x')) / 2
}

function bindingLabelY(link: BindingLink) {
  return (bindingPoint(link.startY, 'y') + bindingPoint(link.endY, 'y')) / 2 - 8
}

function tailPath(windowState: CanvasWindowState) {
  const path = windowState.payload?.path
  return typeof path === 'string' ? path : ''
}

function tailLines(windowState: CanvasWindowState) {
  const lines = windowState.payload?.lines
  if (typeof lines === 'number') return lines
  return defaultTailLines.value
}

function updateWindow(windowId: string, updater: (windowState: CanvasWindowState) => void, boardId = activeBoard.value?.id) {
  const board = boardState.value.boards.find(item => item.id === boardId)
  const windowState = board?.windows.find(item => item.id === windowId)
  if (!board || !windowState) return
  updater(windowState)
  board.updatedAt = new Date().toISOString()
}

function boardPersistenceSignature(state: CanvasBoardState): string {
  return JSON.stringify({
    version: state.version,
    activeBoardId: state.activeBoardId,
    boards: state.boards.map(board => ({
      id: board.id,
      name: board.name,
      viewport: board.viewport,
      windows: board.windows
    }))
  })
}

function markDirty() {
  const signature = boardPersistenceSignature(boardState.value)
  if (signature === (pendingBoardSave?.signature ?? lastSavedSignature)) return
  saveStatus.value = 'dirty'
  schedulePersistBoardState(1200)
}

function schedulePersistBoardState(delayMs: number) {
  if (saveTimer) window.clearTimeout(saveTimer)
  saveTimer = window.setTimeout(() => {
    if (pointerActive) {
      schedulePersistBoardState(500)
      return
    }
    void persistBoardState()
  }, delayMs)
}

async function persistBoardState() {
  if (!hydrated) return
  if (saveTimer) window.clearTimeout(saveTimer)
  saveTimer = undefined
  const signature = boardPersistenceSignature(boardState.value)
  if (signature === (pendingBoardSave?.signature ?? lastSavedSignature)) {
    saveStatus.value = pendingBoardSave ? 'saving' : 'saved'
    return
  }

  const serializedState = JSON.stringify(boardState.value)
  const snapshot = JSON.parse(serializedState) as CanvasBoardState
  saveLocalBoards(serializedState)
  saveStatus.value = 'saving'
  const previousSave = pendingBoardSave
  const promise = previousSave
    ? previousSave.promise.catch(() => undefined).then(() => writeBoardState(snapshot))
    : writeBoardState(snapshot)
  const save = { signature, promise }
  pendingBoardSave = save
  try {
    await promise
    lastSavedSignature = signature
    if (pendingBoardSave === save) {
      saveStatus.value = saveTimer === undefined ? 'saved' : 'dirty'
    }
  } catch (error) {
    if (pendingBoardSave === save) {
      saveStatus.value = saveTimer === undefined ? 'error' : 'dirty'
      if (mounted) ElMessage.error(error instanceof Error ? error.message : t('message.saveFailed'))
    }
  } finally {
    if (pendingBoardSave === save) pendingBoardSave = undefined
  }
}

async function writeBoardState(snapshot: CanvasBoardState) {
  await saveCanvasBoards(snapshot)
  if (snapshot.activeBoardId) {
    await saveClientPreferencesPatch(
      { version: 1, canvas: { lastBoardId: snapshot.activeBoardId } },
      { immediate: true }
    )
  }
}

function saveLocalBoards(serializedState = JSON.stringify(boardState.value)) {
  try {
    window.localStorage.setItem(scopedLocalStorageKey(LOCAL_BOARDS_KEY), serializedState)
  } catch {
    // Server cache remains the source of truth when local storage is unavailable.
  }
}

function readLocalBoards() {
  try {
    const raw = window.localStorage.getItem(scopedLocalStorageKey(LOCAL_BOARDS_KEY)) ?? window.localStorage.getItem(LOCAL_BOARDS_KEY)
    return raw ? normalizeBoardState(JSON.parse(raw) as CanvasBoardState) : null
  } catch {
    return null
  }
}

function normalizeBoardState(value: CanvasBoardState | null | undefined): CanvasBoardState {
  if (!value || !Array.isArray(value.boards) || value.boards.length === 0) return createDefaultBoardState()
  const boards = value.boards.map((board, index) => ({
    ...board,
    id: board.id || `board_${newIdToken()}`,
    name: board.name || `${t('canvas.board')} ${index + 1}`,
    viewport: {
      x: Number.isFinite(board.viewport?.x) ? board.viewport.x : DEFAULT_CANVAS_VIEWPORT.x,
      y: Number.isFinite(board.viewport?.y) ? board.viewport.y : DEFAULT_CANVAS_VIEWPORT.y,
      zoom: clamp(board.viewport?.zoom ?? 1, 0.25, 2.5)
    },
    windows: Array.isArray(board.windows) ? board.windows.map(normalizeWindowState) : []
  }))
  const normalized: CanvasBoardState = {
    version: 1,
    activeBoardId: boards.some(board => board.id === value.activeBoardId) ? value.activeBoardId : boards[0].id,
    boards
  }
  return sanitizeCanvasBoardStateForWorkspace(normalized, systemInfo.value?.workspace_root ?? '', systemInfo.value?.allow_outside_root)
}

function normalizeWindowState(windowState: CanvasWindowState): CanvasWindowState {
  const type = normalizeWindowType(windowState.type) ?? 'file-manager'
  const payload = windowState.payload ?? defaultPayload(type)
  return {
    ...windowState,
    id: windowState.id || `window_${newIdToken()}`,
    type,
    title: type === 'file-manager' ? initialWindowTitle(type, payload) : (windowState.title || windowTitle(type)),
    x: Number.isFinite(windowState.x) ? windowState.x : 0,
    y: Number.isFinite(windowState.y) ? windowState.y : 0,
    width: Math.max(280, Number.isFinite(windowState.width) ? windowState.width : 520),
    height: Math.max(180, Number.isFinite(windowState.height) ? windowState.height : 340),
    zIndex: Number.isFinite(windowState.zIndex) ? windowState.zIndex : 1,
    payload
  }
}

function normalizeWindowType(type: string): CanvasWindowType | null {
  if (type === 'file-manager' || type === 'queue' || type === 'tail' || type === 'preview' || type === 'terminal' || type === 'plugin') return type
  return null
}

function defaultPayload(type: CanvasWindowType, board?: CanvasBoard) {
  if (type === 'file-manager') {
    const number = board ? nextFileManagerNumber(board) : 1
    return {
      path: systemInfo.value?.workspace_root ?? '',
      bindingNumber: number,
      bindingColor: BINDING_COLORS[(number - 1) % BINDING_COLORS.length]
    }
  }
  if (type === 'tail') return { path: '', lines: getClientPreferences().logs?.tailLines ?? defaultTailLines.value }
  if (type === 'terminal') return { tabBindings: [] }
  return {}
}

function windowTitle(type: CanvasWindowType) {
  const labels: Record<CanvasWindowType, string> = {
    'file-manager': t('canvas.window.fileManager'),
    queue: t('canvas.window.queue'),
    tail: t('canvas.window.tail'),
    preview: t('canvas.window.preview'),
    terminal: t('canvas.window.terminal'),
    plugin: t('canvas.window.plugin')
  }
  return labels[type]
}

function initialWindowTitle(type: CanvasWindowType, payload: Record<string, unknown>) {
  if (type !== 'file-manager') return windowTitle(type)
  const path = payload.path
  return typeof path === 'string' ? (fileManagerDirectoryName(path) || windowTitle(type)) : windowTitle(type)
}

function nextZIndex(board: CanvasBoard) {
  return Math.max(0, ...board.windows.map(item => item.zIndex || 0)) + 1
}

function clamp(value: number, min: number, max: number) {
  return Math.min(max, Math.max(min, value))
}

function normalizePath(path: string) {
  return path.replace(/\\/g, '/').replace(/\/+$/, '')
}
</script>
