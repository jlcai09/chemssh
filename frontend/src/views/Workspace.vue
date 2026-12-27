<template>
  <div
    ref="workspaceRef"
    class="workspace-view"
    :class="{ 'is-resizing': Boolean(activeResize), 'is-drag-upload': dragUploadActive }"
    :style="workspaceStyle"
    @dragenter="handleWorkspaceDragEnter"
    @dragover="handleWorkspaceDragOver"
    @dragleave="handleWorkspaceDragLeave"
    @drop="handleWorkspaceDrop"
  >
    <section ref="leftPaneRef" class="workspace-left">
      <div class="file-pane-tabbar" role="tablist" :aria-label="t('filePane.tabsLabel')">
        <button
          class="file-pane-tab is-companion"
          :class="{
            'is-active': isCompanionActive,
            'is-unlinked': !activeCompanionPane.linked,
            'is-drop-target': dragOverFileTabId === COMPANION_TAB_ID
          }"
          type="button"
          role="tab"
          :aria-selected="isCompanionActive"
          :title="companionTabTooltip"
          @click="switchToFileTab(COMPANION_TAB_ID)"
          @contextmenu.prevent="openFileTabContextMenu(COMPANION_TAB_ID, $event)"
          @dragover="handleFileTabDragOver(COMPANION_TAB_ID, activeCompanionPane.path, $event)"
          @dragleave="handleFileTabDragLeave(COMPANION_TAB_ID)"
          @drop="handleFileTabDrop(COMPANION_TAB_ID, activeCompanionPane.path, $event)"
        >
          <el-icon class="file-pane-tab-icon">
            <Link v-if="activeCompanionPane.linked" />
            <Unlock v-else />
          </el-icon>
          <span class="file-pane-tab-label">{{ companionTabTitle }}</span>
          <el-tooltip
            v-if="canPushToTerminal"
            :content="t('filePane.pushToTerminal')"
            placement="bottom"
            popper-class="chemssh-passive-tooltip"
            :enterable="false"
            :show-after="500"
          >
            <button
              class="file-pane-tab-sync"
              type="button"
              :aria-label="t('filePane.pushToTerminal')"
              @click.stop="syncActiveTerminalToFilePane"
            >
              <el-icon><Right /></el-icon>
            </button>
          </el-tooltip>
        </button>

        <div
          v-for="pane in pinnedPanes"
          :key="pane.id"
          class="file-pane-tab is-pinned"
          :class="{
            'is-active': !isCompanionActive && activeFileTabId === pane.id,
            'is-drop-target': dragOverFileTabId === pane.id,
            'is-dragging': draggingFileTabId === pane.id,
            'is-reorder-target': reorderTargetFileTabId === pane.id
          }"
          role="tab"
          tabindex="0"
          draggable="true"
          :aria-selected="!isCompanionActive && activeFileTabId === pane.id"
          :title="pane.path"
          @click="switchToFileTab(pane.id)"
          @auxclick.middle.prevent="handleClosePinnedTab(pane.id)"
          @contextmenu.prevent="openFileTabContextMenu(pane.id, $event)"
          @keydown.enter.prevent="switchToFileTab(pane.id)"
          @keydown.space.prevent="switchToFileTab(pane.id)"
          @dragstart="handleFileTabDragStart(pane.id, $event)"
          @dragover="handleFileTabDragOver(pane.id, pane.path, $event)"
          @dragleave="handleFileTabDragLeave(pane.id)"
          @drop="handleFileTabDrop(pane.id, pane.path, $event)"
          @dragend="handleFileTabDragEnd"
        >
          <el-icon class="file-pane-tab-icon">
            <FolderOpened v-if="!isCompanionActive && activeFileTabId === pane.id" />
            <Folder v-else />
          </el-icon>
          <span class="file-pane-tab-label">{{ pinnedTabTitle(pane) }}</span>
          <button
            class="file-pane-tab-close"
            type="button"
            :aria-label="t('filePane.closeTab')"
            @click.stop="handleClosePinnedTab(pane.id)"
          >
            <el-icon><Close /></el-icon>
          </button>
        </div>

        <div class="file-pane-tabbar-actions">
          <el-tooltip
            :content="t('filePane.newTab')"
            placement="bottom"
            popper-class="chemssh-passive-tooltip"
            :enterable="false"
            :show-after="500"
          >
            <button
              class="file-pane-tab-action"
              type="button"
              :aria-label="t('filePane.newTab')"
              @click="createIndependentFileTab"
            >
              <el-icon><Plus /></el-icon>
            </button>
          </el-tooltip>
        </div>
      </div>

      <div class="path-bar" :class="{ 'is-editing': editingPath }">
        <el-tooltip
          :content="t('filePane.goHome')"
          placement="bottom"
          popper-class="chemssh-passive-tooltip"
          :enterable="false"
          :show-after="500"
        >
          <button
            class="path-home-button"
            :class="{ 'is-active': Boolean(defaultDirectory) && normalizeComparablePath(currentPath) === normalizeComparablePath(defaultDirectory) }"
            type="button"
            :aria-label="t('filePane.goHome')"
            @click="goHomeDirectory"
          >
            <el-icon><House /></el-icon>
          </button>
        </el-tooltip>
        <el-popover
          trigger="click"
          placement="bottom-start"
          :width="280"
          popper-class="favorites-popper"
        >
          <template #reference>
            <button
              class="path-favorite-button"
              :class="{ 'is-starred': isCurrentPathFavorited }"
              type="button"
              :title="isCurrentPathFavorited ? t('favorites.starred') : t('favorites.title')"
              :aria-label="t('favorites.title')"
            >
              <el-icon>
                <StarFilled v-if="isCurrentPathFavorited" />
                <Star v-else />
              </el-icon>
            </button>
          </template>
          <div class="favorites-panel">
            <div class="favorites-panel-header">
              <strong>{{ t('favorites.title') }}</strong>
              <el-button
                v-if="currentPath"
                size="small"
                text
                :type="isCurrentPathFavorited ? 'warning' : 'primary'"
                @click="toggleFavoriteCurrentPath"
              >
                {{ isCurrentPathFavorited ? t('favorites.removeCurrent') : t('favorites.addCurrent') }}
              </el-button>
            </div>
            <div v-if="favoritePaths.length === 0" class="favorites-empty">
              {{ t('favorites.empty') }}
            </div>
            <div v-else class="favorites-list">
              <div
                v-for="fav in favoritePaths"
                :key="fav"
                class="favorites-item"
                :class="{
                  'is-current': normalizeComparablePath(fav) === normalizeComparablePath(currentPath),
                  'is-dragging': draggingFavoritePath === fav,
                  'is-reorder-before': reorderTargetFavorite?.path === fav && reorderTargetFavorite?.position === 'before',
                  'is-reorder-after': reorderTargetFavorite?.path === fav && reorderTargetFavorite?.position === 'after'
                }"
                draggable="true"
                @dragstart="handleFavoriteDragStart(fav, $event)"
                @dragover="handleFavoriteDragOver(fav, $event)"
                @dragleave="handleFavoriteDragLeave(fav)"
                @drop="handleFavoriteDrop(fav, $event)"
                @dragend="handleFavoriteDragEnd"
              >
                <span class="favorites-drag-handle" aria-hidden="true">⋮⋮</span>
                <button class="favorites-item-main" type="button" :title="fav" @click="openDirectory(fav)">
                  <span class="favorites-item-name">{{ pathLeafName(fav) || fav }}</span>
                  <span class="favorites-item-path">{{ formatRelativePathHint(fav) }}</span>
                </button>
                <el-tooltip :content="t('context.openInNewFileTab')" placement="top" popper-class="chemssh-passive-tooltip" :enterable="false" :show-after="500">
                  <button
                    class="favorites-item-action"
                    type="button"
                    :aria-label="t('context.openInNewFileTab')"
                    @click.stop="openFavoriteInFileTab(fav)"
                  >
                    <el-icon><FolderAdd /></el-icon>
                  </button>
                </el-tooltip>
                <button
                  class="favorites-item-action is-danger"
                  type="button"
                  :aria-label="t('favorites.remove')"
                  @click.stop="removeFavoritePath(fav)"
                >
                  <el-icon><Close /></el-icon>
                </button>
              </div>
            </div>
          </div>
        </el-popover>

        <el-input
          v-if="editingPath"
          ref="pathInputRef"
          v-model="pathInput"
          class="path-input"
          size="small"
          clearable
          spellcheck="false"
          @keyup.enter="submitPathEdit"
          @keyup.esc="cancelPathEdit"
          @blur="cancelPathEdit"
          @clear="openDirectory()"
        >
          <template #append>
            <el-tooltip :content="t('toolbar.go')" placement="bottom" popper-class="chemssh-passive-tooltip" :enterable="false" :show-after="500">
              <el-button :icon="ArrowRight" @mousedown.prevent @click="submitPathEdit" />
            </el-tooltip>
          </template>
        </el-input>

        <div
          v-else
          ref="breadcrumbRef"
          class="path-breadcrumb"
          :title="currentPath"
          @click="startPathEdit"
        >
          <template v-for="(segment, index) in pathBreadcrumbs" :key="segment.path">
            <span v-if="index > 0" class="path-breadcrumb-sep" aria-hidden="true">/</span>
            <button
              class="path-breadcrumb-segment"
              :class="{ 'is-current': index === pathBreadcrumbs.length - 1 }"
              type="button"
              :title="segment.path"
              @click.stop="openDirectory(segment.path)"
            >
              {{ segment.label }}
            </button>
          </template>
          <span v-if="pathBreadcrumbs.length === 0" class="path-breadcrumb-placeholder">{{ currentPath || '~' }}</span>
        </div>
        <el-tooltip :content="t('filePane.editPath')" placement="bottom" popper-class="chemssh-passive-tooltip" :enterable="false" :show-after="500">
          <button
            class="path-edit-button"
            type="button"
            :aria-label="t('filePane.editPath')"
            @click="startPathEdit"
          >
            <el-icon><EditPen /></el-icon>
          </button>
        </el-tooltip>

        <div class="path-link-controls">
          <el-tooltip
            v-if="isCompanionActive"
            :content="activeCompanionPane.linked ? t('filePane.linkedTooltip') : t('filePane.unlinkedTooltip')"
            placement="bottom"
            popper-class="chemssh-passive-tooltip"
            :enterable="false"
            :show-after="500"
          >
            <button
              class="path-link-button"
              :class="activeCompanionPane.linked ? 'is-linked' : 'is-unlinked'"
              type="button"
              :aria-pressed="activeCompanionPane.linked"
              :aria-label="activeCompanionPane.linked ? t('filePane.linkedLabel') : t('filePane.unlinkedLabel')"
              @click="toggleCompanionLink"
            >
              <el-icon>
                <Link v-if="activeCompanionPane.linked" />
                <Unlock v-else />
              </el-icon>
            </button>
          </el-tooltip>

          <el-tooltip
            v-if="isCompanionActive && !activeCompanionPane.linked && canPullFromTerminal"
            :content="t('filePane.pullFromTerminal')"
            placement="bottom"
            popper-class="chemssh-passive-tooltip"
            :enterable="false"
            :show-after="500"
          >
            <button
              class="path-link-button"
              type="button"
              :aria-label="t('filePane.pullFromTerminal')"
              @click="syncFilePaneToActiveTerminal"
            >
              <el-icon><Back /></el-icon>
            </button>
          </el-tooltip>

        </div>
      </div>

      <FileToolbar
        ref="fileToolbarRef"
        :selected-items="selectedItems"
        :can-go-back="canGoBack"
        :history-entries="directoryHistoryEntries"
        :show-hidden-files="showHiddenFiles"
        :filter-query="fileFilterQuery"
        filter-enabled
        @refresh="loadDirectory(currentPath, { refresh: true, syncTerminal: false })"
        @go-back="goBack"
        @history-select="openHistoryPath"
        @create-file="promptCreateFile"
        @mkdir="promptMkdir"
        @upload="handleUpload"
        @download="downloadSelected"
        @rename="promptRename"
        @delete="confirmDelete"
        @update:show-hidden-files="setShowHiddenFiles"
        @update:filter-query="value => (fileFilterQuery = value)"
      />

      <div class="file-table-shell" @click.capture="directoryRefresh.schedule" @contextmenu.capture="directoryRefresh.schedule">
        <FileTree
          ref="fileTreeRef"
          :items="visibleItems"
          :parent-path="listing?.parent"
          :selected-items="selectedItems"
          :loading="loadingFiles"
          :preview-providers="previewProviders"
          :system-icon-provider="launcherSystemIconProvider"
          :empty-notice="fileTreeEmptyNotice"
          @empty-action="openDefaultDirectory"
          @selection-change="handleSelectionChange"
          @context-menu="openFileContextMenu"
          @blank-context-menu="openBlankContextMenu"
          @move-items="handleMoveItems"
          @upload-drop="handleExternalUploadDrop"
          @upload-target-change="externalDropTargetPath = $event"
          @open="handleOpenItem"
          @delete="confirmDelete"
        />
      </div>
    </section>

    <div
      class="pane-splitter pane-splitter-vertical left-splitter"
      role="separator"
      :aria-label="t('resize.fileList')"
      tabindex="0"
      @pointerdown="startColumnResize('left', $event)"
      @dblclick="resetColumnLayout"
    />

    <section ref="mainPaneRef" class="workspace-main">
      <TerminalPanel
        ref="terminalPanelRef"
        class="workspace-terminal"
        workspace-mode
        :initial-cwd="terminalInitialPath"
        :workspace-root="systemInfo?.workspace_root"
        :allow-outside-root="systemInfo?.allow_outside_root"
        :current-file-manager-path="currentPath"
        :layout-version="terminalLayoutVersion"
        :transfer-upload-handler="handleTerminalTransferUpload"
        :defer-init="!workspacePreferencesReady"
        :initial-bindings="workspaceTerminalBindings"
        :workspace-follow-path="terminalCompanionFollowPath"
        @tab-cwd-change="handleTerminalTabCwdChange"
        @tab-command-done="handleTerminalTabCommandDone"
        @active-tab-change="handleActiveTerminalTabChange"
        @open-file-tab="handleOpenFileTabFromTerminal"
        @binding-summary-change="saveWorkspaceTerminalBindings"
      />
    </section>

    <div
      class="pane-splitter pane-splitter-vertical right-splitter"
      role="separator"
      :aria-label="t('resize.previewSide')"
      tabindex="0"
      @pointerdown="startColumnResize('right', $event)"
      @dblclick="resetColumnLayout"
    />

    <aside
      ref="sidePaneRef"
      class="workspace-side"
      :class="{ 'is-log-collapsed': logCollapsed }"
      :style="sideStyle"
    >
      <section class="side-work-panel">
        <div class="side-panel-tabbar">
          <button
            v-for="panel in workPanels"
            :key="panel.id"
            class="side-panel-tab"
            :class="{ 'is-active': panel.id === activeWorkPanelId }"
            type="button"
            draggable="true"
            @click="activeWorkPanelId = panel.id"
            @dragstart="onWorkPanelDragStart(panel.id, $event)"
            @dragover="onWorkPanelDragOver(panel.id, $event)"
            @drop="onWorkPanelDrop(panel.id, $event)"
          >
            <span>{{ panelTitle(panel) }}</span>
            <span v-if="panel.kind === 'queue' && queueTabBadge" class="side-panel-queue-badge">{{ queueTabBadge }}</span>
            <el-tooltip :content="t('panel.close')" placement="bottom" popper-class="chemssh-passive-tooltip" :enterable="false" :show-after="500">
              <el-button
                class="side-panel-close"
                :icon="Close"
                size="small"
                text
                @click.stop="closeWorkPanel(panel.id)"
              />
            </el-tooltip>
          </button>
          <el-dropdown trigger="click" @command="openWorkPanelCommand">
            <el-button class="side-panel-add" :icon="Plus" circle size="small" />
            <template #dropdown>
              <el-dropdown-menu>
                <el-dropdown-item command="builtin:preview">{{ t('preview.type.preview') }}</el-dropdown-item>
                <el-dropdown-item command="builtin:queue">{{ systemInfo?.scheduler?.toUpperCase() ?? t('queue.title') }}</el-dropdown-item>
                <el-dropdown-item
                  v-for="item in pluginPanelCommands"
                  :key="item.command"
                  :command="item.command"
                  divided
                >
                  {{ item.title }}
                </el-dropdown-item>
              </el-dropdown-menu>
            </template>
          </el-dropdown>
        </div>
        <div class="side-panel-body">
          <FilePreview
            v-show="activeWorkPanel?.kind === 'preview'"
            :file="preview"
            :ase-structure="asePreview"
            :mode="previewMode"
            :loading="previewLoading"
            :structure-candidate="structurePreviewCandidate"
            :image-candidate="isImageCandidate(previewCandidate)"
            :scientific-kind="scientificKind(previewCandidate)"
            :scientific-path="previewCandidate?.path ?? null"
            :image-url="previewImageUrl"
            :structure-error="previewError"
            :auto-open-settings="previewAutoOpenSettings"
            :auto-open-terminals="previewAutoOpenTerminals"
            :workspace-root="systemInfo?.workspace_root"
            :tabs="previewTabSummaries"
            :active-tab-id="activePreviewTabId"
            :initial-draft="activePreviewTab?.draft ?? null"
            :initial-editing="activePreviewTab?.editingEnabled ?? false"
            show-locate-action
            show-send-to-canvas
            @update:mode="setPreviewMode"
            @update:auto-open-settings="updatePreviewAutoOpenSettings"
            @refresh="refreshPreview"
            @save="savePreview"
            @select-tab="selectPreviewTab"
            @close-tab="closePreviewTab"
            @duplicate-tab="duplicatePreviewTab"
            @copy-path="copyPreviewTabPath"
            @close-right-tabs="closeRightPreviewTabs"
            @close-other-tabs="closeOtherPreviewTabs"
            @close-all-tabs="closeAllPreviewTabs"
            @reorder-tab="reorderPreviewTab"
            @draft-change="handlePreviewDraftChange"
            @locate-file="locatePreviewFile"
            @send-to-canvas="sendPreviewPathToCanvas"
            @dragover="handlePreviewDragOver"
            @drop="handlePreviewDrop"
          />
          <QueueStatus
            v-if="activeWorkPanel?.kind === 'queue'"
            class="side-queue"
            workspace-actions
            :initial-interval="60"
            :workspace-root="systemInfo?.workspace_root"
            @open-workdir="openQueueWorkdir"
            @open-workdir-terminal="openQueueWorkdirTerminal"
            @open-workdir-file-tab="openQueueWorkdirFileTab"
            @tail-job-log="handleTailJobLog"
          />
          <iframe
            v-else-if="activeWorkPanel?.kind === 'plugin'"
            class="plugin-panel-frame"
            :src="activeWorkPanel.assetUrl"
            :title="activeWorkPanel.title"
            @load="handlePluginFrameLoad($event, activeWorkPanel)"
          />
          <div v-if="!activeWorkPanel" class="empty-state">
            <el-empty :description="t('panel.empty')" />
          </div>
        </div>
      </section>

      <div
        class="pane-splitter pane-splitter-horizontal side-splitter"
        role="separator"
        :aria-label="t('resize.queueLog')"
        tabindex="0"
        @pointerdown="startSideResize"
        @dblclick="resetSideLayout"
      />

      <LogViewer
        ref="logViewerRef"
        v-model:collapsed="logCollapsed"
        class="side-log"
        collapsible
        :path="logPath"
        :initial-lines="workspaceTailLines"
        @lines-change="setWorkspaceTailLines"
      />
    </aside>

    <div v-if="dragUploadActive && !externalDropTargetPath" class="workspace-drop-overlay" aria-live="polite">
      <el-icon><UploadFilled /></el-icon>
      <span>{{ t('file.dropUpload') }}</span>
    </div>

    <div
      v-if="uploadState.active"
      class="upload-progress-widget"
      :class="{ 'is-open': uploadProgressOpen }"
      @mouseenter="uploadProgressOpen = true"
      @mouseleave="uploadProgressOpen = false"
    >
      <button
        class="upload-progress-orb"
        type="button"
        :aria-label="t('upload.progress')"
        @focus="uploadProgressOpen = true"
        @blur="uploadProgressOpen = false"
      >
        <span class="upload-progress-ring" />
        <span class="upload-progress-value">{{ uploadPercent }}%</span>
      </button>
      <div v-if="uploadProgressOpen" class="upload-progress-panel" role="status">
        <div class="upload-progress-title">{{ t('upload.progress') }}</div>
        <div class="upload-progress-file" :title="uploadState.currentFile">{{ uploadState.currentFile }}</div>
        <div class="upload-progress-bar" aria-hidden="true">
          <span :style="{ width: `${uploadPercent}%` }" />
        </div>
        <div class="upload-progress-meta">
          <span>{{ uploadPercent }}%</span>
          <span>{{ uploadSpeedLabel }}</span>
          <span>{{ uploadState.done }}/{{ uploadState.totalFiles }}</span>
        </div>
      </div>
    </div>

    <Teleport to="body">
      <div v-if="uploadConflictDialog.visible" class="upload-conflict-backdrop">
        <div class="upload-conflict-dialog" role="dialog" aria-modal="true">
          <div class="upload-conflict-title">
            {{
              uploadConflictDialog.mode === 'copy'
                ? t('copy.conflictTitle')
                : uploadConflictDialog.mode === 'move'
                  ? t('move.conflictTitle')
                  : t('upload.conflictTitle')
            }}
          </div>
          <p>
            {{
              uploadConflictDialog.mode === 'copy'
                ? t('copy.conflictMessage', { name: uploadConflictDialog.name })
                : uploadConflictDialog.mode === 'move'
                  ? t('move.conflictMessage', { name: uploadConflictDialog.name })
                  : t('upload.conflictMessage', { name: uploadConflictDialog.name })
            }}
          </p>
          <label class="upload-conflict-apply">
            <input v-model="uploadConflictDialog.applyAll" type="checkbox" />
            <span>{{ t('upload.applyAll') }}</span>
          </label>
          <div class="upload-conflict-actions">
            <el-button type="primary" @click="chooseUploadConflict('overwrite')">{{ t('upload.overwrite') }}</el-button>
            <el-button @click="chooseUploadConflict('skip')">{{ t('upload.skip') }}</el-button>
            <el-button @click="chooseUploadConflict('suffix')">{{ t('upload.renameNew') }}</el-button>
            <el-button @click="chooseUploadConflict('cancel')">{{ t('common.cancel') }}</el-button>
          </div>
        </div>
      </div>

      <FileContextMenu v-if="contextMenu.visible && contextMenu.item" :x="contextMenu.x" :y="contextMenu.y">
        <button
          v-if="contextMenu.item && isStructureBundleDirectory(contextMenu.item)"
          class="context-menu-item"
          type="button"
          role="menuitem"
          @click="openContextAsFolder"
        >
          <el-icon><FolderOpened /></el-icon>
          <span>{{ t('context.openAsFolder') }}</span>
          <span />
        </button>
        <button
          v-if="contextMenu.item && contextMenu.item.type === 'directory'"
          class="context-menu-item"
          type="button"
          role="menuitem"
          @click="openContextInNewFileTab"
        >
          <el-icon><FolderAdd /></el-icon>
          <span>{{ t('context.openInNewFileTab') }}</span>
          <span />
        </button>
        <button
          v-if="contextMenu.item"
          class="context-menu-item"
          type="button"
          role="menuitem"
          @click="sendContextItemToCanvas"
        >
          <el-icon><Grid /></el-icon>
          <span>{{ t('canvas.sendToCanvas') }}</span>
          <span />
        </button>
        <FileOpenActions
          v-if="contextMenu.item.type === 'file'"
          :item="contextMenu.item"
          :capabilities="launcherBridgeCapabilities"
          @close="closeContextMenu"
          @preview="(item, editText) => previewFile(item, { editText })"
        />
        <button class="context-menu-item" type="button" role="menuitem" @click="copyContextPath">
          <el-icon><CopyDocument /></el-icon>
          <span>{{ t('context.copyPath') }}</span>
          <span />
        </button>
        <FileContextSubmenu v-if="contextMenu.item?.type === 'file'">
          <template #label>
            <el-icon><Promotion /></el-icon>
            <span>{{ t('context.submitQueue') }}</span>
            <el-icon class="submenu-arrow"><ArrowRight /></el-icon>
          </template>
          <button class="context-menu-item" type="button" role="menuitem" @click="submitContextJob('qsub')">
            qsub
          </button>
          <button class="context-menu-item" type="button" role="menuitem" @click="submitContextJob('sbatch')">
            sbatch
          </button>
        </FileContextSubmenu>
        <span class="context-menu-separator" role="separator" />
        <button class="context-menu-item" type="button" role="menuitem" @click="copyContextItems">
          <el-icon><CopyDocument /></el-icon>
          <span>{{ t('context.copy') }}</span>
          <span />
        </button>
        <FileContextSubmenu v-if="archiveFormats.length > 0">
          <template #label>
            <el-icon><Files /></el-icon>
            <span>{{ t('context.compress') }}</span>
            <el-icon class="submenu-arrow"><ArrowRight /></el-icon>
          </template>
          <button
            v-for="format in archiveFormats"
            :key="format"
            class="context-menu-item"
            type="button"
            role="menuitem"
            @click="compressSelection(format)"
          >
            <el-icon><Files /></el-icon>
            <span>{{ t('context.compressAs', { format }) }}</span>
            <span />
          </button>
        </FileContextSubmenu>
        <button
          class="context-menu-item"
          type="button"
          role="menuitem"
          :disabled="!canExtractSelection"
          @click="extractSelection"
        >
          <el-icon><FolderOpened /></el-icon>
          <span>{{ t('context.extract') }}</span>
          <span />
        </button>
        <button
          class="context-menu-item"
          type="button"
          role="menuitem"
          :disabled="selectedItems.length !== 1"
          @click="renameContextItem"
        >
          <el-icon><EditPen /></el-icon>
          <span>{{ t('context.rename') }}</span>
          <span />
        </button>
        <button class="context-menu-item is-danger" type="button" role="menuitem" @click="deleteContextItems">
          <el-icon><Delete /></el-icon>
          <span>{{ t('context.delete') }}</span>
          <span />
        </button>
      </FileContextMenu>

      <FileContextMenu v-if="contextMenu.visible && contextMenu.blank" :x="contextMenu.x" :y="contextMenu.y">
        <button class="context-menu-item" type="button" role="menuitem" @click="selectAllFromMenu">
          <el-icon><Select /></el-icon>
          <span>{{ t('context.selectAll') }}</span>
          <span />
        </button>
        <button class="context-menu-item" type="button" role="menuitem" @click="refreshFromMenu">
          <el-icon><Refresh /></el-icon>
          <span>{{ t('context.refresh') }}</span>
          <span />
        </button>
        <button
          class="context-menu-item"
          type="button"
          role="menuitem"
          :disabled="!hasFileClipboard"
          @click="pasteFromMenu"
        >
          <el-icon><DocumentCopy /></el-icon>
          <span>{{ t('context.paste') }}</span>
          <span />
        </button>
        <span class="context-menu-separator" role="separator" />
        <button class="context-menu-item" type="button" role="menuitem" @click="copyFolderPathFromMenu">
          <el-icon><CopyDocument /></el-icon>
          <span>{{ t('context.copyFolderPath') }}</span>
          <span />
        </button>
        <span class="context-menu-separator" role="separator" />
        <FileContextSubmenu>
          <template #label>
            <el-icon><Plus /></el-icon>
            <span>{{ t('context.new') }}</span>
            <el-icon class="submenu-arrow"><ArrowRight /></el-icon>
          </template>
          <button class="context-menu-item" type="button" role="menuitem" @click="newFolderFromMenu">
            <el-icon><FolderOpened /></el-icon>
            <span>{{ t('context.newFolder') }}</span>
            <span />
          </button>
          <button class="context-menu-item" type="button" role="menuitem" @click="newFileFromMenu">
            <el-icon><Document /></el-icon>
            <span>{{ t('context.newFile') }}</span>
            <span />
          </button>
        </FileContextSubmenu>
      </FileContextMenu>

      <FileContextMenu v-if="fileTabContextMenu.visible && fileTabContextMenu.tabId" :x="fileTabContextMenu.x" :y="fileTabContextMenu.y">
        <button class="context-menu-item" type="button" role="menuitem" @click="duplicateContextFileTab">
          <el-icon><CopyDocument /></el-icon>
          <span>{{ t('tabMenu.duplicate') }}</span>
          <span />
        </button>
        <span class="context-menu-separator" role="separator" />
        <button
          class="context-menu-item is-danger"
          type="button"
          role="menuitem"
          :disabled="!canCloseContextFileTab"
          @click="closeContextFileTab"
        >
          <el-icon><Close /></el-icon>
          <span>{{ t('tabMenu.close') }}</span>
          <span />
        </button>
        <button
          class="context-menu-item"
          type="button"
          role="menuitem"
          :disabled="!canCloseRightContextFileTabs"
          @click="closeRightContextFileTabs"
        >
          <span />
          <span>{{ t('tabMenu.closeRight') }}</span>
          <span />
        </button>
        <button
          class="context-menu-item"
          type="button"
          role="menuitem"
          :disabled="!canCloseOtherContextFileTabs"
          @click="closeOtherContextFileTabs"
        >
          <span />
          <span>{{ t('tabMenu.closeOthers') }}</span>
          <span />
        </button>
        <button
          class="context-menu-item is-danger"
          type="button"
          role="menuitem"
          :disabled="pinnedPanes.length === 0"
          @click="closeAllContextFileTabs"
        >
          <span />
          <span>{{ t('tabMenu.closeAll') }}</span>
          <span />
        </button>
      </FileContextMenu>
    </Teleport>
  </div>
</template>

<script setup lang="ts">
import FileContextMenu from '../components/FileContextMenu.vue'
import FileOpenActions from '../components/FileOpenActions.vue'
import FileContextSubmenu from '../components/FileContextSubmenu.vue'
import { preloadStructureViewerModules } from '../viewer/loadViewer'
import { computed, nextTick, onBeforeUnmount, onMounted, ref, watch } from 'vue'
import { storeToRefs } from 'pinia'
import { ElMessage, ElMessageBox } from 'element-plus'
import {
  ArrowRight,
  Back,
  Close,
  CopyDocument,
  Delete,
  Document,
  DocumentCopy,
  EditPen,
  Files,
  Folder,
  FolderAdd,
  FolderOpened,
  Grid,
  House,
  Link,
  Plus,
  Promotion,
  Refresh,
  Right,
  Select,
  Star,
  StarFilled,
  Unlock,
  UploadFilled
} from '@element-plus/icons-vue'
import {
  canExtractName,
  compressPaths,
  copyPaths,
  deletePath,
  downloadArchive,
  extractArchive,
  getArchiveTools,
  listFiles,
  makeDirectory,
  movePaths,
  readFile,
  readImage,
  renamePath,
  writeFile,
  type ArchiveFormat,
  type ArchiveTools,
  type DirectoryListing,
  type FileItem,
  type FileReadResponse
} from '../api/files'
import { ApiError, apiUrl, downloadUrl, getAuthToken, request } from '../api/http'
import { apiErrorMessage, localizeBackendMessage } from '../api/apiMessages'
import {
  configureClientPreferencesScope,
  getClientPreferences,
  loadClientPreferencesState,
  saveClientPreferencesPatch
} from '../api/clientPreferences'
import { hasChemSSHFileDrag, readChemSSHFileDrag } from '../api/fileDrag'
import { copyApiErrorMessage, moveApiErrorMessage, prepareMoveEntries } from '../api/fileMove'
import {
  providerMatchesItem,
  validatePluginPreviewProvider,
  type FilePreviewProvider,
  type PreviewProbeResponse
} from '../api/filePreviewProviders'
import { isBinaryStructureFile, isImagePreviewItem, isStructureBundleDirectory, isStructurePreviewItem, isTailCandidate, scientificPreviewKind } from '../api/fileTypes'
import {
  defaultPreviewAutoOpenSettings,
  findAutoOpenCandidate,
  normalizePreviewAutoOpenSettings,
  toPreviewAutoOpenPreferences,
  type PreviewAutoOpenSettings,
  type PreviewAutoOpenTerminalOption
} from '../api/previewAutoOpen'
import { submitJob, type SubmitCommand } from '../api/jobs'
import {
  isPathInsideWorkspace,
  launcherFileIconUrl,
  loadLauncherBridgeCapabilities,
  parentDirectoryPath,
  type LauncherBridgeCapabilities,
  type LauncherBridgeSyncEvent
} from '../api/launcherBridge'
import { activatePlugin, deactivatePlugin, listPlugins, type PluginManifest } from '../api/plugins'
import {
  confirmLargePreview,
  isLargePreviewError,
  normalizeTextLineEndings,
  previewApiErrorMessage
} from '../api/previewUtils'
import { ASE_STRUCTURE_SOURCE, readFrequencyPreview, readVolumePreview, readStructurePreview } from '../api/structures'
import {
  collectDropUploadEntries,
  hasFileDrag,
  joinDisplayPath,
  SAFE_UPLOAD_SEGMENT_RE,
  setUploadDropEffect,
  type UploadConflictResolution
} from '../api/uploadEntries'
import {
  createWorkspaceScope,
  sanitizeTerminalTabs,
  workspacePathOrRoot
} from '../api/workspaceScope'
import type { AsePreviewResponse, StructureSource } from '../types/structure'
import type { CanvasTerminalTabBinding } from '../types/canvasBoard'
import type { QueueItem } from '../api/queue'
import FilePreview, { type PreviewTabItem } from '../components/FilePreview.vue'
import FileToolbar from '../components/FileToolbar.vue'
import FileTree from '../components/FileTree.vue'
import LogViewer from '../components/LogViewer.vue'
import QueueStatus from '../components/QueueStatus.vue'
import TerminalPanel from '../components/terminal/TerminalPanel.vue'
import { t } from '../i18n'
import {
  buildPathBreadcrumbs,
  COMPANION_TAB_ID,
  normalizeComparablePath,
  pathLeafName,
  useWorkspaceFilePanes,
  type FilePaneContext
} from '../composables/useWorkspaceFilePanes'
import { useWorkspaceLayout } from '../composables/useWorkspaceLayout'
import { checkPreviewOnOpen, loadedDraft, recordPreviewVersion, type TrackedPreview } from '../utils/previewFreshness'
import { resetPreviewVersion, usePreviewMonitor } from '../composables/usePreviewMonitor'
import { createDirectoryRefresh, restoreSelection } from '../utils/directoryRefresh'
import { useWorkspaceUpload } from '../composables/useWorkspaceUpload'
import { fileClipboardItems, hasFileClipboard, setFileClipboard } from '../stores/fileClipboard'
import { queueJobsSnapshot } from '../stores/queueJobs'
import { useSystemStore } from '../stores/system'
import { scheduleViewerWarmup } from '../viewer/loadViewer'

type OpenPathRequest = {
  path: string
  id: number
}

const props = defineProps<{
  openPathRequest?: OpenPathRequest | null
}>()

const emit = defineEmits<{
  'send-to-canvas': [payload: {
    kind: 'file-manager' | 'preview'
    path: string
    previewType?: string | null
    format?: string | null
  }]
}>()

const systemStore = useSystemStore()
const { systemInfo: systemStoreInfo, syncEvents: systemStoreSyncEvents } = storeToRefs(systemStore)
const systemInfo = computed(() => systemStoreInfo.value)
const syncEvents = computed(() => systemStoreSyncEvents.value)
const defaultDirectory = computed(() => systemInfo.value?.workspace_root ?? '')

const {
  companionPanes,
  pinnedPanes,
  activeTerminalTabId,
  activeFileTabId,
  activeCompanionPane,
  activePane,
  isCompanionActive,
  currentPath,
  listing,
  directoryLoadError,
  directoryHistory,
  selectedItems,
  selectedItem,
  ensureCompanionPane,
  nextPaneRequestSerial,
  isCurrentPaneRequest,
  syncActiveMirrorsFromPane,
  captureActivePaneViewState,
  setActiveSelection,
  applyPaneListing,
  applyPaneError,
  markPathStale,
  openPinnedTab,
  closePinnedTab,
  closePinnedTabs,
  reorderPinnedTab,
  selectFileTab,
  pruneCompanionPanes,
  hydratePinnedTabs,
  exportPinnedTabPreferences
} = useWorkspaceFilePanes(defaultDirectory)

const pathInput = ref('')
const editingPath = ref(false)
const pathInputRef = ref<{ focus: () => void; select: () => void } | null>(null)
const breadcrumbRef = ref<HTMLElement | null>(null)
const fileToolbarRef = ref<{ focusFilter: () => void } | null>(null)
const fileTreeRef = ref<{ getScrollTop: () => number; setScrollTop: (top: number) => void } | null>(null)
const logViewerRef = ref<{ lockToPath: (path: string, options?: { autoRefresh?: boolean }) => void; unlock: () => void; refresh: () => Promise<void> } | null>(null)
const fileFilterQuery = ref('')
const favoritePaths = ref<string[]>([])
const MAX_PREVIEW_TABS = 12

type PreviewTabRecord = TrackedPreview & {
  id: string
  name: string
  item: FileItem | null
  file: FileReadResponse | null
  imageUrl: string | null
  aseStructure: AsePreviewResponse | null
  mode: PreviewMode
  draft: string | null
  dirty: boolean
  editingEnabled: boolean
  previewError: string | null
  structureSource: StructureSource
}

const previewTabs = ref<PreviewTabRecord[]>([])
usePreviewMonitor(() => previewTabs.value)
const activePreviewTabId = ref<string | null>(null)
const activePreviewTab = computed(() =>
  previewTabs.value.find(tab => tab.id === activePreviewTabId.value) ?? null
)
const previewTabSummaries = computed<PreviewTabItem[]>(() => {
  const nameCounts = new Map<string, number>()
  for (const tab of previewTabs.value) {
    nameCounts.set(tab.name, (nameCounts.get(tab.name) ?? 0) + 1)
  }
  return previewTabs.value.map(tab => {
    const duplicate = (nameCounts.get(tab.name) ?? 0) > 1
    const parent = parentDirectoryPath(tab.path)
    return {
      id: tab.id,
      path: tab.path,
      name: tab.name,
      parentHint: duplicate && parent ? pathLeafName(parent) : '',
      dirty: tab.dirty,
      externalChanged: tab.externalChanged,
      mode: tab.mode
    }
  })
})

const queueTabBadge = computed(() => {
  const jobs = queueJobsSnapshot.value
  if (!jobs.length) return ''
  let running = 0
  let pending = 0
  for (const job of jobs) {
    const state = job.state.toUpperCase()
    if (state.includes('RUN') || state === 'R') running += 1
    else if (state.includes('PEND') || state === 'PD' || state === 'Q') pending += 1
  }
  const parts: string[] = []
  if (running > 0) parts.push(`${running}R`)
  if (pending > 0) parts.push(`${pending}P`)
  return parts.join('·')
})

const isCurrentPathFavorited = computed(() => {
  const cur = normalizeComparablePath(currentPath.value)
  if (!cur) return false
  return favoritePaths.value.some(path => normalizeComparablePath(path) === cur)
})
const terminalPanelRef = ref<{
  syncTabCwd: (tabId: string, path: string) => boolean
  activateTabByIndex: (index: number) => void
  duplicateTab: (tabId: string) => Promise<void>
  getTabCwd: (tabId: string) => string
  hasPendingCwdSync: (tabId: string) => boolean
  createTab: (cwd?: string) => Promise<void>
} | null>(null)
const terminalTabBindingsSummary = ref<CanvasTerminalTabBinding[]>([])
const dragOverFileTabId = ref<string | null>(null)
const showHiddenFiles = ref(false)
const workspaceTailLines = ref(20)
const logCollapsed = ref(false)
const preview = ref<FileReadResponse | null>(null)
const previewImageUrl = ref<string | null>(null)
const asePreview = ref<AsePreviewResponse | null>(null)
const previewMode = ref<PreviewMode>('text')
const previewCandidate = ref<FileItem | null>(null)
const previewError = ref<string | null>(null)
const previewAutoOpenSettings = ref<PreviewAutoOpenSettings>(defaultPreviewAutoOpenSettings())
const previewAutoOpenTerminals = ref<PreviewAutoOpenTerminalOption[]>([])
let lastAutoOpenDirectory: string | null = null
let autoOpenRequestSerial = 0
const paneLoadingRequests = ref(new Map<string, number>())
const loadingFiles = computed(() => paneLoadingRequests.value.has(activePane.value.id))
const previewLoading = ref(false)
const dragUploadDepth = ref(0)
const externalDropTargetPath = ref<string | null>(null)
const forcedLargeTextPreviews = new Set<string>()
const forcedLargeStructurePreviews = new Set<string>()
const forcedLargeImagePreviews = new Set<string>()

type WorkPanelKind = 'preview' | 'queue' | 'plugin'
type PreviewMode = 'structure' | 'text' | 'image' | 'frequencies' | 'volume'
type WorkPanel = {
  id: string
  kind: WorkPanelKind
  title: string
  pluginId?: string
  panelId?: string
  assetUrl?: string
  apiBase?: string
}
type ContextMenuState = {
  visible: boolean
  x: number
  y: number
  // `blank` marks the directory-level menu opened on empty space; `item` is
  // null in that mode.
  blank: boolean
  item: FileItem | null
}

const workspaceRef = ref<HTMLElement | null>(null)
const leftPaneRef = ref<HTMLElement | null>(null)
const mainPaneRef = ref<HTMLElement | null>(null)
const sidePaneRef = ref<HTMLElement | null>(null)
const workPanels = ref<WorkPanel[]>([
  { id: 'builtin:preview', kind: 'preview', title: t('preview.type.preview') },
  { id: 'builtin:queue', kind: 'queue', title: t('queue.title') }
])
const activeWorkPanelId = ref('builtin:preview')
const pluginManifests = ref<PluginManifest[]>([])
const previewProviders = ref<FilePreviewProvider[]>([])
const currentStructureSource = ref<StructureSource>(ASE_STRUCTURE_SOURCE)
const launcherBridgeCapabilities = ref<LauncherBridgeCapabilities | null>(null)
const contextMenu = ref<ContextMenuState>({
  visible: false,
  x: 0,
  y: 0,
  blank: false,
  item: null
})
let previewRequestSerial = 0
let pendingPreviewPath: string | null = null
let structurePreviewAbortController: AbortController | null = null
let mounted = false
let initialized = false
const workspacePreferencesReady = ref(false)
const workspacePreferencesVersion = ref(0)


const dragUploadActive = computed(() => dragUploadDepth.value > 0)
const canGoBack = computed(() => directoryHistory.value.length > 0)
const directoryHistoryEntries = computed(() => directoryHistory.value.map(path => ({
  path,
  label: directoryHistoryLabel(path)
})))

const terminalInitialPath = computed(() => workspacePathOrRoot(currentPath.value, systemInfo.value?.workspace_root, systemInfo.value?.allow_outside_root))
const pathBreadcrumbs = computed(() => buildPathBreadcrumbs(currentPath.value, systemInfo.value?.workspace_root))
const activeTerminalSummary = computed(() =>
  terminalTabBindingsSummary.value.find(tab => tab.tabId === activeTerminalTabId.value) ??
  terminalTabBindingsSummary.value.find(tab => tab.active) ??
  null
)
const activeTerminalCwd = computed(() => activeTerminalSummary.value?.cwd ?? '')
const companionTabTitle = computed(() => {
  const activeTab = activeTerminalSummary.value
  if (activeTab?.customTitle) return activeTab.customTitle
  if (activeTab?.title) return activeTab.title
  return pathLeafName(activeCompanionPane.value.path || currentPath.value) || t('filePane.companionTab')
})
const companionTabTooltip = computed(() => {
  const path = activeCompanionPane.value.path || currentPath.value
  const stateLabel = activeCompanionPane.value.linked ? t('filePane.linkedLabel') : t('filePane.unlinkedLabel')
  return path ? `${companionTabTitle.value} (${stateLabel})\n${path}` : `${companionTabTitle.value} (${stateLabel})`
})
const canPullFromTerminal = computed(() => {
  const termCwd = normalizeComparablePath(activeTerminalCwd.value)
  const panePath = normalizeComparablePath(currentPath.value)
  return Boolean(termCwd) && termCwd !== panePath
})
const canPushToTerminal = computed(() => {
  const tabId = activeTerminalTabId.value
  const panePath = normalizeComparablePath(currentPath.value)
  if (!tabId || !panePath) return false
  const terminalHasPendingSync = Boolean(terminalPanelRef.value?.hasPendingCwdSync(tabId))
  return terminalHasPendingSync || normalizeComparablePath(activeTerminalCwd.value) !== panePath
})

// The tree is empty whenever a directory fails to load, so replace the blank
// pane with a warning and a one-click way back to the configured root.
const fileTreeEmptyNotice = computed(() => {
  const error = directoryLoadError.value
  if (!error) return null
  // An empty requested path means "configured root", so there is nowhere else to go.
  const failedPath = error.path || defaultDirectory.value
  const canReturnToDefault = Boolean(defaultDirectory.value) && failedPath !== defaultDirectory.value
  return {
    title: error.code === 'DIRECTORY_NOT_FOUND' ? t('file.directoryMissing') : t('message.directoryLoadFailed'),
    description: error.message,
    actionLabel: canReturnToDefault ? t('file.backToDefaultDirectory') : undefined
  }
})

const launcherSystemIconProvider = computed(() => ({
  enabled: Boolean(
    launcherBridgeCapabilities.value?.enabled &&
    launcherBridgeCapabilities.value.features.system_icons &&
    launcherBridgeCapabilities.value.endpoints.icon
  ),
  iconUrl: (item: FileItem) => launcherFileIconUrl(item, 16)
}))

const {
  activeResize,
  leftPaneWidth,
  sidePaneWidth,
  sideQueueHeight,
  terminalLayoutVersion,
  workspaceStyle,
  sideStyle,
  startColumnResize,
  startSideResize,
  resetColumnLayout,
  resetSideLayout,
  notifyTerminalLayoutChanged,
  stopResize
} = useWorkspaceLayout(workspaceRef, leftPaneRef, sidePaneRef, saveWorkspacePreferences, closeContextMenu)

const {
  uploadState,
  uploadConflictDialog,
  uploadProgressOpen,
  uploadPercent,
  uploadSpeedLabel,
  handleUpload,
  handleUploadEntries,
  handleTerminalTransferUpload,
  promptUploadConflict,
  promptMoveConflict,
  promptCopyConflict,
  chooseUploadConflict
} = useWorkspaceUpload(currentPath, () => loadDirectory(currentPath.value, { refresh: true, syncTerminal: false }))

const workspaceTerminalBindings = computed<CanvasTerminalTabBinding[]>(() => {
  void workspacePreferencesVersion.value
  const tabs = getClientPreferences().terminal?.tabs
  if (!Array.isArray(tabs)) return []
  const workspaceRoot = systemInfo.value?.workspace_root ?? ''
  const normalized: CanvasTerminalTabBinding[] = tabs.flatMap(item => {
    if (!item || typeof item !== 'object') return []
    const binding = item as Partial<CanvasTerminalTabBinding>
    if (typeof binding.tabId !== 'string') return []
    return [{
      tabId: binding.tabId,
      title: typeof binding.title === 'string' ? binding.title : '',
      ...(typeof binding.customTitle === 'string' && binding.customTitle.trim() ? { customTitle: binding.customTitle.trim() } : {}),
      cwd: typeof binding.cwd === 'string' ? binding.cwd : '',
      syncMode: binding.syncMode === 'follow' || binding.syncMode === 'bidirectional' ? binding.syncMode : 'off',
      boundFileManagerId: typeof binding.boundFileManagerId === 'string' ? binding.boundFileManagerId : null,
      active: binding.active === true,
      ...(typeof binding.filePanePath === 'string' && binding.filePanePath ? { filePanePath: binding.filePanePath } : {}),
      ...(typeof binding.filePaneLinked === 'boolean' ? { filePaneLinked: binding.filePaneLinked } : {})
    }]
  })
  return sanitizeTerminalTabs(normalized, workspaceRoot, systemInfo.value?.allow_outside_root) ?? []
})

function persistWorkspaceTerminalBindings(summary = terminalTabBindingsSummary.value) {
  if (!workspacePreferencesReady.value || summary.length === 0) return
  const enriched: CanvasTerminalTabBinding[] = summary.map(item => {
    const pane = companionPanes.value[item.tabId]
    return {
      ...item,
      ...(pane?.path ? { filePanePath: pane.path } : {}),
      filePaneLinked: pane ? pane.linked : true
    }
  })
  const tabs = sanitizeTerminalTabs(enriched, systemInfo.value?.workspace_root ?? '', systemInfo.value?.allow_outside_root) ?? []
  void saveClientPreferencesPatch({
    version: 1,
    terminal: { tabs }
  }).catch(() => undefined)
}

function saveWorkspaceTerminalBindings(summary: CanvasTerminalTabBinding[]) {
  terminalTabBindingsSummary.value = summary
  const savedMap = new Map(workspaceTerminalBindings.value.map(tab => [tab.tabId, tab]))
  const aliveIds = new Set<string>()
  for (const item of summary) {
    aliveIds.add(item.tabId)
    if (!companionPanes.value[item.tabId]) {
      const saved = savedMap.get(item.tabId)
      const initialPanePath = saved?.filePanePath || item.cwd || defaultDirectory.value
      const initialLinked = saved?.filePaneLinked ?? true
      ensureCompanionPane(item.tabId, initialPanePath, initialLinked)
    }
  }
  pruneCompanionPanes(aliveIds)
  previewAutoOpenTerminals.value = previewAutoOpenTerminalOptions(summary)
  maybeAutoOpenFromTerminalBindings(summary)
  persistWorkspaceTerminalBindings(summary)
}

function previewAutoOpenTerminalOptions(bindings: CanvasTerminalTabBinding[]): PreviewAutoOpenTerminalOption[] {
  return bindings
    .filter(binding => Boolean(binding.cwd) && (systemInfo.value?.allow_outside_root || isPathInsideWorkspace(binding.cwd, systemInfo.value?.workspace_root)))
    .map(binding => ({
      tabId: binding.tabId,
      title: binding.title,
      cwd: binding.cwd,
      active: binding.active
    }))
}

function terminalPathForAutoOpen(
  settings: PreviewAutoOpenSettings,
  terminals: PreviewAutoOpenTerminalOption[]
) {
  if (settings.source === 'active-terminal') return terminals.find(tab => tab.active)?.cwd ?? ''
  if (settings.source === 'terminal') return terminals.find(tab => tab.tabId === settings.terminalTabId)?.cwd ?? ''
  return ''
}

function savePreviewAutoOpenSettings(settings: PreviewAutoOpenSettings) {
  void saveClientPreferencesPatch({
    version: 1,
    preview: { autoOpen: toPreviewAutoOpenPreferences(settings) }
  }).catch(() => undefined)
}

function updatePreviewAutoOpenSettings(settings: PreviewAutoOpenSettings) {
  const previous = previewAutoOpenSettings.value
  previewAutoOpenSettings.value = settings
  savePreviewAutoOpenSettings(settings)
  const sourceChanged =
    previous.enabled !== settings.enabled ||
    previous.source !== settings.source ||
    previous.terminalTabId !== settings.terminalTabId
  if (!settings.enabled) {
    lastAutoOpenDirectory = null
    return
  }
  if (sourceChanged) {
    lastAutoOpenDirectory = null
    autoOpenFromActiveSource()
  }
}

function autoOpenFromActiveSource() {
  const settings = normalizePreviewAutoOpenSettings(previewAutoOpenSettings.value)
  if (!settings.enabled) return
  if (settings.source === 'file-manager') {
    if (listing.value && listing.value.path === currentPath.value) {
      maybeAutoOpenFromItems(currentPath.value, listing.value.items)
    }
    return
  }
  const path = terminalPathForAutoOpen(settings, previewAutoOpenTerminals.value)
  if (path) void maybeAutoOpenFromTerminalPath(path)
}

function maybeAutoOpenFromItems(path: string, items: FileItem[]) {
  const settings = normalizePreviewAutoOpenSettings(previewAutoOpenSettings.value)
  if (!settings.enabled || settings.source !== 'file-manager') return
  if (!path || path === lastAutoOpenDirectory) return
  lastAutoOpenDirectory = path
  const candidate = findAutoOpenCandidate(items, settings.filenames)
  if (!candidate) return
  void previewFile(candidate, { auto: true })
}

function maybeAutoOpenFromTerminalBindings(bindings: CanvasTerminalTabBinding[]) {
  const settings = normalizePreviewAutoOpenSettings(previewAutoOpenSettings.value)
  if (!settings.enabled || settings.source === 'file-manager') return
  const path = terminalPathForAutoOpen(settings, previewAutoOpenTerminalOptions(bindings))
  if (path) void maybeAutoOpenFromTerminalPath(path)
}

async function maybeAutoOpenFromTerminalPath(path: string) {
  if (!path || path === lastAutoOpenDirectory) return
  if (!systemInfo.value?.allow_outside_root && !isPathInsideWorkspace(path, systemInfo.value?.workspace_root)) return
  lastAutoOpenDirectory = path
  const requestId = ++autoOpenRequestSerial
  const previewSerial = previewRequestSerial
  try {
    const directory = await listFiles(path)
    if (requestId !== autoOpenRequestSerial || previewRequestSerial !== previewSerial) return
    if (path !== lastAutoOpenDirectory) return
    const settings = normalizePreviewAutoOpenSettings(previewAutoOpenSettings.value)
    if (!settings.enabled || settings.source === 'file-manager') return
    const candidate = findAutoOpenCandidate(directory.items, settings.filenames)
    if (!candidate) return
    await previewFile(candidate, { auto: true })
  } catch {
    // Terminal directories outside the workspace or temporarily unreadable are ignored.
  }
}

function applyWorkspacePreferences() {
  workspacePreferencesVersion.value += 1
  workspaceTailLines.value = getClientPreferences().logs?.tailLines ?? 20
  logCollapsed.value = getClientPreferences().logs?.tailCollapsed === true
  previewAutoOpenSettings.value = normalizePreviewAutoOpenSettings(getClientPreferences().preview?.autoOpen)
  previewAutoOpenTerminals.value = previewAutoOpenTerminalOptions(workspaceTerminalBindings.value)
  for (const tab of workspaceTerminalBindings.value) {
    ensureCompanionPane(tab.tabId, tab.filePanePath || tab.cwd, tab.filePaneLinked ?? true)
  }
  const activeSavedTerminal = workspaceTerminalBindings.value.find(tab => tab.active) ?? workspaceTerminalBindings.value[0]
  if (activeSavedTerminal && !activeTerminalTabId.value) {
    activeTerminalTabId.value = activeSavedTerminal.tabId
  }
  const workspace = getClientPreferences().workspace
  if (!workspace) return
  leftPaneWidth.value = typeof workspace.fileTreeWidth === 'number' ? workspace.fileTreeWidth : null
  sidePaneWidth.value = typeof workspace.sidePaneWidth === 'number' ? workspace.sidePaneWidth : null
  sideQueueHeight.value = typeof workspace.queueHeight === 'number' ? workspace.queueHeight : null
  showHiddenFiles.value = Boolean(workspace.showHiddenFiles)
  favoritePaths.value = Array.isArray(workspace.favoritePaths) ? [...workspace.favoritePaths] : []
  hydratePinnedTabs(workspace.pinnedFileTabs, workspace.activeFileTabId)
  if (workspace.activeWorkPanelId && workPanels.value.some(panel => panel.id === workspace.activeWorkPanelId)) {
    activeWorkPanelId.value = workspace.activeWorkPanelId
  }
}

function saveWorkspacePreferences() {
  if (!workspacePreferencesReady.value) return
  void saveClientPreferencesPatch({
    version: 1,
    logs: {
      tailLines: workspaceTailLines.value,
      tailCollapsed: logCollapsed.value
    },
    workspace: {
      fileTreeWidth: leftPaneWidth.value,
      sidePaneWidth: sidePaneWidth.value,
      queueHeight: sideQueueHeight.value,
      currentPath: currentPath.value,
      showHiddenFiles: showHiddenFiles.value,
      activeWorkPanelId: activeWorkPanelId.value,
      pinnedFileTabs: exportPinnedTabPreferences(),
      activeFileTabId: activeFileTabId.value === COMPANION_TAB_ID ? null : activeFileTabId.value,
      favoritePaths: [...favoritePaths.value]
    }
  }).catch(() => undefined)
}

function setWorkspaceTailLines(lines: number) {
  workspaceTailLines.value = lines
  saveWorkspacePreferences()
}

const visibleItems = computed(() => {
  const q = fileFilterQuery.value.trim().toLowerCase()
  return (listing.value?.items ?? []).filter(item => {
    if (!showHiddenFiles.value && isHiddenItem(item)) return false
    if (q && !item.name.toLowerCase().includes(q)) return false
    return true
  })
})
const logPath = computed(() => selectedItems.value.find(isTailCandidate)?.path ?? null)
const structurePreviewCandidate = computed(() => {
  if (previewCandidate.value) return isStructureCandidate(previewCandidate.value) || providerLightMatchExists(previewCandidate.value)
  if (previewMode.value === 'structure') return Boolean(asePreview.value)
  return preview.value?.preview_type === 'structure' || false
})
function scientificKind(item: FileItem | null | undefined) {
  return item ? scientificPreviewKind(item.path, item.preview_type, item.format) : null
}
const activeWorkPanel = computed(() => workPanels.value.find(panel => panel.id === activeWorkPanelId.value) ?? null)
const pluginPanelCommands = computed(() =>
  pluginManifests.value.flatMap(plugin =>
    (plugin.panels ?? []).map(panel => ({
      command: `plugin:${plugin.id}:${panel.id}`,
      title: panel.title || plugin.name || plugin.id,
      plugin,
      panel
    }))
  )
)

function setSelection(items: FileItem[], primary: FileItem | null) {
  setActiveSelection(items, primary)
}

function isHiddenItem(item: FileItem) {
  return item.name.startsWith('.')
}

function isStructureCandidate(item: FileItem) {
  return isStructurePreviewItem(item)
}

function isImageCandidate(item: FileItem | null | undefined) {
  return Boolean(item && isImagePreviewItem(item))
}

function panelTitle(panel: WorkPanel) {
  if (panel.kind === 'preview') return t('preview.type.preview')
  if (panel.kind === 'queue') return systemInfo.value?.scheduler?.toUpperCase() ?? t('queue.title')
  return panel.title
}

function syncBuiltinPanelTitles() {
  workPanels.value = workPanels.value.map(panel => {
    if (panel.kind === 'preview') return { ...panel, title: t('preview.type.preview') }
    if (panel.kind === 'queue') return { ...panel, title: systemInfo.value?.scheduler?.toUpperCase() ?? t('queue.title') }
    return panel
  })
}

function openBuiltinPanel(kind: 'preview' | 'queue') {
  const id = `builtin:${kind}`
  if (!workPanels.value.some(panel => panel.id === id)) {
    workPanels.value.push({
      id,
      kind,
      title: kind === 'preview' ? t('preview.type.preview') : (systemInfo.value?.scheduler?.toUpperCase() ?? t('queue.title'))
    })
  }
  activeWorkPanelId.value = id
}

function moveWorkPanel(fromId: string, toId: string) {
  if (fromId === toId) return
  const fromIndex = workPanels.value.findIndex(panel => panel.id === fromId)
  const toIndex = workPanels.value.findIndex(panel => panel.id === toId)
  if (fromIndex < 0 || toIndex < 0) return
  const next = [...workPanels.value]
  const [moved] = next.splice(fromIndex, 1)
  next.splice(toIndex, 0, moved)
  workPanels.value = next
}

function closeWorkPanel(panelId: string) {
  const panel = workPanels.value.find(item => item.id === panelId)
  workPanels.value = workPanels.value.filter(item => item.id !== panelId)
  if (panel?.kind === 'plugin' && panel.pluginId) {
    pluginFrames.delete(panelId)
    for (const [id, owner] of previewProviderOwners) {
      if (owner === panelId) unregisterPreviewProvider(id)
    }
    if (!workPanels.value.some(item => item.kind === 'plugin' && item.pluginId === panel.pluginId)) {
      void deactivatePlugin(panel.pluginId).catch(() => undefined)
    }
  }
  if (activeWorkPanelId.value === panelId) {
    activeWorkPanelId.value = workPanels.value[workPanels.value.length - 1]?.id ?? ''
  }
}

function onWorkPanelDragStart(panelId: string, event: DragEvent) {
  if (!event.dataTransfer) return
  event.dataTransfer.effectAllowed = 'move'
  event.dataTransfer.setData('application/x-chemssh-work-panel', panelId)
}

function onWorkPanelDragOver(panelId: string, event: DragEvent) {
  const types = Array.from(event.dataTransfer?.types ?? [])
  if (!types.includes('application/x-chemssh-work-panel')) return
  event.preventDefault()
  if (event.dataTransfer) event.dataTransfer.dropEffect = 'move'
}

function onWorkPanelDrop(panelId: string, event: DragEvent) {
  const fromId = event.dataTransfer?.getData('application/x-chemssh-work-panel')
  if (!fromId) return
  event.preventDefault()
  moveWorkPanel(fromId, panelId)
}

async function openWorkPanelCommand(command: string | number | object) {
  if (typeof command !== 'string') return
  if (command === 'builtin:preview') {
    openBuiltinPanel('preview')
    return
  }
  if (command === 'builtin:queue') {
    openBuiltinPanel('queue')
    return
  }
  if (!command.startsWith('plugin:')) return
  const [, pluginId, panelId] = command.split(':')
  await openPluginPanel(pluginId, panelId)
}

async function loadPluginManifests() {
  try {
    const response = await listPlugins()
    pluginManifests.value = response.plugins
  } catch (error) {
    ElMessage.error(error instanceof Error ? error.message : t('plugin.loadFailed'))
  }
}

async function openPluginPanel(pluginId: string, panelId: string) {
  const manifest = pluginManifests.value.find(plugin => plugin.id === pluginId)
  const panel = manifest?.panels.find(item => item.id === panelId)
  if (!manifest || !panel) return

  const existing = workPanels.value.find(item => item.kind === 'plugin' && item.pluginId === pluginId && item.panelId === panelId)
  if (existing && panel.singleton !== false) {
    activeWorkPanelId.value = existing.id
    return
  }

  try {
    const runtime = await activatePlugin(pluginId)
    const id = `plugin:${pluginId}:${panelId}:${Date.now()}`
    workPanels.value.push({
      id,
      kind: 'plugin',
      title: panel.title || manifest.name || pluginId,
      pluginId,
      panelId,
      assetUrl: apiUrl(runtime.asset_url),
      apiBase: runtime.api_base
    })
    activeWorkPanelId.value = id
  } catch (error) {
    ElMessage.error(error instanceof Error ? error.message : t('plugin.activateFailed'))
  }
}

const pluginFrames = new Map<string, Window>()
const previewProviderOwners = new Map<string, string>()

function handlePluginFrameLoad(event: Event, panel: WorkPanel | null) {
  const frame = event.target instanceof HTMLIFrameElement ? event.target : null
  if (!frame?.contentWindow || !panel?.assetUrl || !panel.pluginId || !panel.panelId) return
  pluginFrames.set(panel.id, frame.contentWindow)
  frame.contentWindow.postMessage({
    type: 'chemssh:plugin:init',
    version: 1,
    pluginId: panel.pluginId,
    panelId: panel.panelId,
    instanceId: panel.id,
    locale: window.navigator.language.toLowerCase().startsWith('zh') ? 'zh' : 'en',
    theme: 'light',
    apiBase: panel.apiBase,
    assetBase: panel.assetUrl,
    authToken: getAuthToken(),
    initialFile: previewCandidate.value
      ? { path: previewCandidate.value.path, name: previewCandidate.value.name }
      : null
  }, new URL(panel.assetUrl ?? window.location.href, window.location.href).origin)
}

function handlePluginMessage(event: MessageEvent) {
  if (!event.source) return
  const panel = workPanels.value.find(item => item.kind === 'plugin' && pluginFrames.get(item.id) === event.source)
  if (!panel?.assetUrl || !panel.pluginId || !panel.apiBase ||
      event.origin !== new URL(panel.assetUrl, window.location.href).origin) return
  const data = event.data as { type?: string; version?: number; provider?: FilePreviewProvider; providerId?: string }
  if (data?.version !== 1) return
  if (data.type === 'chemssh:file-manager:register-preview-provider' && data.provider) {
    const provider = validatePluginPreviewProvider(data.provider, panel.pluginId, panel.apiBase)
    if (!provider) return
    const owner = previewProviderOwners.get(provider.id)
    if (owner && owner !== panel.id) return
    previewProviderOwners.set(provider.id, panel.id)
    registerPreviewProvider(provider)
  } else if (data.type === 'chemssh:file-manager:unregister-preview-provider' && data.providerId &&
      previewProviderOwners.get(data.providerId) === panel.id) {
    unregisterPreviewProvider(data.providerId)
  }
}

function registerPreviewProvider(provider: FilePreviewProvider) {
  previewProviders.value = [
    ...previewProviders.value.filter(item => item.id !== provider.id),
    provider
  ].sort((left, right) => (right.priority ?? 0) - (left.priority ?? 0))
}

function unregisterPreviewProvider(providerId: string) {
  previewProviderOwners.delete(providerId)
  previewProviders.value = previewProviders.value.filter(provider => provider.id !== providerId)
}

function providerLightMatchExists(item: FileItem) {
  return previewProviders.value.some(provider => providerMatchesItem(provider, item))
}

async function resolvePreviewProvider(item: FileItem) {
  const candidates = previewProviders.value.filter(provider => providerMatchesItem(provider, item))
  for (const provider of candidates) {
    if (!provider.probe?.apiPath || !provider.apiBase) return provider
    try {
      const response = await request<PreviewProbeResponse>(`${provider.apiBase}${provider.probe.apiPath}`, {
        method: provider.probe.method ?? 'POST',
        body: JSON.stringify({ path: item.path, item })
      })
      if (response.can_preview) return provider
    } catch {
      // Ignore a failed plugin probe and continue with the next provider.
    }
  }
  return null
}

function providerStructureSource(provider: FilePreviewProvider): StructureSource | null {
  const source = provider.open?.structureSource
  if (!source?.apiBase) return null
  return source
}

function setShowHiddenFiles(value: boolean) {
  showHiddenFiles.value = value
  saveWorkspacePreferences()
  if (value) return
  const visibleSelection = selectedItems.value.filter(item => !isHiddenItem(item))
  const primary = selectedItem.value && !isHiddenItem(selectedItem.value) ? selectedItem.value : (visibleSelection[visibleSelection.length - 1] ?? null)
  setSelection(visibleSelection, primary)
}

function handleSelectionChange(items: FileItem[], primary: FileItem | null) {
  setSelection(items, primary)
}

function scrollBreadcrumbToEnd() {
  void nextTick(() => {
    const el = breadcrumbRef.value
    if (el) el.scrollLeft = el.scrollWidth
  })
}

function pinnedTabTitle(pane: FilePaneContext) {
  return pane.title || pathLeafName(pane.path) || t('filePane.pinnedTab')
}

function startPathEdit() {
  if (editingPath.value) return
  pathInput.value = currentPath.value
  editingPath.value = true
  void nextTick(() => {
    pathInputRef.value?.focus()
    pathInputRef.value?.select()
  })
}

async function submitPathEdit() {
  if (!editingPath.value) return
  editingPath.value = false
  await openPathFromInput()
}

function cancelPathEdit() {
  if (!editingPath.value) return
  editingPath.value = false
  pathInput.value = currentPath.value
}

const companionNavigationSerials = new Map<string, number>()

const directoryRefresh = createDirectoryRefresh(
  () => loadingFiles.value ? null : listing.value,
  path => listFiles(path, { refresh: true }),
  result => {
    const restored = restoreSelection(result.items, selectedItems.value, selectedItem.value)
    applyPaneListing(activePane.value, result)
    setSelection(restored.items, restored.primary)
    markPathStale(result.path, activePane.value.id)
  }
)
watch(() => activePane.value.id, directoryRefresh.cancel, { flush: 'sync' })

async function loadDirectory(
  path?: string | null,
  options: {
    recordHistory?: boolean
    refresh?: boolean
    syncTerminal?: boolean
    silent?: boolean
    preserveSelection?: boolean
    targetPane?: FilePaneContext
  } = {}
) {
  const pane = options.targetPane ?? activePane.value
  if (pane.id === activePane.value.id) directoryRefresh.cancel()
  const previousPath = pane.path
  const serial = nextPaneRequestSerial(pane.id)
  const syncTerminal = options.syncTerminal !== false && pane.kind === 'companion' && pane.linked && pane.ownerTerminalTabId
  if (syncTerminal) companionNavigationSerials.set(pane.id, serial)
  const isVisible = () => pane.id === activePane.value.id
  if (!options.silent) paneLoadingRequests.value.set(pane.id, serial)
  else paneLoadingRequests.value.delete(pane.id)

  try {
    const result = await listFiles(path ?? undefined, { refresh: options.refresh })
    if (!isCurrentPaneRequest(pane.id, serial)) return
    applyPaneListing(pane, result, options.recordHistory ? previousPath : undefined)
    if (options.refresh) markPathStale(result.path, pane.id)
    if (isVisible()) {
      pathInput.value = result.path
      if (options.preserveSelection) {
        const previousSelected = new Set(pane.selectedPaths)
        const restored = result.items.filter(item => previousSelected.has(item.path))
        setSelection(restored, restored[restored.length - 1] ?? null)
      } else {
        setSelection([], null)
        if (normalizeComparablePath(previousPath) !== normalizeComparablePath(result.path)) {
          fileFilterQuery.value = ''
          pane.scrollTop = 0
          void nextTick(() => fileTreeRef.value?.setScrollTop(0))
        }
      }
      scrollBreadcrumbToEnd()
      maybeAutoOpenFromItems(result.path, result.items)
    }
    if (syncTerminal && pane.linked) {
      terminalPanelRef.value?.syncTabCwd(syncTerminal, result.path)
    }
    saveWorkspacePreferences()
    persistWorkspaceTerminalBindings()
  } catch (error) {
    if (!isCurrentPaneRequest(pane.id, serial)) return
    const message = apiErrorMessage(error, 'message.directoryLoadFailed')
    if (!options.silent) ElMessage.error(message)
    applyPaneError(pane, {
      path: (path ?? '').trim(),
      message,
      code: error instanceof ApiError ? error.code : undefined
    })
    if (isVisible() && path?.trim()) pathInput.value = path
  } finally {
    if (companionNavigationSerials.get(pane.id) === serial) companionNavigationSerials.delete(pane.id)
    if (paneLoadingRequests.value.get(pane.id) === serial) {
      paneLoadingRequests.value.delete(pane.id)
    }
  }
}

async function openDefaultDirectory() {
  const target = defaultDirectory.value
  if (!target) return
  await loadDirectory(target, { recordHistory: true, refresh: true })
}

async function openDirectory(path?: string | null) {
  await loadDirectory(path, { recordHistory: true })
}

async function openQueueWorkdir(path: string) {
  await openDirectory(path)
}

function openQueueWorkdirTerminal(path: string) {
  if (!path) return
  void terminalPanelRef.value?.createTab(path)
}

function openQueueWorkdirFileTab(path: string) {
  if (!path) return
  handleOpenFileTabFromTerminal(path)
}

async function handleTailJobLog(job: QueueItem) {
  const workdir = (job.workdir ?? '').trim()
  if (!workdir) return
  try {
    const dir = await listFiles(workdir, { refresh: true })
    const files = dir.items.filter(item => item.type === 'file')
    const jobId = job.job_id.trim()
    const jobName = job.name.trim()
    const preferredNames = [
      `slurm-${jobId}.out`,
      ...(jobName ? [`${jobName}.o${jobId}`, `${jobName}.out`] : []),
      'OSZICAR',
      'OUTCAR'
    ]
    let candidate = preferredNames
      .map(name => files.find(file => file.name === name))
      .find((file): file is FileItem => Boolean(file))
    if (!candidate) {
      const logLike = files
        .filter(file => /\.(out|log|err)$/i.test(file.name))
        .sort((left, right) => String(right.mtime ?? '').localeCompare(String(left.mtime ?? '')))
      candidate = logLike[0]
    }
    if (!candidate) {
      ElMessage.info(t('queue.jobLogNotFound'))
      await openDirectory(workdir)
      return
    }
    logCollapsed.value = false
    logViewerRef.value?.lockToPath(candidate.path, { autoRefresh: true })
    ElMessage.success(t('queue.jobLogLocked', { name: candidate.name }))
  } catch (error) {
    ElMessage.error(apiErrorMessage(error, 'message.directoryLoadFailed'))
  }
}

function formatRelativePathHint(path: string) {
  const root = normalizeComparablePath(systemInfo.value?.workspace_root)
  const normalized = normalizeComparablePath(path)
  if (!normalized) return ''
  if (root && normalized === root) return '~'
  if (root && normalized.startsWith(`${root}/`)) return `~${normalized.slice(root.length)}`
  return normalized
}

function toggleFavoriteCurrentPath() {
  const target = currentPath.value.trim()
  if (!target) return
  const normalized = normalizeComparablePath(target)
  const exists = favoritePaths.value.some(path => normalizeComparablePath(path) === normalized)
  if (exists) {
    favoritePaths.value = favoritePaths.value.filter(path => normalizeComparablePath(path) !== normalized)
    ElMessage.info(t('favorites.removed'))
  } else {
    favoritePaths.value = [target, ...favoritePaths.value]
    ElMessage.success(t('favorites.added'))
  }
  saveWorkspacePreferences()
}

function removeFavoritePath(path: string) {
  const normalized = normalizeComparablePath(path)
  favoritePaths.value = favoritePaths.value.filter(item => normalizeComparablePath(item) !== normalized)
  saveWorkspacePreferences()
}

function openFavoriteInFileTab(path: string) {
  handleOpenFileTabFromTerminal(path)
}

function goHomeDirectory() {
  if (!defaultDirectory.value) return
  void openDirectory(defaultDirectory.value)
}

const FAVORITE_DRAG_MIME = 'application/x-chemssh-favorite-path'
const draggingFavoritePath = ref<string | null>(null)
const reorderTargetFavorite = ref<{ path: string; position: 'before' | 'after' } | null>(null)

function handleFavoriteDragStart(path: string, event: DragEvent) {
  if (!event.dataTransfer) return
  draggingFavoritePath.value = path
  event.dataTransfer.effectAllowed = 'move'
  event.dataTransfer.setData(FAVORITE_DRAG_MIME, path)
}

function handleFavoriteDragOver(targetPath: string, event: DragEvent) {
  const types = Array.from(event.dataTransfer?.types ?? [])
  if (!types.includes(FAVORITE_DRAG_MIME) || draggingFavoritePath.value === targetPath) return
  event.preventDefault()
  event.stopPropagation()
  if (event.dataTransfer) event.dataTransfer.dropEffect = 'move'
  const currentTarget = event.currentTarget as HTMLElement | null
  const rect = currentTarget?.getBoundingClientRect()
  const position: 'before' | 'after' = rect && event.clientY >= rect.top + rect.height / 2 ? 'after' : 'before'
  reorderTargetFavorite.value = { path: targetPath, position }
}

function handleFavoriteDragLeave(targetPath: string) {
  if (reorderTargetFavorite.value?.path === targetPath) {
    reorderTargetFavorite.value = null
  }
}

function handleFavoriteDrop(targetPath: string, event: DragEvent) {
  const position = reorderTargetFavorite.value?.path === targetPath ? reorderTargetFavorite.value.position : 'before'
  reorderTargetFavorite.value = null
  const sourcePath = event.dataTransfer?.getData(FAVORITE_DRAG_MIME) || draggingFavoritePath.value
  draggingFavoritePath.value = null
  if (!sourcePath || sourcePath === targetPath) return
  event.preventDefault()
  event.stopPropagation()
  const fromIndex = favoritePaths.value.indexOf(sourcePath)
  const targetIndex = favoritePaths.value.indexOf(targetPath)
  if (fromIndex < 0 || targetIndex < 0) return
  const next = [...favoritePaths.value]
  const [moved] = next.splice(fromIndex, 1)
  let insertIndex = next.indexOf(targetPath)
  if (insertIndex < 0) return
  if (position === 'after') insertIndex += 1
  next.splice(insertIndex, 0, moved)
  favoritePaths.value = next
  saveWorkspacePreferences()
}

function handleFavoriteDragEnd() {
  draggingFavoritePath.value = null
  reorderTargetFavorite.value = null
}

async function activatePaneView(pane: FilePaneContext, expectedPath?: string) {
  fileFilterQuery.value = ''
  syncActiveMirrorsFromPane(pane)
  pathInput.value = pane.path
  editingPath.value = false
  scrollBreadcrumbToEnd()
  const targetScroll = pane.scrollTop
  void nextTick(() => fileTreeRef.value?.setScrollTop(targetScroll))

  // Re-activating a companion while its own navigation is loading must not
  // start a newer load for its last committed directory.
  if (companionNavigationSerials.has(pane.id)) return
  const desiredPath = expectedPath || pane.path || defaultDirectory.value
  const pathMismatch = Boolean(desiredPath) && normalizeComparablePath(pane.listing?.path) !== normalizeComparablePath(desiredPath)
  if (!pane.listing || pathMismatch) {
    await loadDirectory(desiredPath, {
      recordHistory: false,
      syncTerminal: false,
      targetPane: pane
    })
    return
  }
  if (pane.stale) {
    await loadDirectory(pane.path, {
      refresh: true,
      syncTerminal: false,
      silent: true,
      preserveSelection: true,
      targetPane: pane
    })
  }
}

function switchToFileTab(id: string) {
  const pane = selectFileTab(id, fileTreeRef.value?.getScrollTop())
  saveWorkspacePreferences()
  void activatePaneView(pane)
}

function createIndependentFileTab() {
  const targetPath = currentPath.value || defaultDirectory.value
  captureActivePaneViewState(fileTreeRef.value?.getScrollTop())
  const pane = openPinnedTab(targetPath, { activate: true, id: `pinned_${Date.now().toString(36)}_${Math.random().toString(36).slice(2, 6)}` })
  saveWorkspacePreferences()
  void activatePaneView(pane, targetPath)
}

function handleOpenFileTabFromTerminal(path: string) {
  const targetPath = workspacePathOrRoot(path, systemInfo.value?.workspace_root, systemInfo.value?.allow_outside_root)
  if (!targetPath) return
  captureActivePaneViewState(fileTreeRef.value?.getScrollTop())
  const pane = openPinnedTab(targetPath, { activate: true })
  saveWorkspacePreferences()
  void activatePaneView(pane, targetPath)
}

function handleClosePinnedTab(id: string) {
  const switchedTo = closePinnedTab(id)
  saveWorkspacePreferences()
  if (switchedTo) {
    void activatePaneView(switchedTo)
  }
}

function toggleCompanionLink() {
  const pane = activeCompanionPane.value
  pane.linked = !pane.linked
  persistWorkspaceTerminalBindings()
  if (pane.linked) {
    const termCwd = activeTerminalCwd.value
    if (termCwd && normalizeComparablePath(termCwd) !== normalizeComparablePath(pane.path)) {
      void loadDirectory(termCwd, { recordHistory: true, syncTerminal: false, targetPane: pane })
    }
  }
}

function syncFilePaneToActiveTerminal() {
  const termCwd = activeTerminalCwd.value
  if (!termCwd) return
  void loadDirectory(termCwd, { recordHistory: true, syncTerminal: false, targetPane: activePane.value })
}

function syncActiveTerminalToFilePane() {
  const tabId = activeTerminalTabId.value
  const targetPath = currentPath.value
  if (!tabId || !targetPath) return
  terminalPanelRef.value?.syncTabCwd(tabId, targetPath)
}

function terminalCompanionFollowPath(tabId: string) {
  const pane = companionPanes.value[tabId]
  if (pane) return pane.linked ? pane.path : null
  const saved = workspaceTerminalBindings.value.find(item => item.tabId === tabId)
  return saved?.filePaneLinked !== false ? saved?.filePanePath ?? null : null
}

function handleActiveTerminalTabChange(tabId: string | null, cwd: string) {
  captureActivePaneViewState(fileTreeRef.value?.getScrollTop())
  activeTerminalTabId.value = tabId
  if (!tabId) return
  const saved = workspaceTerminalBindings.value.find(item => item.tabId === tabId)
  const pane = ensureCompanionPane(
    tabId,
    saved?.filePanePath || cwd || defaultDirectory.value,
    saved?.filePaneLinked ?? true
  )
  if (activeFileTabId.value === COMPANION_TAB_ID) {
    void activatePaneView(pane)
  }
}

function handleTerminalTabCwdChange(tabId: string, path: string) {
  const pane = ensureCompanionPane(tabId, path, true)
  if (!pane.linked || companionNavigationSerials.has(pane.id)) return
  if (normalizeComparablePath(pane.path) === normalizeComparablePath(path)) return
  if (activeFileTabId.value === COMPANION_TAB_ID && activeTerminalTabId.value === tabId) {
    void loadDirectory(path, { recordHistory: true, syncTerminal: false, targetPane: pane })
    return
  }
  if (pane.path) {
    pane.history = [pane.path, ...pane.history.filter(item => item !== pane.path)].slice(0, 20)
  }
  pane.path = path
  pane.listing = null
  pane.stale = true
  persistWorkspaceTerminalBindings()
}

function handleTerminalTabCommandDone(tabId: string, path: string) {
  const targetPath = workspacePathOrRoot(path, systemInfo.value?.workspace_root, systemInfo.value?.allow_outside_root)
  if (!targetPath) return
  markPathStale(targetPath)
  const companion = companionPanes.value[tabId]
  if (companion && normalizeComparablePath(companion.path) === normalizeComparablePath(targetPath)) {
    companion.stale = true
  }
  if (
    activePane.value.stale &&
    !companionNavigationSerials.has(activePane.value.id) &&
    normalizeComparablePath(activePane.value.path) === normalizeComparablePath(targetPath)
  ) {
    void loadDirectory(activePane.value.path, {
      refresh: true,
      syncTerminal: false,
      silent: true,
      preserveSelection: true,
      targetPane: activePane.value
    })
  }
}

const FILE_TAB_DRAG_MIME = 'application/x-chemssh-file-tab'
const draggingFileTabId = ref<string | null>(null)
const reorderTargetFileTabId = ref<string | null>(null)
const fileTabContextMenu = ref<{ visible: boolean; x: number; y: number; tabId: string | null }>({
  visible: false,
  x: 0,
  y: 0,
  tabId: null
})

const contextFileTabPinnedIndex = computed(() =>
  fileTabContextMenu.value.tabId && fileTabContextMenu.value.tabId !== COMPANION_TAB_ID
    ? pinnedPanes.value.findIndex(pane => pane.id === fileTabContextMenu.value.tabId)
    : -1
)
const canCloseContextFileTab = computed(() => contextFileTabPinnedIndex.value >= 0)
const canCloseRightContextFileTabs = computed(() => {
  if (!fileTabContextMenu.value.tabId) return false
  if (fileTabContextMenu.value.tabId === COMPANION_TAB_ID) return pinnedPanes.value.length > 0
  return contextFileTabPinnedIndex.value >= 0 && contextFileTabPinnedIndex.value < pinnedPanes.value.length - 1
})
const canCloseOtherContextFileTabs = computed(() => {
  if (!fileTabContextMenu.value.tabId) return false
  if (fileTabContextMenu.value.tabId === COMPANION_TAB_ID) return pinnedPanes.value.length > 0
  return pinnedPanes.value.length > 1
})

function openFileTabContextMenu(tabId: string, event: MouseEvent) {
  closeContextMenu()
  fileTabContextMenu.value = { visible: true, x: event.clientX, y: event.clientY, tabId }
}

function closeFileTabContextMenu() {
  if (!fileTabContextMenu.value.visible) return
  fileTabContextMenu.value = { visible: false, x: 0, y: 0, tabId: null }
}

function duplicateContextFileTab() {
  const tabId = fileTabContextMenu.value.tabId
  closeFileTabContextMenu()
  if (!tabId) return
  const sourcePath = tabId === COMPANION_TAB_ID
    ? (activeCompanionPane.value.path || defaultDirectory.value)
    : (pinnedPanes.value.find(pane => pane.id === tabId)?.path || defaultDirectory.value)
  if (!sourcePath) return
  captureActivePaneViewState(fileTreeRef.value?.getScrollTop())
  const pane = openPinnedTab(sourcePath, {
    activate: true,
    id: `pinned_${Date.now().toString(36)}_${Math.random().toString(36).slice(2, 6)}`,
    insertAfterId: tabId
  })
  saveWorkspacePreferences()
  void activatePaneView(pane, sourcePath)
}

function handleClosePinnedTabs(ids: string[]) {
  const switchedTo = closePinnedTabs(ids)
  saveWorkspacePreferences()
  if (switchedTo) {
    void activatePaneView(switchedTo)
  }
}

function closeContextFileTab() {
  const tabId = fileTabContextMenu.value.tabId
  closeFileTabContextMenu()
  if (!tabId || tabId === COMPANION_TAB_ID) return
  handleClosePinnedTab(tabId)
}

function closeRightContextFileTabs() {
  const tabId = fileTabContextMenu.value.tabId
  closeFileTabContextMenu()
  if (!tabId) return
  if (tabId === COMPANION_TAB_ID) {
    handleClosePinnedTabs(pinnedPanes.value.map(pane => pane.id))
    return
  }
  const index = pinnedPanes.value.findIndex(pane => pane.id === tabId)
  if (index < 0 || index >= pinnedPanes.value.length - 1) return
  handleClosePinnedTabs(pinnedPanes.value.slice(index + 1).map(pane => pane.id))
}

function closeOtherContextFileTabs() {
  const tabId = fileTabContextMenu.value.tabId
  closeFileTabContextMenu()
  if (!tabId) return
  if (tabId === COMPANION_TAB_ID) {
    handleClosePinnedTabs(pinnedPanes.value.map(pane => pane.id))
    return
  }
  handleClosePinnedTabs(pinnedPanes.value.filter(pane => pane.id !== tabId).map(pane => pane.id))
}

function closeAllContextFileTabs() {
  closeFileTabContextMenu()
  handleClosePinnedTabs(pinnedPanes.value.map(pane => pane.id))
}

function handleFileTabDragStart(tabId: string, event: DragEvent) {
  if (!event.dataTransfer) return
  draggingFileTabId.value = tabId
  event.dataTransfer.effectAllowed = 'move'
  event.dataTransfer.setData(FILE_TAB_DRAG_MIME, tabId)
}

function handleFileTabDragEnd() {
  draggingFileTabId.value = null
  reorderTargetFileTabId.value = null
}

function handleFileTabDragOver(tabId: string, targetPath: string, event: DragEvent) {
  const types = Array.from(event.dataTransfer?.types ?? [])
  if (types.includes(FILE_TAB_DRAG_MIME)) {
    if (tabId === COMPANION_TAB_ID || tabId === draggingFileTabId.value) return
    event.preventDefault()
    if (event.dataTransfer) event.dataTransfer.dropEffect = 'move'
    reorderTargetFileTabId.value = tabId
    return
  }
  if (!targetPath || !hasChemSSHFileDrag(event)) return
  if (normalizeComparablePath(targetPath) === normalizeComparablePath(currentPath.value)) return
  event.preventDefault()
  if (event.dataTransfer) event.dataTransfer.dropEffect = 'move'
  dragOverFileTabId.value = tabId
}

function handleFileTabDragLeave(tabId: string) {
  if (dragOverFileTabId.value === tabId) dragOverFileTabId.value = null
  if (reorderTargetFileTabId.value === tabId) reorderTargetFileTabId.value = null
}

async function handleFileTabDrop(tabId: string, targetPath: string, event: DragEvent) {
  if (dragOverFileTabId.value === tabId) dragOverFileTabId.value = null
  if (reorderTargetFileTabId.value === tabId) reorderTargetFileTabId.value = null
  const sourceTabId = event.dataTransfer?.getData(FILE_TAB_DRAG_MIME)
  if (sourceTabId) {
    draggingFileTabId.value = null
    if (tabId === COMPANION_TAB_ID || sourceTabId === tabId) return
    event.preventDefault()
    if (reorderPinnedTab(sourceTabId, tabId)) {
      saveWorkspacePreferences()
    }
    return
  }
  const payload = readChemSSHFileDrag(event.dataTransfer)
  if (!payload || payload.items.length === 0 || !targetPath) return
  if (normalizeComparablePath(targetPath) === normalizeComparablePath(currentPath.value)) return
  event.preventDefault()
  try {
    const prepared = await prepareMoveEntries(payload.items, {
      targetPath,
      promptConflict: promptMoveConflict
    })
    if (prepared.cancelled) return
    if (prepared.entries.length === 0) {
      ElMessage.info(t('message.moveSkipped'))
      return
    }
    await movePaths(prepared.entries.map(entry => entry.path), targetPath, prepared.entries)
    markPathStale(targetPath)
    await loadDirectory(currentPath.value, { refresh: true, syncTerminal: false })
    ElMessage.success(t('message.moved'))
  } catch (error) {
    ElMessage.error(moveApiErrorMessage(error))
  }
}

async function openPathFromInput() {
  const value = pathInput.value.trim()
  await loadDirectory(value || undefined, { recordHistory: true })
}

async function goBack() {
  const pane = activePane.value
  const path = pane.history[0]
  if (!path) return
  pane.history = pane.history.slice(1)
  directoryHistory.value = [...pane.history]
  await loadDirectory(path, { recordHistory: false, targetPane: pane })
}

async function openHistoryPath(path: string) {
  if (!path) return
  const pane = activePane.value
  pane.history = pane.history.filter(item => item !== path)
  directoryHistory.value = [...pane.history]
  await loadDirectory(path, { recordHistory: false, targetPane: pane })
}

async function handleOpenItem(clicked: FileItem) {
  const previewSerial = previewRequestSerial
  let item: FileItem | null | undefined
  try {
    item = await directoryRefresh.beforeOpen(clicked)
  } catch (error) {
    ElMessage.error(apiErrorMessage(error, 'message.directoryLoadFailed'))
    return
  }
  if (item === null || previewSerial !== previewRequestSerial) return
  if (!item) {
    ElMessage.warning(t('api.fileNotFound', { path: clicked.path }))
    return
  }
  setSelection([item], item)
  if (item.type === 'directory' && !isStructureBundleDirectory(item)) {
    await loadDirectory(item.path, { recordHistory: true, refresh: true })
    return
  }
  await selectPreviewFileForRefresh(item)
}

function directoryHistoryLabel(path: string) {
  return path
}

function abortStructurePreviewRequest() {
  structurePreviewAbortController?.abort()
  structurePreviewAbortController = null
}

function nextStructurePreviewSignal() {
  abortStructurePreviewRequest()
  structurePreviewAbortController = new AbortController()
  return structurePreviewAbortController.signal
}

function cancelPreviewRequest() {
  ++previewRequestSerial
  pendingPreviewPath = null
  abortStructurePreviewRequest()
  previewLoading.value = false
}

function beginPreviewRequest(path: string) {
  cancelPreviewRequest()
  const requestId = previewRequestSerial
  pendingPreviewPath = path
  previewLoading.value = true
  const isCurrent = () => requestId === previewRequestSerial
  return {
    isCurrent,
    finish: () => {
      if (!isCurrent()) return
      pendingPreviewPath = null
      previewLoading.value = false
    }
  }
}

function isAbortError(error: unknown) {
  return error instanceof Error && error.name === 'AbortError'
}

function throwIfAborted(signal?: AbortSignal) {
  if (signal?.aborted) throw new DOMException('The operation was aborted.', 'AbortError')
}

function upsertActivePreviewTab(path: string, item: FileItem | null, options: { reloaded?: boolean } = {}) {
  const name = pathLeafName(path) || path
  const comparablePath = normalizeComparablePath(path)
  const existing =
    previewTabs.value.find(tab => tab.id === activePreviewTabId.value && normalizeComparablePath(tab.path) === comparablePath) ??
    previewTabs.value.find(tab => normalizeComparablePath(tab.path) === comparablePath)
  if (existing) {
    existing.item = item ?? existing.item
    if (options.reloaded) {
      if (item) recordPreviewVersion(existing, item)
      else void resetPreviewVersion(existing)
    }
    if (previewMode.value === 'text' || previewMode.value === 'image') existing.file = preview.value
    else if (previewMode.value === 'frequencies' || previewMode.value === 'volume') existing.file = null
    const shouldSyncImageUrl =
      previewMode.value === 'image' ||
      normalizeComparablePath(previewCandidate.value?.path ?? '') === comparablePath
    if (shouldSyncImageUrl) {
      const previousTabImageUrl = existing.imageUrl
      existing.imageUrl = previewImageUrl.value
      if (previousTabImageUrl && previousTabImageUrl !== existing.imageUrl) {
        revokeUnusedImageUrl(previousTabImageUrl, existing.id)
      }
    }
    if (previewMode.value === 'structure') existing.aseStructure = asePreview.value
    existing.mode = previewMode.value
    existing.previewError = previewError.value
    existing.structureSource = currentStructureSource.value
    if (options.reloaded) {
      if (previewMode.value === 'structure') existing.file = preview.value = null
      else existing.aseStructure = asePreview.value = null
      Object.assign(existing, loadedDraft(existing.file?.content ?? null))
    }
    activePreviewTabId.value = existing.id
    return
  }
  const record: PreviewTabRecord = {
    id: path,
    path,
    name,
    item,
    file: preview.value,
    imageUrl: previewImageUrl.value,
    aseStructure: asePreview.value,
    mode: previewMode.value,
    ...loadedDraft(preview.value?.content ?? null),
    externalChanged: false,
    previewError: previewError.value,
    structureSource: currentStructureSource.value,
    fileVersion: item ? { mtime: item.mtime, size: item.size } : null
  }
  const next = [...previewTabs.value, record]
  let evictedImageUrl: string | null = null
  if (next.length > MAX_PREVIEW_TABS) {
    const evictIndex = next.findIndex(tab => !tab.dirty && tab.id !== path)
    if (evictIndex >= 0) {
      const [evicted] = next.splice(evictIndex, 1)
      evictedImageUrl = evicted?.imageUrl ?? null
    }
  }
  previewTabs.value = next
  revokeUnusedImageUrl(evictedImageUrl)
  activePreviewTabId.value = record.id
  if (!item && activePreviewTab.value) void resetPreviewVersion(activePreviewTab.value)
}

function selectPreviewTab(tabId: string) {
  const tab = previewTabs.value.find(item => item.id === tabId)
  if (!tab) return
  cancelPreviewRequest()
  activePreviewTabId.value = tab.id
  previewCandidate.value = tab.item
  preview.value = tab.file
  previewImageUrl.value = tab.imageUrl
  asePreview.value = tab.aseStructure
  previewMode.value = tab.mode
  previewError.value = tab.previewError
  currentStructureSource.value = tab.structureSource
  openBuiltinPanel('preview')
}

async function copyPreviewTabPath(path: string) {
  try {
    await copyTextToClipboard(path)
    ElMessage.success(t('message.pathCopied'))
  } catch {
    ElMessage.error(t('message.clipboardFailed'))
  }
}

async function selectPreviewFileForRefresh(item: FileItem) {
  const comparablePath = normalizeComparablePath(item.path)
  const existing = previewTabs.value.find(tab => normalizeComparablePath(tab.path) === comparablePath)
  if (!existing) {
    await previewFile(item)
    return
  }
  selectPreviewTab(existing.id)
  if (checkPreviewOnOpen(existing, item)) await previewFile(item, { refreshExisting: true })
}

async function closePreviewTab(tabId: string) {
  await closePreviewTabsByIds([tabId])
}

async function closePreviewTabsByIds(tabIds: string[]) {
  const targetSet = new Set(tabIds)
  if (targetSet.size === 0) return
  const targets = previewTabs.value.filter(item => targetSet.has(item.id))
  if (targets.length === 0) return
  for (const tab of targets) {
    if (!tab.dirty) continue
    try {
      await ElMessageBox.confirm(
        t('preview.unsavedCloseConfirm', { name: tab.name }),
        t('preview.unsavedCloseTitle'),
        {
          type: 'warning',
          confirmButtonText: t('common.confirm'),
          cancelButtonText: t('common.cancel')
        }
      )
    } catch {
      targetSet.delete(tab.id)
    }
  }
  if (targetSet.size === 0) return
  const previousActiveIndex = activePreviewTabId.value
    ? previewTabs.value.findIndex(item => item.id === activePreviewTabId.value)
    : -1
  const next = previewTabs.value.filter(item => !targetSet.has(item.id))
  const retainedImageUrls = new Set(next.map(tab => tab.imageUrl).filter((url): url is string => Boolean(url)))
  const revokedImageUrls = new Set<string>()
  for (const tab of targets) {
    if (targetSet.has(tab.id) && tab.imageUrl && !retainedImageUrls.has(tab.imageUrl) && !revokedImageUrls.has(tab.imageUrl)) {
      revokedImageUrls.add(tab.imageUrl)
      URL.revokeObjectURL(tab.imageUrl)
    }
  }
  if ((activePreviewTabId.value && targetSet.has(activePreviewTabId.value)) ||
      targets.some(tab => targetSet.has(tab.id) && tab.path === pendingPreviewPath)) {
    cancelPreviewRequest()
  }
  previewTabs.value = next
  if (!activePreviewTabId.value || !targetSet.has(activePreviewTabId.value)) return
  const replacement = next[previousActiveIndex] ?? next[previousActiveIndex - 1] ?? null
  if (replacement) {
    selectPreviewTab(replacement.id)
    return
  }
  activePreviewTabId.value = null
  if (previewImageUrl.value && !revokedImageUrls.has(previewImageUrl.value)) {
    URL.revokeObjectURL(previewImageUrl.value)
  }
  previewImageUrl.value = null
  preview.value = null
  asePreview.value = null
  previewCandidate.value = null
  previewError.value = null
  currentStructureSource.value = ASE_STRUCTURE_SOURCE
}

function duplicatePreviewTab(tabId: string) {
  const index = previewTabs.value.findIndex(item => item.id === tabId)
  if (index < 0) return
  const source = previewTabs.value[index]
  const duplicated: PreviewTabRecord = {
    ...source,
    id: `${source.path}#dup_${Date.now().toString(36)}_${Math.random().toString(36).slice(2, 6)}`,
    dirty: false,
    editingEnabled: false,
    draft: source.file?.content ?? source.draft
  }
  const next = [...previewTabs.value]
  next.splice(index + 1, 0, duplicated)
  let evictedImageUrl: string | null = null
  if (next.length > MAX_PREVIEW_TABS) {
    const evictIndex = next.findIndex(tab => !tab.dirty && tab.id !== duplicated.id && tab.id !== source.id)
    if (evictIndex >= 0) {
      const [evicted] = next.splice(evictIndex, 1)
      evictedImageUrl = evicted?.imageUrl ?? null
    }
  }
  previewTabs.value = next
  revokeUnusedImageUrl(evictedImageUrl)
  selectPreviewTab(duplicated.id)
}

function closeRightPreviewTabs(tabId: string) {
  const index = previewTabs.value.findIndex(item => item.id === tabId)
  if (index < 0 || index >= previewTabs.value.length - 1) return
  void closePreviewTabsByIds(previewTabs.value.slice(index + 1).map(item => item.id))
}

function closeOtherPreviewTabs(tabId: string) {
  if (previewTabs.value.length <= 1) return
  void closePreviewTabsByIds(previewTabs.value.filter(item => item.id !== tabId).map(item => item.id))
}

function closeAllPreviewTabs() {
  if (previewTabs.value.length === 0) return
  void closePreviewTabsByIds(previewTabs.value.map(item => item.id))
}

function reorderPreviewTab(sourceId: string, targetId: string) {
  if (!sourceId || !targetId || sourceId === targetId) return
  const fromIndex = previewTabs.value.findIndex(item => item.id === sourceId)
  const toIndex = previewTabs.value.findIndex(item => item.id === targetId)
  if (fromIndex < 0 || toIndex < 0) return
  const next = [...previewTabs.value]
  const [moved] = next.splice(fromIndex, 1)
  next.splice(toIndex, 0, moved)
  previewTabs.value = next
}

function handlePreviewDraftChange(draft: string, dirty: boolean, editing: boolean) {
  const tab = activePreviewTab.value
  if (!tab) return
  if (dirty && normalizeComparablePath(pendingPreviewPath) === normalizeComparablePath(tab.path)) cancelPreviewRequest()
  tab.draft = draft
  tab.dirty = dirty
  tab.editingEnabled = editing
}

async function locatePreviewFile(path: string) {
  const parent = parentDirectoryPath(path)
  if (!parent) return
  await loadDirectory(parent, { recordHistory: true })
  const target = (listing.value?.items ?? []).find(item => normalizeComparablePath(item.path) === normalizeComparablePath(path))
  if (target) setSelection([target], target)
}

function sendPreviewPathToCanvas(path: string) {
  if (!path) return
  const tab = previewTabs.value.find(item => item.path === path)
  emit('send-to-canvas', {
    kind: 'preview',
    path,
    previewType: tab?.item?.preview_type ?? preview.value?.preview_type ?? null,
    format: tab?.item?.format ?? preview.value?.format ?? null
  })
}

async function previewFile(itemOrPath: FileItem | string, options: { auto?: boolean; refreshExisting?: boolean; editText?: boolean } = {}) {
  const path = typeof itemOrPath === 'string' ? itemOrPath : itemOrPath.path
  const comparablePath = normalizeComparablePath(path)
  const existingTab = previewTabs.value.find(tab => normalizeComparablePath(tab.path) === comparablePath)
  const cached = existingTab && (existingTab.file || existingTab.imageUrl || (!options.editText && existingTab.aseStructure))
  if (existingTab && (existingTab.dirty || (cached && !options.refreshExisting && !options.auto))) {
    if (options.editText && existingTab.file) {
      existingTab.mode = 'text'
      existingTab.editingEnabled = true
    }
    selectPreviewTab(existingTab.id)
    return
  }
  const item = typeof itemOrPath === 'string'
    ? selectedItem.value?.path === path
      ? selectedItem.value
      : previewCandidate.value?.path === path
        ? previewCandidate.value
        : null
    : itemOrPath

  const { isCurrent: isCurrentRequest, finish } = beginPreviewRequest(path)
  try {
    const provider = item && !options.editText && !isImageCandidate(item) && !scientificKind(item) ? await resolvePreviewProvider(item) : null
    if (!isCurrentRequest()) return
    const providerSource = provider ? providerStructureSource(provider) : null
    if (providerSource) {
      revokePreviewImageUrl()
      preloadStructureViewerModules()
      const structure = await readStructurePreviewWithLargeConfirmation(path, providerSource, nextStructurePreviewSignal(), options)
      if (!isCurrentRequest()) return
      if (structure) {
        previewCandidate.value = item
        previewMode.value = 'structure'
        currentStructureSource.value = providerSource
        if (preview.value?.path !== path) preview.value = null
        asePreview.value = structure
        previewError.value = null
        upsertActivePreviewTab(path, item, { reloaded: true })
        openBuiltinPanel('preview')
      }
      return
    }

    if (item && !options.editText && scientificKind(item) === 'volume') {
      revokePreviewImageUrl()
      previewCandidate.value = item
      preview.value = null
      asePreview.value = null
      previewMode.value = scientificKind(item)!
      previewError.value = null
      upsertActivePreviewTab(path, item, { reloaded: true })
      openBuiltinPanel('preview')
      return
    }

    if (item && !options.editText && isStructureCandidate(item)) {
      revokePreviewImageUrl()
      preloadStructureViewerModules()
      try {
        const structure = await readStructurePreviewWithLargeConfirmation(path, ASE_STRUCTURE_SOURCE, nextStructurePreviewSignal(), { ...options, format: item.format })
        if (!isCurrentRequest()) return
        if (structure) {
          previewCandidate.value = item
          previewMode.value = 'structure'
          currentStructureSource.value = ASE_STRUCTURE_SOURCE
          if (preview.value?.path !== path) preview.value = null
          asePreview.value = structure
          previewError.value = null
          upsertActivePreviewTab(path, item, { reloaded: true })
          openBuiltinPanel('preview')
        }
        return
      } catch (error) {
        if (!isCurrentRequest() || isAbortError(error)) return
        if (isBinaryStructureFile(path, item.format)) {
          if (!options.auto) ElMessage.error(previewApiErrorMessage(error))
          return
        }
      }
    }

    if (item && !options.editText && isImageCandidate(item)) {
      const imageUrl = await readImagePreviewWithLargeConfirmation(path, { ...options, isCurrent: isCurrentRequest })
      if (!isCurrentRequest()) {
        if (imageUrl) URL.revokeObjectURL(imageUrl)
        return
      }
      if (imageUrl) {
        previewCandidate.value = item
        preview.value = { path, name: item.name, content: '', encoding: 'binary', preview_type: 'image', format: item.format ?? null, size: item.size ?? 0 }
        previewImageUrl.value = imageUrl
        previewMode.value = 'image'
        asePreview.value = null
        previewError.value = null
        upsertActivePreviewTab(path, item, { reloaded: true })
        openBuiltinPanel('preview')
      }
      return
    }

    const file = await readTextPreviewWithLargeConfirmation(path, { ...options, isCurrent: isCurrentRequest })
    if (!isCurrentRequest()) return
    if (file) {
      revokePreviewImageUrl()
      previewImageUrl.value = null
      previewCandidate.value = item
      preview.value = file
      previewMode.value = 'text'
      if (asePreview.value?.path !== path) asePreview.value = null
      currentStructureSource.value = ASE_STRUCTURE_SOURCE
      previewError.value = null
      upsertActivePreviewTab(path, item, { reloaded: true })
      if (options.editText && activePreviewTab.value) activePreviewTab.value.editingEnabled = true
      openBuiltinPanel('preview')
    }
  } catch (error) {
    if (isCurrentRequest() && !options.auto && !isAbortError(error)) ElMessage.error(previewApiErrorMessage(error))
  } finally {
    finish()
  }
}

function currentPreviewPath() {
  const candidatePath = previewCandidate.value?.path
  if (candidatePath) return candidatePath
  if (previewMode.value === 'frequencies' || previewMode.value === 'volume') return activePreviewTab.value?.path ?? null
  if (previewMode.value === 'structure') return asePreview.value?.path ?? preview.value?.path ?? null
  return preview.value?.path ?? asePreview.value?.path ?? null
}

function structurePreviewMatches(path: string, source: StructureSource) {
  const structure = asePreview.value
  return Boolean(
    structure &&
    structure.path === path &&
    structure.source?.id === source.id &&
    structure.source?.apiBase === source.apiBase
  )
}

async function loadTextPreview() {
  const path = currentPreviewPath()
  if (!path || (preview.value?.path === path && preview.value.preview_type !== 'image')) return
  await readTextPreview(path)
}

async function readImagePreview(path: string) {
  if (!path) return
  const { isCurrent, finish } = beginPreviewRequest(path)
  try {
    const imageUrl = await readImagePreviewWithLargeConfirmation(path, { isCurrent })
    if (!isCurrent()) {
      if (imageUrl) URL.revokeObjectURL(imageUrl)
      return
    }
    if (imageUrl) {
      const previousUrl = previewImageUrl.value
      previewImageUrl.value = imageUrl
      upsertActivePreviewTab(path, null, { reloaded: true })
      revokeUnusedImageUrl(previousUrl)
    }
  } catch (error) {
    if (isCurrent()) ElMessage.error(previewApiErrorMessage(error))
  } finally {
    finish()
  }
}

async function refreshTextPreview() {
  const path = currentPreviewPath()
  if (!path) return
  await readTextPreview(path)
}

async function refreshPreview(discardDraft = false) {
  if (activePreviewTab.value?.dirty && !discardDraft) return
  if (previewMode.value === 'image') {
    await readImagePreview(currentPreviewPath() ?? '')
    return
  }
  if (previewMode.value === 'structure') {
    await refreshStructurePreview()
    return
  }
  await refreshTextPreview()
}

async function readTextPreview(path: string) {
  const { isCurrent, finish } = beginPreviewRequest(path)
  try {
    const file = await readTextPreviewWithLargeConfirmation(path, { isCurrent })
    if (file && isCurrent()) {
      preview.value = file
      upsertActivePreviewTab(path, null, { reloaded: true })
      openBuiltinPanel('preview')
    }
  } catch (error) {
    if (isCurrent()) ElMessage.error(previewApiErrorMessage(error))
  } finally {
    finish()
  }
}

async function loadStructurePreview() {
  const path = currentPreviewPath()
  if (!path || structurePreviewMatches(path, currentStructureSource.value)) return
  const { isCurrent: isCurrentRequest, finish } = beginPreviewRequest(path)
  const signal = nextStructurePreviewSignal()
  previewError.value = null
  try {
    const structure = await readStructurePreviewWithLargeConfirmation(path, currentStructureSource.value, signal, { format: previewCandidate.value?.format })
    if (!isCurrentRequest()) return
    if (structure) {
      asePreview.value = structure
      upsertActivePreviewTab(path, previewCandidate.value)
    }
  } catch (error) {
    if (!isCurrentRequest() || isAbortError(error)) return
    previewError.value = previewApiErrorMessage(error)
    if (isBinaryStructureFile(path, previewCandidate.value?.format)) {
      ElMessage.error(previewError.value)
      return
    }
    previewMode.value = 'text'
    await loadTextPreview()
  } finally {
    finish()
  }
}

async function refreshStructurePreview() {
  const path = currentPreviewPath()
  if (!path) return
  const { isCurrent: isCurrentRequest, finish } = beginPreviewRequest(path)
  const signal = nextStructurePreviewSignal()
  previewError.value = null
  try {
    const structure = await readStructurePreviewWithLargeConfirmation(path, currentStructureSource.value, signal, { format: previewCandidate.value?.format })
    if (!isCurrentRequest()) return
    if (structure) {
      asePreview.value = structure
      upsertActivePreviewTab(path, null, { reloaded: true })
      openBuiltinPanel('preview')
    }
  } catch (error) {
    if (!isCurrentRequest() || isAbortError(error)) return
    previewError.value = previewApiErrorMessage(error)
    ElMessage.error(previewError.value)
  } finally {
    finish()
  }
}

async function readTextPreviewWithLargeConfirmation(path: string, options: { auto?: boolean; isCurrent?: () => boolean } = {}) {
  try {
    return await readFile(path, forcedLargeTextPreviews.has(path))
  } catch (error) {
    if (!isLargePreviewError(error, 'FILE_TOO_LARGE')) throw error
    if (options.auto || options.isCurrent?.() === false) return null
    const confirmed = await confirmLargePreview(error, 'text')
    if (!confirmed || options.isCurrent?.() === false) return null
    forcedLargeTextPreviews.add(path)
    return readFile(path, true)
  }
}

async function readImagePreviewWithLargeConfirmation(path: string, options: { auto?: boolean; isCurrent?: () => boolean } = {}) {
  const force = forcedLargeImagePreviews.has(path)
  try {
    return URL.createObjectURL((await readImage(path, force)).blob)
  } catch (error) {
    if (error instanceof ApiError && error.code === 'IMAGE_TOO_MANY_PIXELS') throw error
    if (!isLargePreviewError(error, 'IMAGE_TOO_LARGE')) throw error
    if (options.auto || options.isCurrent?.() === false) return null
    if (!await confirmLargePreview(error, 'image') || options.isCurrent?.() === false) return null
    forcedLargeImagePreviews.add(path)
    return URL.createObjectURL((await readImage(path, true)).blob)
  }
}

function revokeUnusedImageUrl(url: string | null | undefined, ignoreTabId?: string) {
  if (!url) return
  if (previewImageUrl.value === url) return
  if (previewTabs.value.some(tab => tab.id !== ignoreTabId && tab.imageUrl === url)) return
  URL.revokeObjectURL(url)
}

function revokePreviewImageUrl() {
  const url = previewImageUrl.value
  if (!url) return
  previewImageUrl.value = null
  revokeUnusedImageUrl(url)
}

async function readStructurePreviewWithLargeConfirmation(
  path: string,
  source: StructureSource = ASE_STRUCTURE_SOURCE,
  signal?: AbortSignal,
  options: { auto?: boolean; format?: string | null } = {}
) {
  const cacheKey = `${source.id}:${path}`
  try {
    return await readStructurePreview(source, path, options.format ?? undefined, forcedLargeStructurePreviews.has(cacheKey), { signal })
  } catch (error) {
    if (isAbortError(error)) throw error
    throwIfAborted(signal)
    if (!isLargePreviewError(error, 'STRUCTURE_FILE_TOO_LARGE')) throw error
    if (options.auto) return null
    const confirmed = await confirmLargePreview(error, 'structure')
    throwIfAborted(signal)
    if (!confirmed) return null
    forcedLargeStructurePreviews.add(cacheKey)
    return readStructurePreview(source, path, options.format ?? undefined, true, { signal })
  }
}

function setPreviewMode(mode: PreviewMode) {
  if (previewMode.value === mode) return
  cancelPreviewRequest()
  previewMode.value = mode
  if (activePreviewTab.value) activePreviewTab.value.mode = mode
  void ensurePreviewModeLoaded(mode)
}

async function ensurePreviewModeLoaded(mode: PreviewMode) {
  if (mode === 'text') {
    await loadTextPreview()
  } else if (mode === 'structure') {
    await loadStructurePreview()
  } else if (mode === 'frequencies' || mode === 'volume') {
    return
  } else {
    await readImagePreview(currentPreviewPath() ?? '')
  }
}

async function savePreview(content: string) {
  if (!preview.value) return
  const savingTab = activePreviewTab.value
  const path = preview.value.path
  try {
    await writeFile(path, normalizeTextLineEndings(content))
    ElMessage.success(t('message.saved'))
    const file = await readTextPreviewWithLargeConfirmation(path)
    if (file) {
      const matchingTabs = previewTabs.value.filter(item => item.path === (savingTab?.path ?? path))
      for (const tab of matchingTabs) {
        if (tab.dirty && (tab !== savingTab || tab.draft !== content)) continue
        tab.file = file
        if (tab === activePreviewTab.value) preview.value = file
        tab.draft = file.content
        tab.dirty = false
        void resetPreviewVersion(tab)
      }
    }
  } catch (error) {
    ElMessage.error(error instanceof Error ? error.message : t('message.saveFailed'))
  }
}

function openFileContextMenu(item: FileItem, event: MouseEvent) {
  contextMenu.value = {
    visible: true,
    x: event.clientX,
    y: event.clientY,
    blank: false,
    item
  }
}

function openBlankContextMenu(event: MouseEvent) {
  contextMenu.value = {
    visible: true,
    x: event.clientX,
    y: event.clientY,
    blank: true,
    item: null
  }
}

async function openContextAsFolder() {
  const item = contextMenu.value.item
  if (!item || !isStructureBundleDirectory(item)) return
  closeContextMenu()
  await loadDirectory(item.path, { recordHistory: true })
}

function openContextInNewFileTab() {
  const item = contextMenu.value.item
  if (!item || item.type !== 'directory') return
  closeContextMenu()
  captureActivePaneViewState(fileTreeRef.value?.getScrollTop())
  const pane = openPinnedTab(item.path, { activate: true })
  saveWorkspacePreferences()
  void activatePaneView(pane, item.path)
}

function sendContextItemToCanvas() {
  const item = contextMenu.value.item
  if (!item) return
  closeContextMenu()
  if (item.type === 'directory' && !isStructureBundleDirectory(item)) {
    emit('send-to-canvas', { kind: 'file-manager', path: item.path })
    return
  }
  emit('send-to-canvas', {
    kind: 'preview',
    path: item.path,
    previewType: item.preview_type,
    format: item.format
  })
}

async function loadLauncherBridge() {
  launcherBridgeCapabilities.value = await loadLauncherBridgeCapabilities()
}

// Watch for sync events from App.vue (centralized handling)
watch(
  () => syncEvents.value,
  async (events) => {
    if (!events || events.length === 0) return
    await handleLauncherSyncEvents(events)
  }
)

async function handleLauncherSyncEvents(events: LauncherBridgeSyncEvent[]) {
  let shouldRefreshDirectory = false
  let shouldRefreshPreview = false

  for (const event of events) {
    // Skip error events (already handled by App.vue)
    if (event.status !== 'done') continue

    if (normalizeRemotePath(parentDirectoryPath(event.remote_path)) === normalizeRemotePath(currentPath.value)) {
      shouldRefreshDirectory = true
    }
    if (normalizeRemotePath(event.remote_path) === normalizeRemotePath(currentPreviewPath() ?? '')) {
      shouldRefreshPreview = true
    }
  }

  if (shouldRefreshDirectory) await loadDirectory(currentPath.value, { refresh: true })
  if (shouldRefreshPreview) await refreshPreview()
  // Note: success/error messages are handled by App.vue
}

function normalizeRemotePath(path: string) {
  return path.replace(/\\/g, '/').replace(/\/+$/, '')
}

function closeContextMenu(event?: Event) {
  closeFileTabContextMenu()
  if (!contextMenu.value.visible) return

  if (event?.type === 'scroll') {
    const target = event.target
    if (target instanceof Node && target !== document && leftPaneRef.value && !leftPaneRef.value.contains(target)) {
      return
    }
  }

  contextMenu.value = {
    visible: false,
    x: 0,
    y: 0,
    blank: false,
    item: null
  }
}

function handleGlobalKeydown(event: KeyboardEvent) {
  if (event.key === 'Escape') {
    closeContextMenu()
    return
  }
  if (event.altKey && !event.ctrlKey && !event.metaKey && !event.shiftKey && /^[1-9]$/.test(event.key)) {
    const index = Number(event.key) - 1
    event.preventDefault()
    terminalPanelRef.value?.activateTabByIndex(index)
    return
  }
  if ((event.ctrlKey || event.metaKey) && !event.altKey && !event.shiftKey && event.key.toLowerCase() === 'l') {
    const target = event.target instanceof HTMLElement ? event.target : null
    if (target && (target.closest('.xterm') || target.tagName === 'INPUT' || target.tagName === 'TEXTAREA' || target.isContentEditable)) {
      return
    }
    event.preventDefault()
    startPathEdit()
    return
  }
  if (!event.ctrlKey && !event.metaKey && !event.altKey && event.key === '/') {
    const target = event.target instanceof HTMLElement ? event.target : null
    if (target && (target.closest('.xterm') || target.tagName === 'INPUT' || target.tagName === 'TEXTAREA' || target.isContentEditable)) {
      return
    }
    event.preventDefault()
    fileToolbarRef.value?.focusFilter()
  }
}

async function submitContextJob(command: SubmitCommand) {
  const item = contextMenu.value.item
  if (!item || item.type !== 'file') return
  closeContextMenu()
  try {
    const response = await submitJob(currentPath.value, item.name, command)
    ElMessage.success(localizeBackendMessage(response.message) || t('submit.jobSubmitted', { id: response.job_id ?? '' }))
  } catch (error) {
    ElMessage.error(apiErrorMessage(error, 'message.submitFailed'))
  }
}

function renameContextItem() {
  closeContextMenu()
  void promptRename()
}

function deleteContextItems() {
  closeContextMenu()
  void confirmDelete()
}

function copyContextItems() {
  closeContextMenu()
  if (selectedItems.value.length === 0) return
  setFileClipboard(selectedItems.value)
  ElMessage.success(t('message.copiedToClipboard', { count: selectedItems.value.length }))
}

const archiveTools = ref<ArchiveTools | null>(null)
const archiveFormats = computed<ArchiveFormat[]>(() => archiveTools.value?.formats ?? [])
const canExtractSelection = computed(() => {
  const items = selectedItems.value
  if (items.length !== 1 || items[0].type !== 'file') return false
  return canExtractName(items[0].name, archiveTools.value)
})

async function loadArchiveTools() {
  archiveTools.value = await getArchiveTools().catch(() => null)
}

async function compressSelection(format: ArchiveFormat) {
  closeContextMenu()
  const paths = selectedItems.value.map(item => item.path)
  const target = currentPath.value
  if (paths.length === 0 || !target) return
  try {
    const response = await compressPaths(paths, target, format)
    await loadDirectory(target, { refresh: true })
    ElMessage.success(t('message.compressed', { name: response.path?.split(/[\\/]/).pop() ?? format }))
  } catch (error) {
    ElMessage.error(apiErrorMessage(error, 'message.archiveFailed'))
  }
}

async function extractSelection() {
  closeContextMenu()
  const item = selectedItems.value[0]
  const target = currentPath.value
  if (!item || !target) return
  try {
    await extractArchive(item.path, target)
    await loadDirectory(target, { refresh: true })
    ElMessage.success(t('message.extracted'))
  } catch (error) {
    ElMessage.error(apiErrorMessage(error, 'message.archiveFailed'))
  }
}

function selectAllFromMenu() {
  closeContextMenu()
  setSelection([...visibleItems.value], visibleItems.value[0] ?? null)
}

function refreshFromMenu() {
  closeContextMenu()
  void loadDirectory(currentPath.value, { refresh: true })
}

async function copyFolderPathFromMenu() {
  const path = currentPath.value
  closeContextMenu()
  if (!path) return
  try {
    await copyTextToClipboard(path)
    ElMessage.success(t('message.pathCopied'))
  } catch {
    ElMessage.error(t('message.clipboardFailed'))
  }
}

function newFolderFromMenu() {
  closeContextMenu()
  void promptMkdir()
}

function newFileFromMenu() {
  closeContextMenu()
  void promptCreateFile()
}

function pasteFromMenu() {
  closeContextMenu()
  void pasteClipboard()
}

async function pasteClipboard() {
  const targetPath = currentPath.value
  const clip = fileClipboardItems.value
  if (!targetPath || clip.length === 0) return
  try {
    const prepared = await prepareMoveEntries(clip, {
      targetPath,
      promptConflict: promptCopyConflict
    })
    if (prepared.cancelled) return
    if (prepared.entries.length === 0) {
      ElMessage.info(t('message.copySkipped'))
      return
    }
    await copyPaths(prepared.entries.map(entry => entry.path), targetPath, prepared.entries)
    await loadDirectory(targetPath, { refresh: true })
    ElMessage.success(t('message.copied'))
  } catch (error) {
    ElMessage.error(copyApiErrorMessage(error))
  }
}

async function copyContextPath() {
  const path = selectedItems.value[0]?.path ?? contextMenu.value.item?.path
  if (!path) return
  closeContextMenu()
  try {
    await copyTextToClipboard(path)
    ElMessage.success(t('message.pathCopied'))
  } catch {
    ElMessage.error(t('message.clipboardFailed'))
  }
}

async function copyTextToClipboard(text: string) {
  if (navigator.clipboard?.writeText) {
    await navigator.clipboard.writeText(text)
    return
  }

  const textarea = document.createElement('textarea')
  textarea.value = text
  textarea.setAttribute('readonly', 'true')
  textarea.style.position = 'fixed'
  textarea.style.left = '-9999px'
  document.body.appendChild(textarea)
  textarea.select()
  try {
    if (!document.execCommand('copy')) throw new Error('copy failed')
  } finally {
    textarea.remove()
  }
}

async function promptCreateFile() {
  let result: { value: string }
  try {
    result = await ElMessageBox.prompt(t('prompt.fileName'), t('prompt.newFile'), {
      inputPattern: SAFE_UPLOAD_SEGMENT_RE,
      inputErrorMessage: t('message.namePattern'),
      confirmButtonText: t('common.confirm'),
      cancelButtonText: t('common.cancel')
    })
  } catch {
    return
  }
  const name = result.value
  if ((listing.value?.items ?? []).some(item => item.name === name)) {
    ElMessage.error(t('message.pathExists'))
    return
  }
  try {
    await writeFile(joinDisplayPath(currentPath.value, name), '')
    await loadDirectory(currentPath.value, { refresh: true })
    ElMessage.success(t('message.fileCreated'))
  } catch (error) {
    ElMessage.error(error instanceof Error ? error.message : t('message.createFailed'))
  }
}

async function promptMkdir() {
  let result: { value: string }
  try {
    result = await ElMessageBox.prompt(t('prompt.folderName'), t('prompt.newFolder'), {
      inputPattern: SAFE_UPLOAD_SEGMENT_RE,
      inputErrorMessage: t('message.namePattern'),
      confirmButtonText: t('common.confirm'),
      cancelButtonText: t('common.cancel')
    })
  } catch {
    return
  }
  try {
    await makeDirectory(currentPath.value, result.value)
    await loadDirectory(currentPath.value, { refresh: true })
    ElMessage.success(t('message.folderCreated'))
  } catch (error) {
    ElMessage.error(error instanceof Error ? error.message : t('message.createFailed'))
  }
}

function handleWorkspaceDragEnter(event: DragEvent) {
  if (!hasFileDrag(event)) return
  event.preventDefault()
  closeContextMenu()
  externalDropTargetPath.value = null
  dragUploadDepth.value = 1
  setUploadDropEffect(event)
}

function handleWorkspaceDragOver(event: DragEvent) {
  if (!hasFileDrag(event)) return
  event.preventDefault()
  dragUploadDepth.value = 1
  setUploadDropEffect(event)
}

function handleWorkspaceDragLeave(event: DragEvent) {
  if (!hasFileDrag(event)) return
  event.preventDefault()
  const root = event.currentTarget instanceof HTMLElement ? event.currentTarget : null
  const related = event.relatedTarget instanceof Node ? event.relatedTarget : null
  if (root && related && root.contains(related)) return
  dragUploadDepth.value = 0
  externalDropTargetPath.value = null
}

function handleWorkspaceDrop(event: DragEvent) {
  if (!hasFileDrag(event)) return
  event.preventDefault()
  dragUploadDepth.value = 0
  externalDropTargetPath.value = null
  void collectDropUploadEntries(event).then(entries => {
    if (entries.length > 0) void handleUploadEntries(entries)
  })
}

// External files dropped on a directory row land in that folder, mirroring the
// internal move gesture instead of always using the current listing path.
async function handleExternalUploadDrop(target: FileItem, event: DragEvent) {
  dragUploadDepth.value = 0
  externalDropTargetPath.value = null
  const entries = await collectDropUploadEntries(event)
  if (entries.length > 0) await handleUploadEntries(entries, target.path)
}

function handlePreviewDragOver(event: DragEvent) {
  if (!hasChemSSHFileDrag(event)) return
  event.preventDefault()
  if (event.dataTransfer) event.dataTransfer.dropEffect = 'copy'
}

function handlePreviewDrop(event: DragEvent) {
  const payload = readChemSSHFileDrag(event.dataTransfer)
  const path = payload?.paths[0]
  if (!path) return
  event.preventDefault()
  openBuiltinPanel('preview')
  void previewFile(payload.items[0] ?? path)
}

function triggerDownload(path: string) {
  const link = document.createElement('a')
  link.href = downloadUrl(path)
  link.rel = 'noopener'
  link.click()
}

function triggerBlobDownload(blob: Blob, filename: string) {
  const url = URL.createObjectURL(blob)
  const link = document.createElement('a')
  link.href = url
  link.download = filename
  link.click()
  window.setTimeout(() => URL.revokeObjectURL(url), 1000)
}

async function downloadSelected() {
  const targets = selectedItems.value.filter(item => item.type === 'file' || item.type === 'directory')
  if (targets.length === 0) return

  if (targets.length === 1 && targets[0].type === 'file') {
    triggerDownload(targets[0].path)
    return
  }

  try {
    const response = await downloadArchive(targets.map(item => item.path))
    triggerBlobDownload(response.blob, response.filename ?? 'chemssh-selection.zip')
  } catch (error) {
    ElMessage.error(error instanceof Error ? error.message : t('message.downloadFailed'))
  }
}

async function handleMoveItems(items: FileItem[], targetDirectory: FileItem) {
  if (items.length === 0) return
  try {
    const prepared = await prepareMoveEntries(items, {
      targetPath: targetDirectory.path,
      promptConflict: promptMoveConflict
    })
    if (prepared.cancelled) return
    if (prepared.entries.length === 0) {
      ElMessage.info(t('message.moveSkipped'))
      return
    }
    await movePaths(prepared.entries.map(entry => entry.path), targetDirectory.path, prepared.entries)
    markPathStale(targetDirectory.path)
    await loadDirectory(currentPath.value, { refresh: true, syncTerminal: false })
    ElMessage.success(t('message.moved'))
  } catch (error) {
    ElMessage.error(moveApiErrorMessage(error))
  }
}

async function promptRename() {
  if (selectedItems.value.length !== 1 || !selectedItem.value) return
  const oldPath = selectedItem.value.path
  let result: { value: string }
  try {
    result = await ElMessageBox.prompt(t('prompt.newName'), t('prompt.rename'), {
      inputValue: selectedItem.value.name,
      inputPattern: SAFE_UPLOAD_SEGMENT_RE,
      inputErrorMessage: t('message.namePattern'),
      confirmButtonText: t('common.confirm'),
      cancelButtonText: t('common.cancel')
    })
  } catch {
    return
  }
  const separator = oldPath.includes('\\') ? '\\' : '/'
  const parent = oldPath.split(/[\\/]/).slice(0, -1).join(separator)
  try {
    await renamePath(oldPath, `${parent}${separator}${result.value}`)
    await loadDirectory(currentPath.value, { refresh: true })
    ElMessage.success(t('message.renamed'))
  } catch (error) {
    ElMessage.error(error instanceof Error ? error.message : t('message.renameFailed'))
  }
}

async function confirmDelete() {
  const targets = selectedItems.value.length > 0 ? selectedItems.value : selectedItem.value ? [selectedItem.value] : []
  if (!targets.length) return
  try {
    await ElMessageBox.confirm(t('prompt.deleteItems', { count: targets.length }), t('prompt.confirmDelete'), {
      type: 'warning',
      confirmButtonText: t('common.confirm'),
      cancelButtonText: t('common.cancel')
    })
  } catch {
    return
  }
  try {
    for (const item of targets) {
      await deletePath(item.path)
    }
    setSelection([], null)
    preview.value = null
    asePreview.value = null
    previewCandidate.value = null
    previewError.value = null
    currentStructureSource.value = ASE_STRUCTURE_SOURCE
    await loadDirectory(currentPath.value, { refresh: true })
    ElMessage.success(t('message.deleted'))
  } catch (error) {
    ElMessage.error(error instanceof Error ? error.message : t('message.deleteFailed'))
  }
}

let cancelViewerWarmup: (() => void) | undefined

async function initializeWorkspace() {
  if (!mounted || initialized || !systemInfo.value) return
  initialized = true
  configureClientPreferencesScope(createWorkspaceScope(systemInfo.value))
  applyWorkspacePreferences()
  await loadClientPreferencesState()
  applyWorkspacePreferences()
  const initialPath = workspacePathOrRoot(
    activePane.value.path || getClientPreferences().workspace?.currentPath,
    systemInfo.value?.workspace_root,
    systemInfo.value?.allow_outside_root
  )
  await loadDirectory(initialPath, { syncTerminal: false })
  if (!mounted) return
  workspacePreferencesReady.value = true
  cancelViewerWarmup = scheduleViewerWarmup()
  void loadLauncherBridge()
  void loadPluginManifests()
  window.addEventListener('click', closeContextMenu)
  window.addEventListener('keydown', handleGlobalKeydown)
  window.addEventListener('message', handlePluginMessage)
  window.addEventListener('resize', closeContextMenu)
  window.addEventListener('scroll', closeContextMenu, true)
}

onMounted(() => {
  mounted = true
  void initializeWorkspace()
  void loadArchiveTools()
})

watch(
  () => systemInfo.value?.workspace_root,
  () => {
    void initializeWorkspace()
  }
)

watch(
  () => props.openPathRequest?.id,
  () => {
    const path = props.openPathRequest?.path
    if (path) void openDirectory(path)
  }
)

watch(
  () => systemInfo.value?.scheduler,
  () => {
    syncBuiltinPanelTitles()
  },
  { immediate: true }
)

watch(activeWorkPanelId, () => {
  saveWorkspacePreferences()
})

let previousActiveQueueJobs: Map<string, string> | null = null

watch(queueJobsSnapshot, jobs => {
  const currentActive = new Map<string, string>()
  for (const job of jobs) {
    const state = job.state.toUpperCase()
    if (state.includes('RUN') || state === 'R' || state.includes('PEND') || state === 'PD' || state === 'Q') {
      currentActive.set(job.job_id, job.name || job.job_id)
    }
  }
  if (previousActiveQueueJobs !== null) {
    const finished: string[] = []
    for (const [jobId, jobName] of previousActiveQueueJobs.entries()) {
      if (!currentActive.has(jobId)) {
        finished.push(jobName && jobName !== jobId ? `${jobId} (${jobName})` : jobId)
      }
    }
    if (finished.length === 1) {
      ElMessage.info(t('queue.jobFinishedNotice', { job: finished[0] }))
    } else if (finished.length > 1) {
      ElMessage.info(t('queue.jobsFinishedNotice', { count: finished.length }))
    }
  }
  previousActiveQueueJobs = currentActive
})

watch(logCollapsed, () => {
  saveWorkspacePreferences()
})

onBeforeUnmount(() => {
  directoryRefresh.cancel()
  mounted = false
  ++autoOpenRequestSerial
  cancelPreviewRequest()
  const imageUrlsToRevoke = new Set<string>()
  for (const tab of previewTabs.value) {
    if (tab.imageUrl) imageUrlsToRevoke.add(tab.imageUrl)
  }
  if (previewImageUrl.value) imageUrlsToRevoke.add(previewImageUrl.value)
  for (const url of imageUrlsToRevoke) URL.revokeObjectURL(url)
  previewImageUrl.value = null
  cancelViewerWarmup?.()
  if (uploadConflictDialog.value.resolve) chooseUploadConflict('cancel')
  stopResize()
  window.removeEventListener('click', closeContextMenu)
  window.removeEventListener('keydown', handleGlobalKeydown)
  window.removeEventListener('message', handlePluginMessage)
  window.removeEventListener('resize', closeContextMenu)
  window.removeEventListener('scroll', closeContextMenu, true)
})
</script>
