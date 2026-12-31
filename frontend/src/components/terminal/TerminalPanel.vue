<template>
  <Teleport to="body" :disabled="!largeOpen">
    <div class="terminal-panel" :class="{ 'is-large': largeOpen, 'has-external-tabbar': Boolean(props.workspaceMode && !largeOpen && props.tabHeaderTarget) }" ref="terminalPanelRef">
      <Teleport :to="props.tabHeaderTarget || 'body'" :disabled="largeOpen || !props.tabHeaderTarget">
      <div
        class="terminal-tabs"
        :class="{
          'is-overflowing': tabsOverflowing,
          'is-session-tabbar': Boolean(props.workspaceMode && !largeOpen && props.tabHeaderTarget)
        }"
      >
      <div
        class="terminal-tab-strip"
        ref="tabsRef"
        role="tablist"
        :aria-label="props.workspaceMode ? t('session.tabsLabel') : t('terminal.title')"
      >
      <div
        v-for="tab in tabs"
        :key="tab.localId"
        class="terminal-tab"
        :class="{
          'is-active': tab.localId === activeTabId,
          'is-connected': tab.connected,
          'is-unlinked': props.workspaceMode && isTabUnlinked(tab.localId),
          'is-file-drop-target': dragHoverTabId === tab.localId
        }"
        role="tab"
        tabindex="0"
        draggable="true"
        :aria-selected="tab.localId === activeTabId"
        :title="tabTooltip(tab)"
        @click="activateTab(tab.localId)"
        @auxclick.middle.prevent="closeTab(tab.localId)"
        @contextmenu.prevent="openTabContextMenu(tab, $event)"
        @keydown.enter.prevent="activateTab(tab.localId)"
        @keydown.space.prevent="activateTab(tab.localId)"
        @dragstart="handleTabDragStart(tab.localId, $event)"
        @dragover="handleTabDragOver(tab.localId, $event)"
        @dragleave="handleTabDragLeave(tab.localId)"
        @drop="handleTabDrop(tab.localId, $event)"
      >
        <input
          v-if="renamingTabId === tab.localId"
          ref="renameInputRef"
          v-model="renameDraft"
          class="terminal-tab-rename-input"
          type="text"
          spellcheck="false"
          @click.stop
          @keydown.stop.enter.prevent="commitTabRename(tab)"
          @keydown.stop.esc.prevent="cancelTabRename"
          @blur="commitTabRename(tab)"
        />
        <button
          v-else-if="tab.attachPauseReason && tab.sessionId"
          class="terminal-tab-label terminal-tab-reconnect"
          type="button"
          :aria-label="t('terminal.retryAttach')"
          :title="t(tab.attachPauseReason === 'transport' ? 'terminal.waitingForReconnect' : 'terminal.attachRetryPaused')"
          @click.stop="retryTabAttach(tab)"
        >{{ tabTitle(tab) }} · {{ t('terminal.retryAttach') }}</button>
        <span
          v-else-if="!tab.attachPauseReason"
          class="terminal-tab-label"
          @dblclick.stop="props.workspaceMode && startTabRename(tab)"
        >{{ tabTitle(tab) }}</span>
        <span
          v-if="props.workspaceMode && isTabUnlinked(tab.localId)"
          class="terminal-tab-unlinked-badge"
          :title="t('filePane.unlinkedLabel')"
        >
          <el-icon><Unlock /></el-icon>
        </span>
        <span
          v-if="boundFileManagerLabel(tab)"
          class="terminal-tab-binding-label"
          :style="{ '--binding-color': boundFileManagerColor(tab) }"
        >
          {{ boundFileManagerLabel(tab) }}
        </span>
        <span class="terminal-tab-actions" @click.stop>
          <el-dropdown
            v-if="!props.workspaceMode && fileManagerOptions.length > 0"
            trigger="click"
            placement="bottom"
            @command="handleTabBindCommand(tab, $event)"
          >
            <button
              class="terminal-tab-icon terminal-tab-bind"
              :class="{ 'is-bound': Boolean(tab.boundFileManagerId) }"
              type="button"
              :aria-label="t('terminal.bindFileManager')"
            >
              <el-icon><Link /></el-icon>
            </button>
            <template #dropdown>
              <el-dropdown-menu>
                <el-dropdown-item command="">{{ t('terminal.bindNone') }}</el-dropdown-item>
                <el-dropdown-item
                  v-for="manager in fileManagerOptions"
                  :key="manager.id"
                  :command="manager.id"
                >
                  <span class="terminal-bind-option">
                    <span class="terminal-bind-dot" :style="{ background: manager.color }" />
                    <span>{{ manager.title }}</span>
                  </span>
                </el-dropdown-item>
              </el-dropdown-menu>
            </template>
          </el-dropdown>
          <el-tooltip
            v-if="!props.workspaceMode"
            :content="syncModeLabel(tab.syncMode)"
            placement="top"
            popper-class="chemssh-passive-tooltip"
            :enterable="false"
            :show-after="500"
          >
            <button
              class="terminal-tab-icon terminal-tab-sync"
              :class="`is-${tab.syncMode}`"
              type="button"
              :aria-pressed="tab.syncMode !== 'off'"
              :aria-label="syncModeLabel(tab.syncMode)"
              @click="toggleTabSync(tab)"
            >
              <svg class="terminal-sync-icon" viewBox="0 0 24 24" aria-hidden="true">
                <path class="sync-device sync-device-files" d="M3.5 8.5h4.4l1.2 1.7h3.4v5.9h-9z" />
                <path class="sync-device sync-device-terminal" d="M16 7h4.5v10H16z" />
                <path class="sync-arrow sync-arrow-forward" d="M10.4 10.2h4.3m-1.6-1.7 1.8 1.7-1.8 1.7" />
                <path class="sync-arrow sync-arrow-back" d="M13.6 14.8H9.3m1.6-1.7-1.8 1.7 1.8 1.7" />
                <path class="sync-slash" d="M4.8 19.2 19.2 4.8" />
              </svg>
            </button>
          </el-tooltip>
          <el-tooltip :content="t('terminal.close')" placement="top" popper-class="chemssh-passive-tooltip" :enterable="false" :show-after="500">
            <button
              class="terminal-tab-icon terminal-tab-close"
              type="button"
              :aria-label="t('terminal.close')"
              @click="closeTab(tab.localId)"
            >
              <el-icon><Close /></el-icon>
            </button>
          </el-tooltip>
        </span>
      </div>
      </div>

      <div class="terminal-tab-tools" role="toolbar" :aria-label="t('terminal.tools')">
      <button
        class="terminal-tab-new"
        type="button"
        :aria-label="props.workspaceMode ? t('session.newSession') : t('terminal.newTab')"
        :title="props.workspaceMode ? t('session.newSession') : t('terminal.newTab')"
        @click="createTab()"
      >
        <el-icon><Plus /></el-icon>
      </button>
      <slot v-if="!largeOpen" name="tab-tools-extra" />
      <el-dropdown
        trigger="click"
        placement="bottom-end"
        popper-class="terminal-tools-dropdown"
        @command="handleTerminalToolCommand"
      >
        <button class="terminal-tab-settings" type="button" :aria-label="t('terminal.tools')" :title="t('terminal.tools')">
          <el-icon><MoreFilled /></el-icon>
        </button>
        <template #dropdown>
          <el-dropdown-menu>
            <el-dropdown-item command="search">
              <span class="terminal-tools-option">
                <el-icon><SearchIcon /></el-icon>
                <span>{{ t('terminal.search') }}</span>
              </span>
            </el-dropdown-item>
            <el-dropdown-item command="clear">
              <span class="terminal-tools-option">
                <el-icon><Brush /></el-icon>
                <span>{{ t('terminal.clear') }}</span>
              </span>
            </el-dropdown-item>
          </el-dropdown-menu>
        </template>
      </el-dropdown>
      <el-popover trigger="click" placement="top-end" :width="300" popper-class="terminal-settings-popper" @show="loadStartupDraft">
        <template #reference>
          <button class="terminal-tab-settings" type="button" :aria-label="t('terminal.settings')" :title="t('terminal.settings')">
            <el-icon><Setting /></el-icon>
          </button>
        </template>
        <div class="terminal-settings-panel">
          <div class="terminal-settings-title">{{ t('terminal.settings') }}</div>
          <div class="terminal-settings-submenu" @keydown.stop>
            <span class="terminal-settings-title">{{ t('terminal.startShell') }}</span>
            <el-select v-model="shellChoice" :teleported="false" size="small" :aria-label="t('terminal.startShell')">
              <el-option value="auto" :label="t('terminal.autoShell')" />
              <el-option v-for="name in shellChoices" :key="name" :value="name" :label="name" />
              <el-option value="custom" :label="t('terminal.customShell')" />
            </el-select>
            <el-input v-if="shellChoice === 'custom'" v-model="customShell" size="small"
              :placeholder="t('terminal.shellPath')" :aria-label="t('terminal.shellPath')" />
            <span class="terminal-settings-title">{{ t('terminal.startCommand') }}</span>
            <el-input v-model="startupCommand" type="textarea" :rows="3" :maxlength="4096"
              :aria-label="t('terminal.startCommand')" placeholder="uve activate mliphub" />
            <label class="terminal-settings-toggle">
              <span>{{ t('terminal.applyToTmux') }}</span>
              <el-switch v-model="applyToTmux" size="small" />
            </label>
            <small>{{ t('terminal.startHint') }}</small>
            <el-button size="small" type="primary" :disabled="shellChoice === 'custom' && !customShell.trim()"
              @click="applyStartup">{{ t('terminal.saveStartup') }}</el-button>
          </div>
          <label class="terminal-settings-toggle">
            <span>{{ t('terminal.vimCompatibility') }}</span>
            <el-switch v-model="vimCompatibilityMode" size="small" />
          </label>
          <label class="terminal-settings-toggle">
            <span>{{ t('terminal.autoCopySelection') }}</span>
            <el-switch v-model="autoCopySelection" size="small" />
          </label>
          <label class="terminal-settings-toggle">
            <span>{{ t('terminal.refreshFilesAfterCommand') }}</span>
            <el-switch v-model="refreshFileManagerAfterCommand" size="small" />
          </label>
          <label class="terminal-settings-toggle">
            <span>{{ t('terminal.silentCdMode') }}</span>
            <el-switch v-model="silentCdMode" size="small" />
          </label>
          <div class="terminal-settings-submenu">
            <div class="terminal-font-size-header">
              <span style="font-weight: 700;">{{ t('terminal.fontSize') }}</span>
              <strong>{{ terminalFontSize }}px</strong>
            </div>
            <div class="terminal-font-size-controls">
              <el-slider
                v-model="terminalFontSizeModel"
                class="terminal-font-size-slider"
                :min="TERMINAL_FONT_SIZE_MIN"
                :max="TERMINAL_FONT_SIZE_MAX"
                :step="1"
                :show-tooltip="false"
                size="small"
              />
              <el-input-number
                v-model="terminalFontSizeModel"
                class="terminal-font-size-input"
                :min="TERMINAL_FONT_SIZE_MIN"
                :max="TERMINAL_FONT_SIZE_MAX"
                :step="1"
                controls-position="right"
                size="small"
              />
            </div>
          </div>
        </div>
      </el-popover>
      <span class="terminal-tab-large-wrap">
        <el-tooltip :content="largeOpen ? t('terminal.exitLarge') : t('terminal.openLarge')" placement="top" popper-class="chemssh-passive-tooltip" :enterable="false" :show-after="500">
          <button class="terminal-tab-settings terminal-tab-large" type="button" :aria-label="largeOpen ? t('terminal.exitLarge') : t('terminal.openLarge')" @click="toggleLargeOpen">
            <el-icon><FullScreen /></el-icon>
          </button>
        </el-tooltip>
      </span>
      </div>
      </div>
      </Teleport>

      <div class="terminal-shell" @dragover="handleFileDragOver" @drop="handleFileDrop">
        <div
          v-for="tab in tabs"
          :key="tab.localId"
          :ref="el => setTerminalHost(tab.localId, el)"
          class="terminal-host"
          :class="{ 'is-active': tab.localId === activeTabId }"
        />
        <div v-if="props.workspaceMode && tabs.length === 0" class="terminal-empty-session">
          <button class="terminal-empty-session-btn" type="button" @click="createTab()">
            <el-icon><Plus /></el-icon>
            <span>{{ t('session.newSession') }}</span>
          </button>
        </div>
        <div v-if="activeTab?.awaitingVisibleShellOutput" class="terminal-overlay">{{ t('terminal.starting') }}</div>
        <div v-if="directoryJobIds.length > 0" class="terminal-jobs-badge">
          <span class="terminal-jobs-badge-dot" />
          <span class="terminal-jobs-badge-label">{{ t('terminal.jobsHere') }}</span>
          <span class="terminal-jobs-badge-ids">{{ directoryJobIds.join(' · ') }}</span>
          <el-dropdown
            trigger="click"
            placement="bottom-end"
            popper-class="terminal-jobs-dropdown"
            @command="handleDirectoryJobAction"
          >
            <button class="terminal-jobs-badge-toggle" type="button" :aria-label="t('terminal.jobsActions')">
              <el-icon><ArrowDown /></el-icon>
            </button>
            <template #dropdown>
              <el-dropdown-menu>
                <el-dropdown-item command="hold">{{ queueActionLabels.hold }}</el-dropdown-item>
                <el-dropdown-item command="release">{{ queueActionLabels.release }}</el-dropdown-item>
                <el-dropdown-item command="cancel" class="is-danger">{{ queueActionLabels.cancel }}</el-dropdown-item>
              </el-dropdown-menu>
            </template>
          </el-dropdown>
        </div>
      </div>
      <div v-if="activeTab" class="terminal-cwd-status" role="status">
        <span v-if="activeTab.lastSyncedCwd && !activeTab.pendingCwdSync" class="terminal-cwd-status-command">cd</span>
        <span
          class="terminal-cwd-status-path"
          :title="cwdSyncStatus(activeTab) || activeTab.cwd"
        >{{ terminalPathStatus(activeTab) || cwdSyncStatus(activeTab) || activeTab.cwd }}</span>
      </div>
    </div>
    <!-- 搜索面板独立于终端，可拖动到当前页面（工作台/画板）的任意位置 -->
    <Teleport :to="searchPanelContainer" :disabled="!searchPanelContainer">
      <div
        v-if="searchOpen"
        ref="searchPanelRef"
        class="terminal-search-panel terminal-search-panel-floating"
        :style="searchPanelStyle"
        role="dialog"
        :aria-label="t('terminal.search')"
        @keydown.esc.stop.prevent="closeSearchPanel"
      >
        <div
          class="terminal-search-header"
          @mousedown="handleSearchPanelDragStart"
        >
          <strong>{{ t('terminal.search') }}</strong>
          <button class="terminal-search-close" type="button" :aria-label="t('terminal.searchClose')" @click="closeSearchPanel">
            <el-icon><Close /></el-icon>
          </button>
        </div>
        <div class="terminal-search-body">
          <div class="terminal-search-input-row">
            <el-input
              ref="searchInputRef"
              v-model="searchTerm"
              class="terminal-search-input"
              size="small"
              clearable
              :placeholder="t('terminal.searchPlaceholder')"
              @keydown.enter.prevent="handleSearchEnter"
            />
            <el-checkbox v-model="searchCaseSensitive" size="small">{{ t('terminal.searchCaseSensitive') }}</el-checkbox>
            <el-checkbox v-model="searchRegex" size="small">{{ t('terminal.searchRegex') }}</el-checkbox>
          </div>
          <div class="terminal-search-actions">
            <el-button size="small" @click="findPreviousInTerminal">{{ t('terminal.searchPrevious') }}</el-button>
            <el-button size="small" type="primary" @click="findNextInTerminal">{{ t('terminal.searchNext') }}</el-button>
            <div class="terminal-search-count">
              <el-input-number
                v-if="searchResultCount > 0"
                v-model="searchResultIndexInput"
                class="terminal-search-index-input"
                size="small"
                :min="1"
                :max="searchResultCount"
                :controls="false"
                @change="handleSearchIndexChange"
              />
              <span v-else class="terminal-search-index-display">-</span>
              <span class="terminal-search-divider">/</span>
              <span class="terminal-search-total">{{ searchResultCount }}{{ searchResultCount >= MAX_TERMINAL_SEARCH_MATCHES ? '+' : '' }}</span>
            </div>
          </div>
        </div>
      </div>
    </Teleport>
    <Teleport to="body">
      <div
        v-if="tabContextMenu.visible && tabContextMenu.tabId"
        class="file-context-menu terminal-tab-context-menu"
        :style="{ left: `${tabContextMenu.x}px`, top: `${tabContextMenu.y}px` }"
        role="menu"
        @click.stop
        @contextmenu.prevent
      >
        <button class="context-menu-item" type="button" role="menuitem" @click="duplicateContextTab">
          <el-icon><CopyDocument /></el-icon>
          <span>{{ props.workspaceMode ? t('session.duplicateTab') : t('terminal.duplicateTab') }}</span>
          <span />
        </button>
        <button class="context-menu-item" type="button" role="menuitem" @click="renameContextTab">
          <el-icon><EditPen /></el-icon>
          <span>{{ t('terminal.renameTab') }}</span>
          <span />
        </button>
        <button
          v-if="props.workspaceMode"
          class="context-menu-item"
          type="button"
          role="menuitem"
          @click="toggleContextTabLink"
        >
          <el-icon>
            <Link v-if="contextTabUnlinked" />
            <Unlock v-else />
          </el-icon>
          <span>{{ contextTabUnlinked ? t('session.relinkDirectory') : t('session.unlinkDirectory') }}</span>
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
          :disabled="tabs.length === 0"
          @click="closeAllContextTabs"
        >
          <span />
          <span>{{ t('tabMenu.closeAll') }}</span>
          <span />
        </button>
      </div>
    </Teleport>
  </Teleport>
</template>

<script setup lang="ts">
import { MAX_TERMINAL_SEARCH_MATCHES } from '../../utils/terminalSearchMatches'
import { computed, markRaw, nextTick, onBeforeUnmount, onMounted, reactive, ref, watch, type Ref } from 'vue'
import { ArrowDown, Brush, Close, CopyDocument, EditPen, FullScreen, Link, MoreFilled, Plus, Search as SearchIcon, Setting, Unlock } from '@element-plus/icons-vue'
import { ElMessage, ElMessageBox } from 'element-plus'
import { BrowserClipboardProvider, ClipboardAddon, type ClipboardSelectionType } from '@xterm/addon-clipboard'
import { FitAddon } from '@xterm/addon-fit'
import type { WebglAddon } from '@xterm/addon-webgl'
import { Terminal, type IDisposable } from '@xterm/xterm'
import '@xterm/xterm/css/xterm.css'
import {
  closeTerminalSession,
  createTerminalSession,
  terminalWebSocketUrl,
  type TerminalSession
} from '../../api/terminal'
import { formatFileDragTerminalInput, hasChemSSHFileDrag, readChemSSHFileDrag } from '../../api/fileDrag'
import { isPathInsideWorkspace, workspacePathOrRoot } from '../../api/workspaceScope'
import { API_BASE, getLauncherAuthScope } from '../../api/apiBase'
import { getClientId, getLauncherProfileId } from '../../api/clientSession'
import { t } from '../../i18n'
import { apiErrorMessage } from '../../api/apiMessages'
import { backendRecoveryEpoch, isBackendOffline, probeBackendHealth } from '../../api/backendHealth'
import { ensureQueueJobsSnapshot, queueJobsSnapshot, queueSchedulerSnapshot, refreshQueueJobs } from '../../stores/queueJobs'
import { runQueueAction, type QueueJobAction } from '../../api/queue'
import type { CanvasFileManagerBindingTarget, CanvasTerminalTabBinding } from '../../types/canvasBoard'
import { readStartup, saveStartup, shellChoices } from './startup'
import { useTerminalSettings } from '../../composables/useTerminalSettings'
import {
  getAttachFailureAction,
  getTerminalAttachPauseReason,
  takePausedTerminalAttach,
  type TerminalAttachPauseReason
} from './attachFailure'
import { terminalRecovery, terminalRecoveryScope } from './sessionRecovery'
import { buildCdCommand } from '../../utils/shellCommand'
import { useTerminalTransfer } from '../../composables/useTerminalTransfer'
import { useTerminalSearch, type SearchableTab } from '../../composables/useTerminalSearch'
import { afterPaintIdle } from '../../utils/afterPaintIdle'
import { writePreservingTerminalHistory, type TerminalHistoryState } from '../../utils/terminalHistory'

type TerminalMessage =
  | { type: 'ready' }
  | { type: 'output'; data: string }
  | { type: 'cwd'; path: string }
  | { type: 'cwd_sync_result'; request_id: number; path: string | null }
  | { type: 'cwd_sync_cancelled'; request_id: number; cancelled: boolean }
  | { type: 'command_done'; seq: number; path: string }
  | {
      type: 'transfer_request'
      transfer_id: string
      direction: 'upload' | 'download'
      cwd: string
      argv: string[]
      paths?: string[]
      error?: string
    }
  | { type: 'error'; code?: string; message?: string; request_id?: number }
  | { type: 'exit'; code?: number | null }

type TerminalSyncMode = 'off' | 'follow' | 'bidirectional'
type PendingCwdSync = { id: number; path: string; phase: 'queued' | 'cancelling' | 'unconfirmed' }

type SearchMatch = {
  row: number
  col: number
  length: number
}

type TerminalTab = {
  localId: string
  sessionId: string | null
  customTitle: string
  cwd: string
  pendingCwdSync: PendingCwdSync | null
  cwdSyncTimer: number | undefined
  desiredCwd: string | null
  cwdSyncUnsupported: boolean
  lastSyncedCwd: boolean
  syncMode: TerminalSyncMode
  connected: boolean
  interactiveReady: boolean
  awaitingVisibleShellOutput: boolean
  starting: boolean
  exited: boolean
  terminal: Terminal | null
  clipboardAddon: ClipboardAddon | null
  fitAddon: FitAddon | null
  webglAddon: WebglAddon | null
  webglUnavailable: boolean
  historyState: TerminalHistoryState
  searchMatches: SearchMatch[]
  searchCurrentIndex: number
  socket: WebSocket | null
  inputDisposable: IDisposable | null
  selectionDisposable: IDisposable | null
  renderDisposable: IDisposable | null
  scrollDisposable: IDisposable | null
  bufferChangeDisposable: IDisposable | null
  altScreenWheelCleanup: (() => void) | null
  middleClickCleanup: (() => void) | null
  latestSelection: string
  lastAutoCopiedSelection: string
  preservingMiddleClickSelection: boolean
  suppressAutoCopySelection: boolean
  resizeObserver: ResizeObserver | null
  fitFrame: number
  autoCopyFrame: number
  searchHighlightFrame: number
  searchHighlightTimer: number
  boundFileManagerId: string | null
  lastRecoveryStartedAt: number
  attachRetryCount: number
  attachPauseReason: TerminalAttachPauseReason | null
  // Bumped every time the tab is intentionally torn down (disposeTab / closeTab).
  // The WebSocket handlers compare against the generation they captured at open
  // time to tell an unexpected drop (server restart, network blip) apart from a
  // user-initiated close, so the tab can self-heal instead of staying wedged on
  // a stale session id.
  disposalGen: number
  // True while a recovery attempt is in flight; prevents duplicate recovery from
  // the same broken socket's error and close events.
  recovering: boolean
}

const SYSTEM_CLIPBOARD_SELECTION = 'c' as ClipboardSelectionType
const TERMINAL_READY_PROTOCOL = 'chemssh-terminal-ready'
const TERMINAL_RECOVERY_MIN_INTERVAL_MS = 5000
const TERMINAL_ATTACH_RETRY_MS = 350
const TERMINAL_ATTACH_RETRY_LIMIT = 5
const CWD_SYNC_TIMEOUT_MS = 30_000
const CWD_CANCEL_TIMEOUT_MS = 5_000
let cwdSyncRequestId = 0

const props = defineProps<{
  initialCwd?: string | null
  workspaceRoot?: string | null
  allowOutsideRoot?: boolean
  currentFileManagerPath?: string | null
  fileManagers?: CanvasFileManagerBindingTarget[]
  initialBindings?: CanvasTerminalTabBinding[]
  layoutVersion?: number
  panelVisible?: boolean
  recoveryPanelId?: string
  transferUploadHandler?: (path: string, files: File[]) => Promise<void>
  deferInit?: boolean
  workspaceMode?: boolean
  workspaceFollowPath?: (tabId: string) => string | null
  tabHeaderTarget?: HTMLElement | null
  sessionTabMeta?: (tabId: string) => { unlinked?: boolean; filePath?: string } | null
}>()

const emit = defineEmits<{
  'cwd-change': [path: string]
  'bound-cwd-change': [managerId: string, path: string]
  'refresh-file-manager': [managerId: string | null, path: string]
  'binding-summary-change': [summary: CanvasTerminalTabBinding[]]
  'tab-cwd-change': [tabId: string, path: string]
  'tab-command-done': [tabId: string, path: string]
  'active-tab-change': [tabId: string | null, cwd: string]
  'tab-file-drop': [tabId: string, event: DragEvent]
  'toggle-tab-link': [tabId: string]
}>()

const tabs = ref<TerminalTab[]>([])
const activeTabId = ref<string | null>(null)
const tabsRef = ref<HTMLElement | null>(null)
const tabsOverflowing = ref(false)
const terminalPanelRef = ref<HTMLElement | null>(null)
const renamingTabId = ref<string | null>(null)
const renameDraft = ref('')
const renameInputRef = ref<HTMLInputElement[] | HTMLInputElement | null>(null)
const dragHoverTabId = ref<string | null>(null)
let dragHoverTimer: number | undefined
const tabContextMenu = ref<{ visible: boolean; x: number; y: number; tabId: string | null }>({
  visible: false,
  x: 0,
  y: 0,
  tabId: null
})

const {
  TERMINAL_FONT_SIZE_MIN,
  TERMINAL_FONT_SIZE_MAX,
  terminalFontSize,
  vimCompatibilityMode,
  autoCopySelection,
  refreshFileManagerAfterCommand,
  silentCdMode,
  setTerminalFontSize,
  storeTerminalFontSize,
  storeVimCompatibilityMode
} = useTerminalSettings()

const shellChoice = ref('auto')
const customShell = ref('')
const startupCommand = ref('')
const applyToTmux = ref(false)

function loadStartupDraft() {
  const { shell, startup_command, apply_to_tmux } = readStartup(props.workspaceRoot)
  shellChoice.value = !shell ? 'auto' : shellChoices.includes(shell) ? shell : 'custom'
  customShell.value = shellChoice.value === 'custom' ? shell! : ''
  startupCommand.value = startup_command ?? ''
  applyToTmux.value = apply_to_tmux === true
}

async function applyStartup() {
  const choice = shellChoice.value
  const shell = choice === 'auto' ? '' : choice === 'custom' ? customShell.value.trim() : choice
  try {
    await saveStartup(props.workspaceRoot, shell, startupCommand.value, applyToTmux.value)
    ElMessage.success(t('message.saved'))
  } catch {
    ElMessage.error(t('terminal.startSaveFailed'))
  }
}

const largeOpen = ref(false)
const searchInputRef = ref<{ focus: () => void } | null>(null)
const searchPanelRef = ref<HTMLElement | null>(null)
const searchPanelPosition = ref<{ x: number; y: number } | null>(null)
const searchPanelDragging = ref(false)
const searchPanelContainer = ref<string | null>(null)
const terminalFontSizeModel = computed({
  get: () => terminalFontSize.value,
  set: (value: number | undefined) => setTerminalFontSize(value)
})
const searchPanelStyle = computed(() => {
  if (!searchPanelPosition.value) return {}
  return {
    top: `${searchPanelPosition.value.y}px`,
    left: `${searchPanelPosition.value.x}px`,
    right: 'auto',
    transform: 'none'
  }
})
const terminalHosts = new Map<string, HTMLElement>()
const clipboardProvider = new BrowserClipboardProvider()
const textEncoder = new TextEncoder()
let hardwareWebglChecked: boolean | null = null
const QUEUE_SNAPSHOT_REFRESH_MS = 60_000
let queueSnapshotTimer: number | undefined
let tabsResizeObserver: ResizeObserver | null = null
let tabSerial = 0
const TERMINAL_TAB_DRAG_MIME = 'application/x-chemssh-terminal-tab'

const preferredCwd = computed(() => usableWorkspacePath(props.currentFileManagerPath || props.initialCwd || props.workspaceRoot))
const fileManagerOptions = computed(() => props.fileManagers ?? [])
const activeTab = computed(() => tabs.value.find(tab => tab.localId === activeTabId.value) ?? null)
const directoryJobs = computed(() => {
  const cwd = normalizeDirectoryPath(activeTab.value?.cwd ?? '')
  if (!cwd) return []
  return queueJobsSnapshot.value.filter(job => normalizeDirectoryPath(job.workdir ?? '') === cwd)
})
const directoryJobIds = computed(() => directoryJobs.value.map(job => job.job_id))
const queueActionLabels = computed<Record<QueueJobAction, string>>(() => {
  const scheduler = queueSchedulerSnapshot.value.toLowerCase()
  if (scheduler.includes('pbs')) return { hold: 'qhold', release: 'qrls', cancel: 'qdel' }
  return { hold: 'hold', release: 'release', cancel: 'scancel' }
})

async function runDirectoryJobAction(action: QueueJobAction) {
  const targets = directoryJobs.value
  if (targets.length === 0) return
  const label = queueActionLabels.value[action]
  try {
    await ElMessageBox.confirm(
      t('queue.actionConfirm', { action: label, count: targets.length }),
      t('queue.actionConfirmTitle', { action: label }),
      {
        type: action === 'cancel' ? 'warning' : 'info',
        confirmButtonText: t('common.confirm'),
        cancelButtonText: t('common.cancel'),
        modalClass: 'chemssh-terminal-overlay'
      }
    )
  } catch {
    return
  }

  const results = await Promise.allSettled(targets.map(job => runQueueAction(job.job_id, action)))
  const failed = results.filter(result => result.status === 'rejected')
  if (failed.length === 0) {
    ElMessage.success({ message: t('queue.actionRequested', { action: label, count: targets.length }), customClass: 'chemssh-terminal-toast' })
  } else {
    const firstError = failed[0]
    const message = firstError.status === 'rejected' ? apiErrorMessage(firstError.reason, 'queue.actionFailed') : t('queue.actionFailed')
    ElMessage.error({
      message: t('queue.actionPartialFailed', { action: label, failed: failed.length, message }),
      customClass: 'chemssh-terminal-toast'
    })
  }
  await refreshQueueJobs()
}

function handleDirectoryJobAction(command: string | number | object) {
  if (command === 'hold' || command === 'release' || command === 'cancel') {
    void runDirectoryJobAction(command)
  }
}

const {
  searchOpen,
  searchTerm,
  searchCaseSensitive,
  searchRegex,
  searchResultCount,
  searchResultIndexInput,
  performSearch,
  findNextInTerminal,
  findPreviousInTerminal,
  handleSearchIndexChange,
  scheduleSearchHighlightRefresh,
  scheduleSearchHighlightRefreshAfterInteraction,
  scheduleSearchRescan,
  syncSearchWithActiveTab,
  closeSearchPanel,
  clearAllSearchHighlights,
  clearTabSearch,
  updateSearchStatus
} = useTerminalSearch(activeTab as Ref<SearchableTab | null>, tabs as Ref<SearchableTab[]>)

const { handleTransferRequest } = useTerminalTransfer()
let panelDisposed = false
let restoringInitialTabs = false
let bindingsInitialized = false
let recoveryScope: string | null = null

function getRecoveryScope() {
  if (recoveryScope) return recoveryScope
  const panel = props.workspaceMode ? 'workspace' : props.recoveryPanelId
  if (!panel || !props.workspaceRoot) return null
  recoveryScope = terminalRecoveryScope(
    window.location.origin,
    API_BASE,
    getLauncherProfileId(),
    getLauncherAuthScope(),
    getClientId(),
    props.workspaceRoot,
    panel
  )
  return recoveryScope
}

onMounted(async () => {
  window.addEventListener('resize', handleLayoutChange)
  window.addEventListener('chemssh:terminal-fit', handleLayoutChange)
  window.addEventListener('click', closeTabContextMenu)
  window.addEventListener('keydown', handleTabContextKeydown)

  // 查找搜索面板应该传送到的容器
  detectSearchPanelContainer()

  await nextTick()
  await document.fonts?.ready
  if (panelDisposed) return
  if (tabsRef.value && typeof ResizeObserver !== 'undefined') {
    tabsResizeObserver = new ResizeObserver(measureTabsOverflow)
    tabsResizeObserver.observe(tabsRef.value)
  }
  if (!props.deferInit) {
    await ensureInitialTab()
  }
  if (panelDisposed) return
  measureTabsOverflow()
  queueSnapshotTimer = window.setInterval(() => {
    if (isBackendOffline.value || props.panelVisible === false) return
    if (activeTab.value?.cwd) void ensureQueueJobsSnapshot()
  }, QUEUE_SNAPSHOT_REFRESH_MS)
})

onBeforeUnmount(() => {
  panelDisposed = true
  stopSearchPanelDrag()
  clearDragHoverTimer()
  closeTabContextMenu()
  if (queueSnapshotTimer) window.clearInterval(queueSnapshotTimer)
  queueSnapshotTimer = undefined
  window.removeEventListener('resize', handleLayoutChange)
  window.removeEventListener('chemssh:terminal-fit', handleLayoutChange)
  window.removeEventListener('click', closeTabContextMenu)
  window.removeEventListener('keydown', handleTabContextKeydown)
  tabsResizeObserver?.disconnect()
  tabsResizeObserver = null
  // This is a deliberate Vue removal (closing the canvas window/view), not
  // a browser unload. On reload we retain the prior tab's last snapshot.
  if (recoveryScope) terminalRecovery.write(recoveryScope, [])
  for (const tab of [...tabs.value]) {
    void disposeTab(tab, true)
  }
  tabs.value = []
  activeTabId.value = null
})

watch(backendRecoveryEpoch, () => {
  if (panelDisposed) return
  for (const tab of tabs.value) retryTabAttach(tab, true)
})

watch(
  () => props.currentFileManagerPath,
  path => {
    if (props.workspaceMode || !path) return
    for (const tab of tabs.value) {
      if (!tab.boundFileManagerId && isTabFollowingFileManager(tab)) syncTabCwdToPath(tab, path)
    }
  }
)

watch(
  () => fileManagerOptions.value.map(item => `${item.id}\u0000${item.path}`).join('\u0001'),
  () => {
    syncTabsWithBoundFileManagers()
  }
)

watch(preferredCwd, cwd => {
  if (props.deferInit || !cwd || tabs.value.length > 0) return
  void ensureInitialTab(cwd)
})

watch(
  () => props.deferInit,
  deferred => {
    if (!deferred && tabs.value.length === 0) {
      void ensureInitialTab()
    }
  }
)

watch(
  () => props.layoutVersion,
  () => {
    requestActiveTabFit()
  },
  { flush: 'post' }
)

watch(() => props.panelVisible, visible => {
  if (visible) requestActiveTabFit()
  else if (visible === false) {
    largeOpen.value = false
    closeTabContextMenu()
    closeSearchPanel()
  }
})

watch(activeTabId, () => {
  requestActiveTabFit()
  syncSearchWithActiveTab()
  emit('active-tab-change', activeTab.value?.localId ?? null, activeTab.value?.cwd ?? '')
  emitTerminalBindingSummary()
})

watch(
  () => activeTab.value?.cwd ?? '',
  cwd => {
    if (cwd) void ensureQueueJobsSnapshot()
  },
  { immediate: true }
)

watch(largeOpen, () => {
  void nextTick(rebindTabsResizeObserver)
  window.setTimeout(handleLayoutChange, 0)
  window.setTimeout(handleLayoutChange, 120)
})

watch(
  () => props.tabHeaderTarget,
  () => {
    void nextTick(() => {
      rebindTabsResizeObserver()
      measureTabsOverflow()
    })
  }
)

watch(
  () => tabs.value.length,
  () => {
    void nextTick(() => measureTabsOverflow())
  }
)

watch(terminalFontSize, size => {
  storeTerminalFontSize(size)
  for (const tab of tabs.value) {
    if (!tab.terminal) continue
    tab.terminal.options.fontSize = size
    void requestTabFit(tab)
  }
})

watch(vimCompatibilityMode, value => {
  storeVimCompatibilityMode(value)
})

function allocateTabId(preferredId?: string) {
  if (preferredId && !tabs.value.some(tab => tab.localId === preferredId)) {
    const match = /^terminal_tab_(\d+)$/.exec(preferredId)
    if (match) tabSerial = Math.max(tabSerial, Number(match[1]))
    return preferredId
  }
  tabSerial += 1
  while (tabs.value.some(tab => tab.localId === `terminal_tab_${tabSerial}`)) {
    tabSerial += 1
  }
  return `terminal_tab_${tabSerial}`
}

function createEmptyTab(cwd?: string, preferredId?: string): TerminalTab {
  return {
    localId: allocateTabId(preferredId),
    sessionId: null,
    customTitle: '',
    cwd: usableWorkspacePath(cwd ?? (props.workspaceMode ? (activeTab.value?.cwd || preferredCwd.value) : preferredCwd.value)),
    pendingCwdSync: null,
    cwdSyncTimer: undefined,
    desiredCwd: null,
    cwdSyncUnsupported: false,
    lastSyncedCwd: false,
    syncMode: props.workspaceMode ? 'bidirectional' : 'off',
    connected: false,
    interactiveReady: false,
    awaitingVisibleShellOutput: false,
    starting: false,
    exited: false,
    terminal: null,
    clipboardAddon: null,
    fitAddon: null,
    webglAddon: null,
    webglUnavailable: false,
    historyState: { altScreen: false },
    searchMatches: [],
    searchCurrentIndex: -1,
    socket: null,
    inputDisposable: null,
    selectionDisposable: null,
    renderDisposable: null,
    scrollDisposable: null,
    bufferChangeDisposable: null,
    altScreenWheelCleanup: null,
    middleClickCleanup: null,
    latestSelection: '',
    lastAutoCopiedSelection: '',
    preservingMiddleClickSelection: false,
    suppressAutoCopySelection: false,
    resizeObserver: null,
    fitFrame: 0,
    autoCopyFrame: 0,
    searchHighlightFrame: 0,
    searchHighlightTimer: 0,
    boundFileManagerId: null,
    lastRecoveryStartedAt: 0,
    attachRetryCount: 0,
    attachPauseReason: null,
    disposalGen: 0,
    recovering: false
  }
}

function normalizeInitialBindings(bindings: CanvasTerminalTabBinding[]) {
  return bindings.flatMap(binding => {
    if (!binding || typeof binding.tabId !== 'string') return []
    const rawCwd = typeof binding.cwd === 'string' ? binding.cwd : ''
    if (rawCwd && !isUsableWorkspacePath(rawCwd)) return []
    const cwd = usableWorkspacePath(rawCwd || props.workspaceRoot)
    if (!cwd) return []
    const syncMode: TerminalSyncMode = binding.syncMode === 'follow' || binding.syncMode === 'bidirectional'
      ? binding.syncMode
      : 'off'
    return [{
      ...binding,
      title: typeof binding.title === 'string' ? binding.title : '',
      cwd,
      syncMode,
      boundFileManagerId: typeof binding.boundFileManagerId === 'string' ? binding.boundFileManagerId : null,
      active: binding.active === true
    }]
  })
}

async function createTab(cwd?: string, binding?: CanvasTerminalTabBinding, resumeSessionId?: string | null) {
  if (panelDisposed) return
  if (!restoringInitialTabs) bindingsInitialized = true
  const tab = reactive(createEmptyTab(cwd, binding?.tabId))
  if (resumeSessionId) tab.sessionId = resumeSessionId
  if (binding) {
    tab.syncMode = binding.syncMode
    tab.boundFileManagerId = binding.boundFileManagerId
    if (typeof binding.customTitle === 'string') tab.customTitle = binding.customTitle.trim()
    if (binding.cwd) tab.cwd = usableWorkspacePath(binding.cwd)
  }
  tabs.value.push(tab)
  activeTabId.value = tab.localId
  emitTerminalBindingSummary()
  await nextTick()
  await initializeTabTerminal(tab)
  await requestTabFit(tab)
  measureTabsOverflow()
  emitTerminalBindingSummary()
}

async function ensureInitialTab(cwd?: string) {
  if (panelDisposed || restoringInitialTabs || tabs.value.length > 0) return
  const scope = getRecoveryScope()
  const savedTabs = scope ? terminalRecovery.read(scope) : []
  const restoredBindings = normalizeInitialBindings(savedTabs.map(tab => tab.binding))
  const initialBindings = restoredBindings.length > 0
    ? restoredBindings
    : normalizeInitialBindings(props.initialBindings ?? [])
  const savedIds = new Map(savedTabs.map(tab => [tab.binding.tabId, tab.sessionId]))
  restoringInitialTabs = true
  try {
    if (initialBindings.length === 0) {
      await createTab(cwd)
      return
    }
    for (const binding of initialBindings) {
      if (panelDisposed) return
      await createTab(binding.cwd || cwd, binding, savedIds.get(binding.tabId))
    }
    const activeBinding = initialBindings.find(binding => binding.active) ?? initialBindings[0]
    activeTabId.value = tabs.value.find(tab => tab.localId === activeBinding.tabId)?.localId ?? tabs.value[0]?.localId ?? null
  } finally {
    restoringInitialTabs = false
    if (!panelDisposed) {
      bindingsInitialized = true
      emitTerminalBindingSummary()
    }
  }
}

function activateTab(tabId: string) {
  activeTabId.value = tabId
  emitTerminalBindingSummary()
  void nextTick(measureTabsOverflow)
}

function isHardwareWebglAvailable(): boolean {
  if (hardwareWebglChecked !== null) return hardwareWebglChecked
  if (typeof document === 'undefined') {
    hardwareWebglChecked = false
    return false
  }
  try {
    const canvas = document.createElement('canvas')
    const gl = canvas.getContext('webgl2') as WebGL2RenderingContext | null
    if (!gl) {
      hardwareWebglChecked = false
      return false
    }
    const debugInfo = gl.getExtension('WEBGL_debug_renderer_info')
    const renderer = String(
      debugInfo ? gl.getParameter(debugInfo.UNMASKED_RENDERER_WEBGL) : gl.getParameter(gl.RENDERER)
    ).toLowerCase()
    const isSoftware =
      renderer.includes('swiftshader') ||
      renderer.includes('microsoft basic render') ||
      renderer.includes('llvmpipe') ||
      renderer.includes('software')
    hardwareWebglChecked = !isSoftware
  } catch {
    hardwareWebglChecked = false
  }
  return hardwareWebglChecked
}

// The default DOM renderer displays the prompt before this optional upgrade.
watch(
  () => activeTab.value?.interactiveReady ? activeTab.value : null,
  (tab, _previous, onCleanup) => {
    if (!tab?.terminal || tab.webglAddon || tab.webglUnavailable) return
    let active = true
    const cancel = afterPaintIdle(() => void attachWebglRenderer(tab, () => active))
    onCleanup(() => {
      active = false
      cancel()
    })
  },
  { flush: 'post' }
)

async function attachWebglRenderer(tab: TerminalTab, scheduled: () => boolean) {
  const terminal = tab.terminal
  if (!terminal || tab.webglAddon || tab.webglUnavailable) return
  const stillActive = () => scheduled() && activeTab.value === tab && tab.interactiveReady && tab.terminal === terminal
  if (!stillActive()) return
  if (!isHardwareWebglAvailable()) {
    tab.webglUnavailable = true
    return
  }
  try {
    const { WebglAddon } = await import('@xterm/addon-webgl')
    if (!stillActive() || tab.webglAddon) return
    const addon = markRaw(new WebglAddon())
    addon.onContextLoss(() => {
      try {
        addon.dispose()
      } catch {
        // ignore context-loss disposal errors
      }
      if (tab.webglAddon === addon) tab.webglAddon = null
    })
    terminal.loadAddon(addon)
    tab.webglAddon = addon
    scheduleTabFit(tab)
  } catch {
    if (stillActive()) tab.webglUnavailable = true
  }
}

// xterm 6 smooth-scrolls its own scrollbar on wheel input, which fights the
// alternate screen (vim, less): turn wheel ticks into cursor keys instead.
function installAltScreenWheel(term: Terminal, host: HTMLElement) {
  let accum = 0
  const handler = (event: WheelEvent) => {
    if (term.buffer.active.type !== 'alternate') return
    if (host.querySelector('.xterm.enable-mouse-events')) return
    event.preventDefault()
    event.stopPropagation()
    const unit = event.deltaMode === 1 ? 1 : event.deltaMode === 2 ? term.rows : 40
    accum += event.deltaY / unit
    const steps = Math.trunc(accum)
    if (steps === 0) return
    accum -= steps
    const app = term.modes.applicationCursorKeysMode
    const key = steps < 0 ? (app ? '\x1bOA' : '\x1b[A') : (app ? '\x1bOB' : '\x1b[B')
    term.input(key.repeat(Math.min(Math.abs(steps), 10)), true)
  }
  host.addEventListener('wheel', handler, { capture: true, passive: false })
  return () => host.removeEventListener('wheel', handler, { capture: true })
}

async function copyTextToClipboard(text: string) {
  if (!text) return
  try {
    await navigator.clipboard.writeText(text)
    return
  } catch {
    // Fall back to legacy execCommand below when async clipboard API is denied.
  }
  const area = document.createElement('textarea')
  area.value = text
  area.style.position = 'fixed'
  area.style.opacity = '0'
  document.body.appendChild(area)
  area.select()
  try {
    document.execCommand('copy')
  } finally {
    area.remove()
  }
}

function handleTerminalClipboardKey(term: Terminal, event: KeyboardEvent): boolean {
  if (event.type !== 'keydown') return true
  if (!(event.ctrlKey || event.metaKey) || !event.shiftKey || event.altKey) return true
  const key = event.key.toLowerCase()
  if (key === 'c' || event.code === 'KeyC') {
    event.preventDefault()
    event.stopPropagation()
    void copyTextToClipboard(term.getSelection() || String(window.getSelection() || ''))
    return false
  }
  if (key === 'v' || event.code === 'KeyV') {
    event.preventDefault()
    event.stopPropagation()
    const clipboard = navigator.clipboard
    if (!clipboard?.readText) {
      ElMessage.warning(t('terminal.clipboardUnavailable'))
      return false
    }
    clipboard.readText().then(text => {
      if (text) term.paste(text)
    }).catch(() => ElMessage.warning(t('terminal.clipboardUnavailable')))
    return false
  }
  return true
}

function clearDragHoverTimer() {
  if (dragHoverTimer) window.clearTimeout(dragHoverTimer)
  dragHoverTimer = undefined
  dragHoverTabId.value = null
}

function handleTabDragStart(tabId: string, event: DragEvent) {
  if (!event.dataTransfer) return
  event.dataTransfer.effectAllowed = 'move'
  event.dataTransfer.setData(TERMINAL_TAB_DRAG_MIME, tabId)
}

function isTabUnlinked(tabId: string) {
  return Boolean(props.sessionTabMeta?.(tabId)?.unlinked)
}

function sessionTabFilePath(tabId: string) {
  return props.sessionTabMeta?.(tabId)?.filePath ?? ''
}

function tabTooltip(tab: TerminalTab) {
  const parts: string[] = []
  const status = terminalPathStatus(tab)
  if (status) parts.push(status)
  if (props.workspaceMode) {
    const filePath = sessionTabFilePath(tab.localId)
    const unlinked = isTabUnlinked(tab.localId)
    if (unlinked) {
      parts.push(`${t('filePane.unlinkedLabel')}`)
      if (tab.cwd) parts.push(`${t('terminal.title')}: ${tab.cwd}`)
      if (filePath && normalizeDirectoryPath(filePath) !== normalizeDirectoryPath(tab.cwd)) {
        parts.push(`${t('session.filesLabel')}: ${filePath}`)
      }
    } else if (tab.cwd || tab.sessionId) {
      parts.push(tab.cwd || tab.sessionId || '')
    }
  } else if (tab.cwd || tab.sessionId) {
    parts.push(tab.cwd || tab.sessionId || '')
  }
  const syncStatus = cwdSyncStatus(tab)
  if (syncStatus && syncStatus !== status) parts.push(syncStatus)
  return parts.filter(Boolean).join('\n')
}

function rebindTabsResizeObserver() {
  tabsResizeObserver?.disconnect()
  tabsResizeObserver = null
  if (tabsRef.value && typeof ResizeObserver !== 'undefined') {
    tabsResizeObserver = new ResizeObserver(measureTabsOverflow)
    tabsResizeObserver.observe(tabsRef.value)
  }
}

function handleTabDragOver(targetTabId: string, event: DragEvent) {
  const types = Array.from(event.dataTransfer?.types ?? [])
  if (types.includes(TERMINAL_TAB_DRAG_MIME)) {
    event.preventDefault()
    if (event.dataTransfer) event.dataTransfer.dropEffect = 'move'
    return
  }
  if (!hasChemSSHFileDrag(event)) return
  if (props.workspaceMode) {
    const targetTab = tabs.value.find(tab => tab.localId === targetTabId)
    const targetPath = sessionTabFilePath(targetTabId) || targetTab?.cwd || ''
    const currentPath = props.currentFileManagerPath ?? ''
    if (!targetPath || normalizeDirectoryPath(targetPath) === normalizeDirectoryPath(currentPath)) return
    event.preventDefault()
    if (event.dataTransfer) event.dataTransfer.dropEffect = 'move'
    dragHoverTabId.value = targetTabId
    return
  }
  event.preventDefault()
  if (event.dataTransfer) event.dataTransfer.dropEffect = 'copy'
  if (dragHoverTabId.value !== targetTabId) {
    clearDragHoverTimer()
    dragHoverTabId.value = targetTabId
    if (targetTabId !== activeTabId.value) {
      dragHoverTimer = window.setTimeout(() => {
        if (dragHoverTabId.value === targetTabId) activateTab(targetTabId)
      }, 350)
    }
  }
}

function handleTabDragLeave(targetTabId: string) {
  if (dragHoverTabId.value === targetTabId) clearDragHoverTimer()
}

function handleTabDrop(targetTabId: string, event: DragEvent) {
  clearDragHoverTimer()
  const sourceTabId = event.dataTransfer?.getData(TERMINAL_TAB_DRAG_MIME)
  if (sourceTabId) {
    if (sourceTabId === targetTabId) return
    event.preventDefault()
    const fromIndex = tabs.value.findIndex(tab => tab.localId === sourceTabId)
    const toIndex = tabs.value.findIndex(tab => tab.localId === targetTabId)
    if (fromIndex < 0 || toIndex < 0) return
    const next = [...tabs.value]
    const [moved] = next.splice(fromIndex, 1)
    next.splice(toIndex, 0, moved)
    tabs.value = next
    emitTerminalBindingSummary()
    void nextTick(() => {
      measureTabsOverflow()
      requestActiveTabFit()
    })
    return
  }
  if (props.workspaceMode) {
    if (!hasChemSSHFileDrag(event)) return
    event.preventDefault()
    emit('tab-file-drop', targetTabId, event)
    return
  }
  if (hasChemSSHFileDrag(event)) event.preventDefault()
  const payload = readChemSSHFileDrag(event.dataTransfer)
  if (!payload || payload.paths.length === 0) return
  const targetTab = tabs.value.find(tab => tab.localId === targetTabId)
  if (!targetTab) return
  activateTab(targetTab.localId)
  sendTabSocketMessage(targetTab, { type: 'input', data: formatFileDragTerminalInput(payload.paths) })
  targetTab.terminal?.focus()
}

function setTerminalHost(tabId: string, el: unknown) {
  if (el instanceof HTMLElement) {
    terminalHosts.set(tabId, el)
    const tab = tabs.value.find(item => item.localId === tabId)
    if (tab && !tab.terminal) void initializeTabTerminal(tab)
    return
  }
  terminalHosts.delete(tabId)
}

async function initializeTabTerminal(tab: TerminalTab) {
  if (tab.terminal) return
  const host = terminalHosts.get(tab.localId)
  if (!host) return

  const terminal = markRaw(new Terminal({
    allowProposedApi: true,
    cursorBlink: true,
    fontFamily: '"JetBrains Mono", Consolas, "Liberation Mono", monospace',
    fontSize: terminalFontSize.value,
    lineHeight: 1.15,
    scrollback: 3000,
    theme: {
      background: '#151b22',
      foreground: '#d7e1ea',
      cursor: '#f7c46c',
      selectionBackground: '#36546a'
    }
  }))
  const fitAddon = markRaw(new FitAddon())
  const clipboardAddon = markRaw(new ClipboardAddon(undefined, clipboardProvider))
  terminal.loadAddon(fitAddon)
  terminal.loadAddon(clipboardAddon)
  terminal.open(host)
  terminal.attachCustomKeyEventHandler(event => {
    if (!handleTerminalClipboardKey(terminal, event)) return false
    if (event.type === 'keydown' && event.key === 'Backspace') {
      sendTabInput(tab, '\x7f')
      return false
    }
    return true
  })
  tab.middleClickCleanup = bindTerminalMiddleClickPaste(tab, host)
  tab.altScreenWheelCleanup = installAltScreenWheel(terminal, host)

  tab.terminal = terminal
  tab.fitAddon = fitAddon
  tab.clipboardAddon = clipboardAddon
  tab.bufferChangeDisposable = terminal.buffer.onBufferChange(buffer => {
    const alt = buffer.type === 'alternate'
    // xterm processes writes asynchronously. Don't overwrite the history
    // guard's stream-order state with a buffer event for an earlier write.
    host.classList.toggle('is-alt-screen', alt)
    if (!alt) terminal.scrollToBottom()
    scheduleSearchRescan(tab)
  })
  tab.selectionDisposable = terminal.onSelectionChange(() => {
    const selection = terminal.getSelection()
    if (selection || !tab.preservingMiddleClickSelection) tab.latestSelection = selection
    queueAutoCopySelection(tab, selection)
  })
  tab.renderDisposable = terminal.onWriteParsed(() => scheduleSearchRescan(tab))
  tab.scrollDisposable = terminal.onScroll(() => {
    if (searchOpen.value && searchTerm.value) scheduleSearchHighlightRefresh(tab)
  })

  // 监听终端数据变化，直接通过二进制帧零序列化直发后端 PTY
  tab.inputDisposable = terminal.onData(data => {
    sendTabInput(tab, data)
  })

  tab.resizeObserver = new ResizeObserver(() => scheduleTabFit(tab))
  tab.resizeObserver.observe(host)

  const generation = tab.disposalGen
  await requestTabFit(tab)
  if (panelDisposed || generation !== tab.disposalGen) return
  if (tab.sessionId) {
    tab.awaitingVisibleShellOutput = true
    terminal.writeln(t('terminal.resuming'))
    connectTabSocket(tab, tab.sessionId)
  } else {
    await startTabSession(tab)
  }
}

async function startTabSession(tab: TerminalTab) {
  if (!tab.terminal || tab.starting || tab.sessionId) return
  const terminal = tab.terminal
  const generation = tab.disposalGen
  tab.starting = true
  tab.awaitingVisibleShellOutput = true
  tab.interactiveReady = false
  try {
    fitTabTerminal(tab)
    const session = await createTerminalSession({
      ...readStartup(props.workspaceRoot),
      cwd: usableWorkspacePath(tab.cwd || preferredCwd.value),
      rows: terminal.rows,
      cols: terminal.cols,
      vim_compatibility: vimCompatibilityMode.value
    })
    if (tab.disposalGen !== generation) {
      void closeTerminalSession(session.session_id).catch(() => undefined)
      return
    }
    attachTabSession(tab, session)
  } catch (error) {
    if (tab.disposalGen !== generation) return
    tab.awaitingVisibleShellOutput = false
    terminal.writeln(`\r\n${t('terminal.startFailed')}: ${error instanceof Error ? error.message : String(error)}`)
  } finally {
    if (tab.disposalGen === generation) tab.starting = false
  }
}

// Only rebuild after a structured NOT_FOUND from the server. A transport
// error alone says nothing about the PTY or a calculation running inside it.
async function recoverTabSession(tab: TerminalTab) {
  if (tab.recovering || !tab.terminal || !tab.sessionId) return
  const now = Date.now()
  if (tab.lastRecoveryStartedAt > 0 && now - tab.lastRecoveryStartedAt < TERMINAL_RECOVERY_MIN_INTERVAL_MS) {
    pauseTabAttach(tab)
    return
  }
  tab.recovering = true
  tab.lastRecoveryStartedAt = now
  tab.disposalGen += 1
  const generation = tab.disposalGen
  closeTabSocket(tab)
  tab.sessionId = null
  tab.connected = false
  tab.starting = false
  emitTerminalBindingSummary()
  try {
    if (tab.disposalGen !== generation) return
    await startTabSession(tab)
  } finally {
    if (!tab.sessionId) tab.recovering = false
  }
}

function pauseTabAttach(tab: TerminalTab, reason: TerminalAttachPauseReason = 'manual') {
  tab.disposalGen += 1
  // Disarm event callbacks before closing any still-open transport.
  const socket = tab.socket
  tab.socket = null
  if (socket) {
    socket.onopen = null
    socket.onmessage = null
    socket.onclose = null
    socket.onerror = null
    if (socket.readyState < WebSocket.CLOSING) socket.close()
  }
  tab.attachPauseReason = reason
  tab.connected = false
  tab.starting = false
  tab.recovering = false
  clearPendingCwdSync(tab, false)
  resetTabInteraction(tab)
}

function attachTabSession(tab: TerminalTab, session: TerminalSession) {
  tab.attachPauseReason = null
  tab.sessionId = session.session_id
  tab.cwd = session.cwd
  tab.exited = false
  tab.cwdSyncUnsupported = false
  emitTerminalBindingSummary()
  connectTabSocket(tab, session.session_id)
}

function retryTabAttach(tab: TerminalTab, automatic = false) {
  if (panelDisposed) return
  const id = takePausedTerminalAttach(tab, automatic)
  if (id) connectTabSocket(tab, id, true)
}

function connectTabSocket(tab: TerminalTab, id: string, retryingAttach = false) {
  if (!retryingAttach) {
    closeTabSocket(tab)
    tab.attachRetryCount = 0
  }
  // Only retry if this socket still belongs to the same live tab and id.
  const openGen = tab.disposalGen
  const recoveryAtConnect = backendRecoveryEpoch.value
  let ws: WebSocket
  try {
    ws = markRaw(new WebSocket(terminalWebSocketUrl(id, { binary: true }), TERMINAL_READY_PROTOCOL))
    ws.binaryType = 'arraybuffer'
  } catch {
    pauseTabAttach(tab)
    ElMessage.warning(t('terminal.attachRetryPaused'))
    return
  }
  tab.socket = ws
  const decoder = new TextDecoder('utf-8')

  const markAttached = () => {
    if (tab.socket !== ws || tab.connected) return
    tab.connected = true
    tab.recovering = false
    if (ws.protocol === TERMINAL_READY_PROTOCOL) tab.attachRetryCount = 0
    markTabInteractive(tab)
    void requestTabFit(tab)
    const managerPath = props.workspaceMode
      ? (tab.desiredCwd || props.workspaceFollowPath?.(tab.localId))
      : (isTabFollowingFileManager(tab) && fileManagerPathForTab(tab))
    if (managerPath) {
      syncTabCwdToPath(tab, managerPath)
    }
  }

  ws.onopen = () => {
    // Legacy servers do not negotiate the attachment acknowledgement.
    if (!ws.protocol) markAttached()
  }

  ws.onmessage = event => {
    if (tab.socket !== ws || tab.exited) return
    handleTabSocketMessage(tab, event.data, decoder, markAttached)
  }

  ws.onclose = event => {
    if (tab.socket !== ws) return
    tab.connected = false
    clearPendingCwdSync(tab, false)
    resetTabInteraction(tab)
    if (openGen !== tab.disposalGen || tab.sessionId !== id || tab.exited) return

    tab.attachRetryCount += 1
    const action = getAttachFailureAction(event.code, tab.attachRetryCount, TERMINAL_ATTACH_RETRY_LIMIT)
    if (action === 'pause') {
      const reason = getTerminalAttachPauseReason(event.code)
      pauseTabAttach(tab, reason)
      if (reason === 'transport') {
        if (backendRecoveryEpoch.value !== recoveryAtConnect) {
          // A successful probe raced this failing handshake. Consume that
          // recovery now; do not wait another outage to retry the old ID.
          retryTabAttach(tab, true)
        } else if (!isBackendOffline.value) {
          // The WS can exhaust its short burst before the regular health
          // monitor observes the outage. Seed recovery polling promptly.
          void probeBackendHealth({ confirmOnFailure: true })
        }
      }
      return
    }
    window.setTimeout(() => {
      if (tab.socket === ws && openGen === tab.disposalGen && tab.sessionId === id && !tab.exited) {
        connectTabSocket(tab, id, true)
      }
    }, TERMINAL_ATTACH_RETRY_MS)
  }

  ws.onerror = () => {
    if (tab.socket === ws) tab.connected = false
  }
}

function handleTabSocketMessage(tab: TerminalTab, raw: string | ArrayBuffer, decoder: TextDecoder, markAttached: () => void) {
  if (!tab.terminal) return

  if (raw instanceof ArrayBuffer) {
    const data = decoder.decode(new Uint8Array(raw), { stream: true })
    if (!data) return
    writePreservingTerminalHistory(tab.terminal, data, tab.historyState)
    if (!tab.interactiveReady && hasVisibleTerminalContent(data)) markTabInteractive(tab)
    return
  }

  let message: TerminalMessage
  try {
    message = JSON.parse(raw) as TerminalMessage
  } catch {
    return
  }

  if (message.type === 'ready') {
    markAttached()
  } else if (message.type === 'output') {
    // Screen-wiping programs must not take the tab's scrollback with them.
    writePreservingTerminalHistory(tab.terminal, message.data, tab.historyState)
    if (!tab.interactiveReady && hasVisibleTerminalContent(message.data)) markTabInteractive(tab)
  } else if (message.type === 'cwd') {
    applyTabCwd(tab, message.path)
  } else if (message.type === 'cwd_sync_result') {
    const isLatest = tab.pendingCwdSync?.id === message.request_id
    if (isLatest) clearPendingCwdSync(tab)
    if (message.path) {
      // This is a response to a file-side navigation, not a directive to
      // navigate the companion again. In particular, the actual cwd of a
      // superseded or claimed request must not roll back the file pane.
      applyTabCwd(tab, message.path, false)
      tab.lastSyncedCwd = true
    } else if (isLatest) {
      ElMessage.warning(t('terminal.cwdSyncFailed'))
    }
  } else if (message.type === 'cwd_sync_cancelled') {
    if (tab.pendingCwdSync?.id !== message.request_id || tab.pendingCwdSync.phase === 'queued') return
    if (message.cancelled) {
      clearPendingCwdSync(tab)
      ElMessage.warning(t('terminal.cwdSyncTimedOut'))
    } else {
      markCwdSyncUnconfirmed(tab)
    }
  } else if (message.type === 'command_done') {
    handleTabCommandDone(tab, message.path)
  } else if (message.type === 'transfer_request') {
    void handleTransferRequestComposable(tab, message)
  } else if (message.type === 'error') {
    if (message.code === 'INVALID_MESSAGE_TYPE' && tab.pendingCwdSync && message.message?.endsWith(': queue_cwd')) {
      tab.cwdSyncUnsupported = true
      clearPendingCwdSync(tab)
      ElMessage.warning(t('terminal.cwdSyncNeedsUpdatedServer'))
      return
    }
    if (message.code === 'INVALID_MESSAGE_TYPE' && tab.pendingCwdSync?.phase === 'cancelling' && message.message?.endsWith(': cancel_cwd')) {
      markCwdSyncUnconfirmed(tab)
      return
    }
    if (message.request_id !== undefined) {
      if (message.request_id !== tab.pendingCwdSync?.id) return
      if (tab.pendingCwdSync.phase !== 'queued') {
        markCwdSyncUnconfirmed(tab)
        return
      }
      if (message.code === 'TERMINAL_SYNC_UNSUPPORTED') tab.cwdSyncUnsupported = true
      clearPendingCwdSync(tab)
      ElMessage.warning(message.message || t('terminal.cwdSyncFailed'))
      return
    }
    // 1013 closes a rejected attachment; the close handler retries the same id.
    if (message.code === 'TERMINAL_SESSION_ATTACHED') return
    tab.awaitingVisibleShellOutput = false
    tab.terminal.writeln(`\r\n[${message.code ?? 'ERROR'}] ${message.message ?? ''}`)
    // The server could not find / no longer owns this session. This happens
    // after a backend restart (in-memory session store wiped) or when a stale
    // session id is replayed. The socket will close imminently, but to avoid
    // racing the close handler (and because the id is provably invalid now)
    // drop it here and recreate the session once. Without this, the tab stays
    // wedged on the stale id — refresh and "new terminal" cannot fix it
    // because the guard in startTabSession refuses to rebuild while a
    // sessionId is set.
    if (message.code === 'TERMINAL_SESSION_NOT_FOUND' && tab.sessionId) {
      if (tab.recovering) pauseTabAttach(tab)
      else void recoverTabSession(tab)
    }
  } else if (message.type === 'exit') {
    tab.connected = false
    tab.exited = true
    emitTerminalBindingSummary()
    clearPendingCwdSync(tab)
    resetTerminalOutputStream(tab)
    resetTabInteraction(tab)
    tab.terminal.writeln(`\r\n${t('terminal.exited')}`)
  }
}

async function handleTransferRequestComposable(tab: TerminalTab, message: Extract<TerminalMessage, { type: 'transfer_request' }>) {
  if (!tab.terminal) return
  await handleTransferRequest(
    message,
    text => tab.terminal?.writeln(text),
    payload => sendTabSocketMessage(tab, { type: 'transfer_result', ...payload }),
    props.transferUploadHandler
  )
}

async function closeTab(tabId: string) {
  const index = tabs.value.findIndex(tab => tab.localId === tabId)
  if (index < 0) return
  const tab = tabs.value[index]
  tabs.value.splice(index, 1)
  if (activeTabId.value === tabId) {
    activeTabId.value = tabs.value[Math.min(index, tabs.value.length - 1)]?.localId ?? null
  }
  emitTerminalBindingSummary()
  await disposeTab(tab, true)
  await nextTick()
  measureTabsOverflow()
  requestActiveTabFit()
  emitTerminalBindingSummary()
}

async function disposeTab(tab: TerminalTab, closeSession: boolean) {
  // Advance the disposal generation so any in-flight WebSocket close handler
  // knows this teardown was intentional and suppresses the self-heal path.
  tab.disposalGen += 1
  tab.recovering = false
  closeTabSocket(tab)
  tab.resizeObserver?.disconnect()
  tab.inputDisposable?.dispose()
  tab.selectionDisposable?.dispose()
  tab.renderDisposable?.dispose()
  tab.scrollDisposable?.dispose()
  tab.bufferChangeDisposable?.dispose()
  tab.altScreenWheelCleanup?.()
  tab.middleClickCleanup?.()
  try {
    tab.webglAddon?.dispose()
  } catch {
    // ignore WebGL disposal errors on torn-down view
  }
  tab.clipboardAddon?.dispose()
  clearTabSearch(tab)
  tab.terminal?.dispose()
  if (tab.fitFrame) window.cancelAnimationFrame(tab.fitFrame)
  if (tab.autoCopyFrame) window.cancelAnimationFrame(tab.autoCopyFrame)
  if (tab.searchHighlightFrame) window.cancelAnimationFrame(tab.searchHighlightFrame)
  if (tab.searchHighlightTimer) window.clearTimeout(tab.searchHighlightTimer)
  terminalHosts.delete(tab.localId)
  const sessionId = tab.sessionId

  tab.sessionId = null
  tab.connected = false
  tab.terminal = null
  tab.clipboardAddon = null
  tab.fitAddon = null
  tab.webglAddon = null
  tab.historyState.altScreen = false
  tab.searchMatches = []
  tab.searchCurrentIndex = -1
  tab.inputDisposable = null
  tab.selectionDisposable = null
  tab.renderDisposable = null
  tab.scrollDisposable = null
  tab.bufferChangeDisposable = null
  tab.altScreenWheelCleanup = null
  tab.middleClickCleanup = null
  tab.latestSelection = ''
  tab.lastAutoCopiedSelection = ''
  tab.preservingMiddleClickSelection = false
  tab.suppressAutoCopySelection = false
  tab.searchHighlightFrame = 0
  tab.searchHighlightTimer = 0
  tab.resizeObserver = null
  tab.fitFrame = 0
  tab.autoCopyFrame = 0
  resetTabInteraction(tab)

  if (!closeSession || !sessionId) return
  try {
    await closeTerminalSession(sessionId)
  } catch {
    // The backend may already have closed this session.
  }
}

function closeTabSocket(tab: TerminalTab) {
  clearPendingCwdSync(tab, false)
  tab.lastSyncedCwd = false
  const socket = tab.socket
  if (!socket) return
  resetTerminalOutputStream(tab)
  socket.onopen = null
  socket.onmessage = null
  socket.onclose = null
  socket.onerror = null
  if (socket.readyState === WebSocket.OPEN || socket.readyState === WebSocket.CONNECTING) {
    socket.close()
  }
  tab.socket = null
}

function resetTerminalOutputStream(tab: TerminalTab) {
  tab.historyState.altScreen = false
  tab.historyState.pendingEscape = ''
  // Cancel a partial escape in xterm and leave the old program's alternate
  // buffer without clearing the normal buffer's scrollback.
  tab.terminal?.write('\x18\x1b[?1049l\x1b[?1047l\x1b[?47l')
}

function toggleTabSync(tab: TerminalTab) {
  const nextMode = nextSyncMode(tab.syncMode)
  tab.syncMode = nextMode
  const managerPath = fileManagerPathForTab(tab)
  if (nextMode === 'follow' && managerPath) {
    syncTabCwdToPath(tab, managerPath)
    emitTerminalBindingSummary()
    return
  }
  if (nextMode === 'bidirectional' && !tab.pendingCwdSync && tab.cwd && tab.cwd !== managerPath) {
    emitTabCwdChange(tab, tab.cwd)
  }
  emitTerminalBindingSummary()
}

function nextSyncMode(mode: TerminalSyncMode): TerminalSyncMode {
  if (mode === 'off') return 'follow'
  if (mode === 'follow') return 'bidirectional'
  return 'off'
}

function syncModeLabel(mode: TerminalSyncMode) {
  if (mode === 'follow') return t('terminal.syncCwdFollow')
  if (mode === 'bidirectional') return t('terminal.syncCwdBidirectional')
  return t('terminal.syncCwdOff')
}

function handleTabBindCommand(tab: TerminalTab, command: unknown) {
  const managerId = typeof command === 'string' ? command : ''
  tab.boundFileManagerId = managerId || null
  if (tab.boundFileManagerId && tab.syncMode === 'off') tab.syncMode = 'follow'
  const path = fileManagerPathForTab(tab)
  if (path && isTabFollowingFileManager(tab)) syncTabCwdToPath(tab, path)
  emitTerminalBindingSummary()
}

function boundFileManager(tab: TerminalTab) {
  if (!tab.boundFileManagerId) return null
  return fileManagerOptions.value.find(item => item.id === tab.boundFileManagerId) ?? null
}

function boundFileManagerLabel(tab: TerminalTab) {
  return boundFileManager(tab)?.title ?? ''
}

function boundFileManagerColor(tab: TerminalTab) {
  return boundFileManager(tab)?.color ?? '#176b87'
}

function fileManagerPathForTab(tab: TerminalTab) {
  return boundFileManager(tab)?.path || props.currentFileManagerPath || ''
}

function usableWorkspacePath(path: string | null | undefined) {
  if (props.allowOutsideRoot) return path || props.workspaceRoot || ''
  if (!props.workspaceRoot) return path ?? ''
  return workspacePathOrRoot(path, props.workspaceRoot)
}

function isUsableWorkspacePath(path: string | null | undefined) {
  if (!path) return false
  if (props.allowOutsideRoot) return true
  return props.workspaceRoot ? isPathInsideWorkspace(path, props.workspaceRoot) : true
}

function emitTabCwdChange(tab: TerminalTab, path: string) {
  if (!isUsableWorkspacePath(path)) return
  if (tab.boundFileManagerId) {
    emit('bound-cwd-change', tab.boundFileManagerId, path)
    return
  }
  emit('cwd-change', path)
}

function syncTabsWithBoundFileManagers() {
  const managerIds = new Set(fileManagerOptions.value.map(item => item.id))
  for (const tab of tabs.value) {
    if (tab.boundFileManagerId && !managerIds.has(tab.boundFileManagerId)) {
      tab.boundFileManagerId = null
      continue
    }
    const path = fileManagerPathForTab(tab)
    if (tab.boundFileManagerId && path && isTabFollowingFileManager(tab)) {
      syncTabCwdToPath(tab, path)
    }
  }
  emitTerminalBindingSummary()
}

function emitTerminalBindingSummary() {
  if (panelDisposed || restoringInitialTabs || !bindingsInitialized) return
  const summary: CanvasTerminalTabBinding[] = tabs.value.map(tab => ({
    tabId: tab.localId,
    title: tabTitle(tab),
    ...(tab.customTitle ? { customTitle: tab.customTitle } : {}),
    cwd: tab.cwd,
    syncMode: tab.syncMode,
    boundFileManagerId: tab.boundFileManagerId,
    active: tab.localId === activeTabId.value
  }))
  const scope = getRecoveryScope()
  if (scope) {
    terminalRecovery.write(scope, summary.map((binding, index) => ({
      binding,
      sessionId: tabs.value[index].exited ? null : tabs.value[index].sessionId
    })))
  }
  emit('binding-summary-change', summary)
}

function isTabFollowingFileManager(tab: TerminalTab) {
  return tab.syncMode === 'follow' || tab.syncMode === 'bidirectional'
}

function applyTabCwd(tab: TerminalTab, path: string, follow = !tab.pendingCwdSync) {
  if (!path) return
  if (tab.cwd !== path) tab.lastSyncedCwd = false
  tab.cwd = path
  emitTerminalBindingSummary()
  if (!follow) return
  if (props.workspaceMode) {
    if (isUsableWorkspacePath(path)) emit('tab-cwd-change', tab.localId, path)
    return
  }
  if (tab.syncMode !== 'bidirectional') return
  if (path === fileManagerPathForTab(tab)) return
  emitTabCwdChange(tab, path)
  emitTerminalBindingSummary()
}

function handleTabCommandDone(tab: TerminalTab, path: string) {
  if (!refreshFileManagerAfterCommand.value) return
  if (props.workspaceMode) {
    const refreshPath = usableWorkspacePath(path || tab.cwd)
    if (isUsableWorkspacePath(refreshPath)) emit('tab-command-done', tab.localId, refreshPath)
    return
  }
  if (!isTabFollowingFileManager(tab)) return
  if (tab.pendingCwdSync) {
    // Refresh the command's directory without overriding the queued navigation.
    if (isUsableWorkspacePath(path)) emit('refresh-file-manager', null, path)
    return
  }
  const managerPath = fileManagerPathForTab(tab)
  const refreshPath = tab.syncMode === 'bidirectional'
    ? usableWorkspacePath(path || tab.cwd || managerPath)
    : managerPath
  if (!isUsableWorkspacePath(refreshPath)) return
  emit('refresh-file-manager', tab.boundFileManagerId, refreshPath)
}

function markTabInteractive(tab: TerminalTab) {
  tab.interactiveReady = true
  tab.awaitingVisibleShellOutput = false
}

function resetTabInteraction(tab: TerminalTab) {
  tab.interactiveReady = false
  tab.awaitingVisibleShellOutput = false
}

function hasVisibleTerminalContent(data: string) {
  const withoutAnsi = data.replace(/\x1b(?:[@-Z\\-_]|\[[0-?]*[ -/]*[@-~]|\][^\x07]*(?:\x07|\x1b\\))/g, '')
  const withoutControls = withoutAnsi.replace(/[\u0000-\u001f\u007f]/g, '')
  return withoutControls.trim().length > 0
}

function sendTabSocketMessage(tab: TerminalTab, payload: Record<string, unknown>) {
  if (!tab.connected || tab.socket?.readyState !== WebSocket.OPEN) return
  tab.socket.send(JSON.stringify(payload))
}

function sendTabInput(tab: TerminalTab, data: string) {
  if (!data || !tab.connected || tab.socket?.readyState !== WebSocket.OPEN) return
  tab.socket.send(textEncoder.encode(data))
}

function sendTabSyncCwd(tab: TerminalTab, path: string): boolean {
  if (!isUsableWorkspacePath(path)) return false
  // Workspace companion navigation can finish while the socket is missing;
  // retain its latest intent independently of the current shell/session.
  if (props.workspaceMode) tab.desiredCwd = path
  if (!tab.connected || tab.socket?.readyState !== WebSocket.OPEN || tab.cwdSyncUnsupported) return false
  const pending = tab.pendingCwdSync
  const normalizedPath = normalizeDirectoryPath(path)
  if (pending?.phase === 'queued' && normalizeDirectoryPath(pending.path) === normalizedPath) return true
  if (!pending && normalizeDirectoryPath(tab.cwd) === normalizedPath) {
    tab.desiredCwd = null
    return true
  }
  const id = ++cwdSyncRequestId
  // If validation of the new target fails, the server must not retain the
  // previous request and apply it later. Superseded acknowledgements are ignored.
  if (pending?.phase === 'queued') {
    sendTabSocketMessage(tab, { type: 'cancel_cwd', request_id: pending.id })
  }
  clearPendingCwdSync(tab, false)
  tab.pendingCwdSync = { id, path, phase: 'queued' }
  // An older backend must reject this instead of injecting a legacy sync_cwd into the PTY.
  sendTabSocketMessage(tab, { type: 'queue_cwd', path, request_id: id })
  tab.cwdSyncTimer = window.setTimeout(() => {
    if (tab.pendingCwdSync?.id !== id) return
    tab.pendingCwdSync.phase = 'cancelling'
    sendTabSocketMessage(tab, { type: 'cancel_cwd', request_id: id })
    tab.cwdSyncTimer = window.setTimeout(() => {
      if (tab.pendingCwdSync?.id === id) markCwdSyncUnconfirmed(tab)
    }, CWD_CANCEL_TIMEOUT_MS)
  }, CWD_SYNC_TIMEOUT_MS)
  return true
}

function syncTabCwdToPath(tab: TerminalTab, path: string) {
  if (silentCdMode.value) {
    sendTabSyncCwd(tab, path)
    return
  }
  if (!isUsableWorkspacePath(path)) return
  if (props.workspaceMode) tab.desiredCwd = path
  if (!tab.connected || tab.socket?.readyState !== WebSocket.OPEN) return
  clearPendingCwdSync(tab)
  if (normalizeDirectoryPath(tab.cwd) === normalizeDirectoryPath(path)) return
  tab.lastSyncedCwd = false
  sendTabInput(tab, buildCdCommand(path))
}

function clearPendingCwdSync(tab: TerminalTab, clearDesired = true) {
  if (tab.cwdSyncTimer !== undefined) window.clearTimeout(tab.cwdSyncTimer)
  tab.cwdSyncTimer = undefined
  if (clearDesired && tab.pendingCwdSync) tab.desiredCwd = null
  tab.pendingCwdSync = null
}

function markCwdSyncUnconfirmed(tab: TerminalTab) {
  if (!tab.pendingCwdSync || tab.pendingCwdSync.phase === 'unconfirmed') return
  if (tab.cwdSyncTimer !== undefined) window.clearTimeout(tab.cwdSyncTimer)
  tab.cwdSyncTimer = undefined
  tab.pendingCwdSync.phase = 'unconfirmed'
  tab.desiredCwd = null
  ElMessage.warning(t('terminal.cwdSyncUnconfirmed'))
}

function cwdSyncStatus(tab: TerminalTab) {
  const pending = tab.pendingCwdSync
  if (!pending || pending.phase === 'unconfirmed') return ''
  return t(pending.phase === 'queued' ? 'terminal.cwdSyncPending' : 'terminal.cwdSyncCancelling', { path: pending.path })
}

function terminalPathStatus(tab: TerminalTab) {
  if (tab.pendingCwdSync) return cwdSyncStatus(tab)
  if (tab.lastSyncedCwd) return t('terminal.cwdSyncPromptPending', { path: tab.cwd })
  return ''
}

function handleTerminalToolCommand(command: unknown) {
  if (command === 'search') {
    openSearchPanel()
    return
  }
  if (command === 'clear') {
    clearActiveTerminal()
  }
}

function clearActiveTerminal() {
  const tab = activeTab.value
  if (!tab?.terminal) return
  tab.terminal.clear()
  if (searchOpen.value) {
    if (searchTerm.value) {
      performSearch()
    } else {
      clearAllSearchHighlights()
      updateSearchStatus()
    }
  }
  tab.terminal.focus()
}

function openSearchPanel() {
  searchOpen.value = true
  searchPanelPosition.value = null // 重置位置
  detectSearchPanelContainer() // 重新检测容器
  void nextTick(() => {
    searchInputRef.value?.focus()
    if (searchTerm.value) performSearch()
  })
}

function detectSearchPanelContainer() {
  // 向上查找容器：优先查找 .workspace-view（工作台）或 .canvas-workspace（画板）
  let element = terminalPanelRef.value?.parentElement
  while (element) {
    if (element.classList.contains('workspace-view')) {
      searchPanelContainer.value = '.workspace-view'
      return
    }
    if (element.classList.contains('canvas-stage')) {
      searchPanelContainer.value = '.canvas-stage'
      return
    }
    element = element.parentElement
  }
  // 如果没找到，回退到 body
  searchPanelContainer.value = 'body'
}

// --- 搜索面板拖拽监听器（暴露到组件作用域以便 onBeforeUnmount 清理） ---
let searchPanelDragMouseMove: ((e: MouseEvent) => void) | null = null
let searchPanelDragMouseUp: (() => void) | null = null

function stopSearchPanelDrag() {
  if (searchPanelDragMouseMove) {
    document.removeEventListener('mousemove', searchPanelDragMouseMove)
    searchPanelDragMouseMove = null
  }
  if (searchPanelDragMouseUp) {
    document.removeEventListener('mouseup', searchPanelDragMouseUp)
    searchPanelDragMouseUp = null
  }
  searchPanelDragging.value = false
}

function handleSearchPanelDragStart(event: MouseEvent) {
  if (event.button !== 0) return // 只响应左键

  event.preventDefault()
  event.stopPropagation()

  const panel = searchPanelRef.value
  if (!panel) return

  // 获取容器元素
  let container: HTMLElement | null = null
  if (searchPanelContainer.value) {
    container = document.querySelector(searchPanelContainer.value)
  }
  if (!container) return

  const startX = event.clientX
  const startY = event.clientY
  const rect = panel.getBoundingClientRect()
  const containerRect = container.getBoundingClientRect()

  // 如果还没有自定义位置，使用当前位置（相对于容器）
  const initialX = searchPanelPosition.value?.x ?? (rect.left - containerRect.left)
  const initialY = searchPanelPosition.value?.y ?? (rect.top - containerRect.top)

  searchPanelDragging.value = true

  const handleMouseMove = (e: MouseEvent) => {
    e.preventDefault()
    const deltaX = e.clientX - startX
    const deltaY = e.clientY - startY

    // 更新容器尺寸（可能窗口大小改变）
    const currentContainerRect = container!.getBoundingClientRect()
    const maxX = currentContainerRect.width - rect.width
    const maxY = currentContainerRect.height - rect.height

    searchPanelPosition.value = {
      x: Math.max(0, Math.min(maxX, initialX + deltaX)),
      y: Math.max(0, Math.min(maxY, initialY + deltaY))
    }
  }

  const handleMouseUp = () => {
    stopSearchPanelDrag()
  }

  searchPanelDragMouseMove = handleMouseMove
  searchPanelDragMouseUp = handleMouseUp

  document.addEventListener('mousemove', searchPanelDragMouseMove)
  document.addEventListener('mouseup', searchPanelDragMouseUp)
}

function handleSearchEnter(event: KeyboardEvent) {
  if (event.shiftKey) {
    findPreviousInTerminal()
    return
  }
  findNextInTerminal()
}

function queueAutoCopySelection(tab: TerminalTab, selection: string) {
  if (tab.suppressAutoCopySelection) return
  if (!autoCopySelection.value || !selection || selection === tab.lastAutoCopiedSelection) return
  if (tab.autoCopyFrame) window.cancelAnimationFrame(tab.autoCopyFrame)
  tab.autoCopyFrame = window.requestAnimationFrame(() => {
    tab.autoCopyFrame = 0
    const currentSelection = tab.terminal?.getSelection() || selection
    if (!autoCopySelection.value || !currentSelection || currentSelection === tab.lastAutoCopiedSelection) return
    void clipboardProvider.writeText(SYSTEM_CLIPBOARD_SELECTION, currentSelection).then(() => {
      tab.lastAutoCopiedSelection = currentSelection
    }).catch(() => undefined)
  })
}

function handleFileDragOver(event: DragEvent) {
  if (!hasChemSSHFileDrag(event)) return
  event.preventDefault()
  if (event.dataTransfer) event.dataTransfer.dropEffect = 'copy'
}

function handleFileDrop(event: DragEvent) {
  if (hasChemSSHFileDrag(event)) event.preventDefault()
  const payload = readChemSSHFileDrag(event.dataTransfer)
  if (!payload || payload.paths.length === 0) return
  const tab = activeTab.value
  if (!tab) return
  sendTabSocketMessage(tab, { type: 'input', data: formatFileDragTerminalInput(payload.paths) })
  tab.terminal?.focus()
}

function bindTerminalMiddleClickPaste(tab: TerminalTab, host: HTMLElement) {
  let handledCurrentClick = false

  const handleMouseDown = (event: MouseEvent) => {
    if (event.button !== 1) return
    tab.preservingMiddleClickSelection = true
    handledCurrentClick = false
    event.preventDefault()
    event.stopPropagation()
  }

  const handleClick = (event: MouseEvent) => {
    if (event.button !== 0) return
    scheduleSearchHighlightRefreshAfterInteraction(tab)
  }

  const handleMouseUp = (event: MouseEvent) => {
    if (event.button !== 1) return
    event.preventDefault()
    event.stopPropagation()
    pasteMiddleClickClipboard(tab, handledCurrentClick)
    handledCurrentClick = true
    finishMiddleClickSelection(tab)
  }

  const handleAuxClick = (event: MouseEvent) => {
    if (event.button !== 1) return
    event.preventDefault()
    event.stopPropagation()
    pasteMiddleClickClipboard(tab, handledCurrentClick)
    handledCurrentClick = true
    finishMiddleClickSelection(tab)
  }

  host.addEventListener('mousedown', handleMouseDown, { capture: true })
  host.addEventListener('click', handleClick, { capture: true })
  host.addEventListener('mouseup', handleMouseUp, { capture: true })
  host.addEventListener('auxclick', handleAuxClick, { capture: true })

  return () => {
    host.removeEventListener('mousedown', handleMouseDown, { capture: true })
    host.removeEventListener('click', handleClick, { capture: true })
    host.removeEventListener('mouseup', handleMouseUp, { capture: true })
    host.removeEventListener('auxclick', handleAuxClick, { capture: true })
  }
}

function finishMiddleClickSelection(tab: TerminalTab) {
  window.setTimeout(() => {
    tab.preservingMiddleClickSelection = false
  }, 0)
}

async function pasteMiddleClickClipboard(tab: TerminalTab, alreadyHandled: boolean) {
  if (alreadyHandled) return
  const terminal = tab.terminal
  if (!terminal) return
  try {
    const text = await clipboardProvider.readText(SYSTEM_CLIPBOARD_SELECTION)
    if (text) {
      terminal.paste(text)
    }
  } catch {
    // Clipboard read may fail (e.g. permission denied); fall back to no-op.
  }
  terminal.focus()
}

function handleLayoutChange() {
  measureTabsOverflow()
  requestActiveTabFit()
}

function toggleLargeOpen() {
  largeOpen.value = !largeOpen.value
  requestActiveTabFit()
}

function measureTabsOverflow() {
  const element = tabsRef.value
  if (!element) {
    tabsOverflowing.value = false
    return
  }
  tabsOverflowing.value = element.scrollWidth > element.clientWidth + 1
  const active = element.querySelector<HTMLElement>('.terminal-tab.is-active')
  if (active && active.offsetLeft < element.scrollLeft) {
    element.scrollLeft = active.offsetLeft
  } else if (active && active.offsetLeft + active.offsetWidth > element.scrollLeft + element.clientWidth) {
    element.scrollLeft = active.offsetLeft + active.offsetWidth - element.clientWidth
  }
}

function requestActiveTabFit() {
  const tab = activeTab.value
  if (!tab) return
  void requestTabFit(tab)
}

async function requestTabFit(tab: TerminalTab) {
  await nextTick()
  scheduleTabFit(tab)
  window.setTimeout(() => scheduleTabFit(tab), 30)
  window.setTimeout(() => scheduleTabFit(tab), 120)
  window.setTimeout(() => scheduleTabFit(tab), 300)
  window.setTimeout(() => scheduleTabFit(tab), 600)
}

function scheduleTabFit(tab: TerminalTab) {
  if (tab.fitFrame) window.cancelAnimationFrame(tab.fitFrame)
  tab.fitFrame = window.requestAnimationFrame(() => fitTabTerminal(tab))
}

function fitTabTerminal(tab: TerminalTab) {
  const host = terminalHosts.get(tab.localId)
  if (!tab.terminal || !tab.fitAddon || !host) return
  if (host.clientWidth <= 0 || host.clientHeight <= 0) return

  try {
    const oldRows = tab.terminal.rows
    const oldCols = tab.terminal.cols
    tab.fitAddon.fit()
    if (tab.terminal.rows !== oldRows || tab.terminal.cols !== oldCols) scheduleSearchRescan(tab)
    if (tab.terminal.rows > 0) tab.terminal.refresh(0, tab.terminal.rows - 1)
    sendTabSocketMessage(tab, { type: 'resize', rows: tab.terminal.rows, cols: tab.terminal.cols })
  } catch {
    // Fit can fail while the tab is mounting or temporarily hidden.
  }
}

function tabTitle(tab: TerminalTab) {
  if (tab.customTitle) return tab.customTitle
  return pathBaseName(tab.cwd) || tab.sessionId || `Term ${tabs.value.findIndex(item => item.localId === tab.localId) + 1}`
}

function startTabRename(tab: TerminalTab) {
  renamingTabId.value = tab.localId
  renameDraft.value = tab.customTitle || tabTitle(tab)
  void nextTick(() => {
    const raw = renameInputRef.value
    const input = Array.isArray(raw) ? raw[0] : raw
    input?.focus()
    input?.select()
  })
}

function commitTabRename(tab: TerminalTab) {
  if (renamingTabId.value !== tab.localId) return
  const trimmed = renameDraft.value.trim()
  const autoTitle = pathBaseName(tab.cwd)
  tab.customTitle = trimmed && trimmed !== autoTitle ? trimmed : ''
  renamingTabId.value = null
  renameDraft.value = ''
  emitTerminalBindingSummary()
}

function cancelTabRename() {
  renamingTabId.value = null
  renameDraft.value = ''
}

function openTabContextMenu(tab: TerminalTab, event: MouseEvent) {
  const menuWidth = 204
  const menuHeight = 272
  const x = Math.min(Math.max(8, event.clientX), Math.max(8, window.innerWidth - menuWidth - 8))
  const y = Math.min(Math.max(8, event.clientY), Math.max(8, window.innerHeight - menuHeight - 8))
  tabContextMenu.value = { visible: true, x, y, tabId: tab.localId }
}

const contextMenuTabIndex = computed(() =>
  tabContextMenu.value.tabId
    ? tabs.value.findIndex(item => item.localId === tabContextMenu.value.tabId)
    : -1
)
const canCloseRightContextTabs = computed(() =>
  contextMenuTabIndex.value >= 0 && contextMenuTabIndex.value < tabs.value.length - 1
)
const canCloseOtherContextTabs = computed(() =>
  contextMenuTabIndex.value >= 0 && tabs.value.length > 1
)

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
  if (tabId) void duplicateTab(tabId)
}

function renameContextTab() {
  const tabId = tabContextMenu.value.tabId
  closeTabContextMenu()
  const tab = tabs.value.find(item => item.localId === tabId)
  if (tab) startTabRename(tab)
}

const contextTabUnlinked = computed(() =>
  tabContextMenu.value.tabId ? isTabUnlinked(tabContextMenu.value.tabId) : false
)

function toggleContextTabLink() {
  const tabId = tabContextMenu.value.tabId
  closeTabContextMenu()
  if (tabId) emit('toggle-tab-link', tabId)
}

function closeContextTab() {
  const tabId = tabContextMenu.value.tabId
  closeTabContextMenu()
  if (tabId) void closeTab(tabId)
}

async function closeTabsByIds(tabIds: string[]) {
  const removeSet = new Set(tabIds)
  if (removeSet.size === 0) return
  const removedTabs = tabs.value.filter(tab => removeSet.has(tab.localId))
  if (removedTabs.length === 0) return
  const previousActiveIndex = activeTabId.value
    ? tabs.value.findIndex(tab => tab.localId === activeTabId.value)
    : -1
  tabs.value = tabs.value.filter(tab => !removeSet.has(tab.localId))
  if (activeTabId.value && removeSet.has(activeTabId.value)) {
    const fallbackIndex = Math.min(Math.max(0, previousActiveIndex), tabs.value.length - 1)
    activeTabId.value = tabs.value[fallbackIndex]?.localId ?? null
  }
  emitTerminalBindingSummary()
  await Promise.all(removedTabs.map(tab => disposeTab(tab, true)))
  await nextTick()
  measureTabsOverflow()
  requestActiveTabFit()
  emitTerminalBindingSummary()
}

function closeRightContextTabs() {
  const index = contextMenuTabIndex.value
  closeTabContextMenu()
  if (index < 0 || index >= tabs.value.length - 1) return
  void closeTabsByIds(tabs.value.slice(index + 1).map(tab => tab.localId))
}

function closeOtherContextTabs() {
  const tabId = tabContextMenu.value.tabId
  closeTabContextMenu()
  if (!tabId) return
  void closeTabsByIds(tabs.value.filter(tab => tab.localId !== tabId).map(tab => tab.localId))
}

function closeAllContextTabs() {
  closeTabContextMenu()
  void closeTabsByIds(tabs.value.map(tab => tab.localId))
}

async function duplicateTab(tabId: string) {
  const tab = tabs.value.find(item => item.localId === tabId)
  await createTab(tab?.cwd || preferredCwd.value)
}

function syncTabCwd(tabId: string, path: string): boolean {
  const tab = tabs.value.find(item => item.localId === tabId)
  if (!tab) return false
  syncTabCwdToPath(tab, path)
  return true
}

function activateTabByIndex(index: number) {
  const target = tabs.value[index]
  if (!target) return
  activateTab(target.localId)
  target.terminal?.focus()
}

function getTabCwd(tabId: string) {
  return tabs.value.find(item => item.localId === tabId)?.cwd ?? ''
}

function hasPendingCwdSync(tabId: string) {
  return Boolean(tabs.value.find(item => item.localId === tabId)?.pendingCwdSync)
}

defineExpose({
  syncTabCwd,
  activateTabByIndex,
  duplicateTab,
  getTabCwd,
  hasPendingCwdSync,
  createTab
})

function pathBaseName(path: string) {
  const normalized = path.trim().replace(/[\\/]+$/, '')
  if (!normalized) return ''
  const parts = normalized.split(/[\\/]/).filter(Boolean)
  if (parts.length > 0) return parts[parts.length - 1]
  return normalized
}

function normalizeDirectoryPath(path: string) {
  const normalized = path.trim().replace(/\/{2,}/g, '/')
  return normalized.length > 1 ? normalized.replace(/\/+$/, '') : normalized
}
</script>
