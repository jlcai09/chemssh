<template>
  <div
    ref="treeRef"
    class="file-tree"
    :class="{ 'is-column-resizing': Boolean(activeColumnResize), 'is-loading': loading }"
    :aria-busy="loading"
    :style="columnStyle"
    role="grid"
    aria-multiselectable="true"
    @contextmenu.prevent="handleRootContextMenu"
  >
    <div class="file-list-header" role="row">
      <span role="columnheader" />
      <span class="file-header-cell" role="columnheader" :aria-sort="sortAria('name')">
        <button
          class="file-sort-button"
          :class="{ 'is-active': sortKey === 'name' }"
          type="button"
          :title="sortTitle('name')"
          @click="toggleSort('name')"
        >
          <span>{{ t('file.name') }}</span>
          <span class="sort-icon-wrap">
            <el-icon v-if="sortKey === 'name'">
              <CaretTop v-if="sortDirection === 'asc'" />
              <CaretBottom v-else />
            </el-icon>
          </span>
        </button>
      </span>
      <button
        class="file-column-resizer file-column-resizer-name-size"
        type="button"
        role="separator"
        :aria-label="t('resize.fileColumnNameSize')"
        tabindex="0"
        @pointerdown="startColumnResize('name-size', $event)"
        @dblclick="resetColumnWidths"
      />
      <span class="file-header-cell file-header-size" role="columnheader" :aria-sort="sortAria('size')">
        <button
          class="file-sort-button is-size"
          :class="{ 'is-active': sortKey === 'size' }"
          type="button"
          :title="sortTitle('size')"
          @click="toggleSort('size')"
        >
          <span>{{ t('file.size') }}</span>
          <span class="sort-icon-wrap">
            <el-icon v-if="sortKey === 'size'">
              <CaretTop v-if="sortDirection === 'asc'" />
              <CaretBottom v-else />
            </el-icon>
          </span>
        </button>
      </span>
      <button
        class="file-column-resizer file-column-resizer-size-time"
        type="button"
        role="separator"
        :aria-label="t('resize.fileColumnSizeTime')"
        tabindex="0"
        @pointerdown="startColumnResize('size-time', $event)"
        @dblclick="resetColumnWidths"
      />
      <span class="file-header-cell" role="columnheader" :aria-sort="sortAria('mtime')">
        <button
          class="file-sort-button"
          :class="{ 'is-active': sortKey === 'mtime' }"
          type="button"
          :title="sortTitle('mtime')"
          @click="toggleSort('mtime')"
        >
          <span>{{ t('file.modified') }}</span>
          <span class="sort-icon-wrap">
            <el-icon v-if="sortKey === 'mtime'">
              <CaretTop v-if="sortDirection === 'asc'" />
              <CaretBottom v-else />
            </el-icon>
          </span>
        </button>
      </span>
    </div>
    <div
      ref="bodyRef"
      class="file-list-body"
      role="rowgroup"
      tabindex="-1"
      @keydown.self="handleKeydown(focusedIndex ?? 0, $event)"
      @scroll="handleBodyScroll"
      @mousedown.left="beginBlankSelect"
    >
      <div
        v-if="parentItem"
        class="file-row file-parent-row is-directory"
        :class="{ 'is-move-drop-target': moveDropTargetPath === parentItem.path }"
        role="row"
        tabindex="0"
        draggable="false"
        aria-selected="false"
        data-file-role="parent"
        :data-file-path="parentItem.path"
        @mousedown.left.stop
        @dragenter="handleMoveDragOverItem(parentItem, $event)"
        @dragover="handleMoveDragOverItem(parentItem, $event)"
        @dragleave="handleMoveDragLeaveItem(parentItem, $event)"
        @drop="handleMoveDropItem(parentItem, $event)"
        @click="handleParentRowClick($event)"
        @keydown.enter.prevent="emit('open', parentItem)"
      >
        <span class="file-cell file-icon-cell" role="gridcell">
          <img
            v-if="systemIconUrl(parentItem)"
            class="file-system-icon"
            :src="systemIconUrl(parentItem) ?? undefined"
            alt=""
            aria-hidden="true"
            @error="handleSystemIconError(parentItem)"
          />
          <el-icon v-else class="file-kind-icon">
            <Folder />
          </el-icon>
        </span>
        <span class="file-cell file-name-cell" role="gridcell" title="..">..</span>
        <span class="file-column-divider file-column-divider-name-size" aria-hidden="true" />
        <span class="file-cell file-size-cell" role="gridcell" />
        <span class="file-column-divider file-column-divider-size-time" aria-hidden="true" />
        <span class="file-cell file-time-cell" role="gridcell" />
      </div>
      <div class="file-list-virtual-spacer" :style="{ height: `${topSpacerHeight}px` }" aria-hidden="true" />
      <div
        v-for="{ item, index, nameParts } in virtualRows"
        :key="item.path"
        :ref="el => setRowRef(el, index)"
        class="file-row"
        :class="{
          'is-directory': item.type === 'directory',
          'is-selected': selectedPathSet.has(item.path),
          'is-drag-range': isInDragRange(index),
          'is-drag-export': exportDragPathSet.has(item.path),
          'is-move-drop-target': moveDropTargetPath === item.path,
          'is-upload-drop-target': uploadDropTargetPath === item.path,
          'is-focused': focusedIndex === index,
          'is-anchor': anchorIndex === index
        }"
        role="row"
        tabindex="0"
        draggable="true"
        :aria-selected="selectedPathSet.has(item.path)"
        data-file-role="item"
        :data-file-path="item.path"
        @focus="focusedIndex = index"
        @mousedown.left="beginSelect(index, $event)"
        @contextmenu.prevent="openContextMenu(index, $event)"
        @mouseenter="handleRowMouseEnter(index, $event)"
        @mouseleave="handleRowMouseLeave(item.path)"
        @dragstart="handleFileDragStart(index, $event)"
        @dragenter="handleMoveDragOver(index, $event)"
        @dragover="handleMoveDragOver(index, $event)"
        @dragleave="handleMoveDragLeave(index, $event)"
        @drop="handleMoveDrop(index, $event)"
        @dragend="finishFileDrag"
        @click="handleRowClick(index, $event)"
        @keydown="handleKeydown(index, $event)"
      >
        <span class="file-cell file-icon-cell" role="gridcell">
          <span class="file-icon-stack">
            <img
              v-if="systemIconUrl(item)"
              class="file-system-icon"
              :src="systemIconUrl(item) ?? undefined"
              alt=""
              aria-hidden="true"
              @error="handleSystemIconError(item)"
            />
            <el-icon v-else class="file-kind-icon">
              <View v-if="isPreviewableItem(item)" />
              <Folder v-else-if="item.type === 'directory'" />
              <Document v-else />
            </el-icon>
            <el-icon
              v-if="item.is_symlink"
              class="file-link-badge"
              :class="{ 'is-broken': item.link_broken }"
            ><Link /></el-icon>
          </span>
        </span>
        <span class="file-cell file-name-cell" role="gridcell">
          <span class="file-name-head">{{ nameParts.head }}</span>
          <span v-if="nameParts.tail" class="file-name-tail">{{ nameParts.tail }}</span>
        </span>
        <span class="file-column-divider file-column-divider-name-size" aria-hidden="true" />
        <span class="file-cell file-size-cell" role="gridcell">{{ formatSize(item.size) }}</span>
        <span class="file-column-divider file-column-divider-size-time" aria-hidden="true" />
        <span class="file-cell file-time-cell" role="gridcell">{{ formatDate(item.mtime) }}</span>
      </div>
      <div class="file-list-virtual-spacer" :style="{ height: `${bottomSpacerHeight}px` }" aria-hidden="true" />
    </div>
    <div v-if="emptyNotice" class="file-tree-empty-notice" role="alert">
      <el-icon class="file-tree-empty-icon" aria-hidden="true">
        <WarningFilled />
      </el-icon>
      <p class="file-tree-empty-title">{{ emptyNotice.title }}</p>
      <p v-if="emptyNotice.description" class="file-tree-empty-description">{{ emptyNotice.description }}</p>
      <el-button
        v-if="emptyNotice.actionLabel"
        class="file-tree-empty-action"
        size="small"
        type="primary"
        plain
        @click="emit('empty-action')"
      >
        {{ emptyNotice.actionLabel }}
      </el-button>
    </div>
    <div class="file-tree-status" role="status">
      {{ fileTreeStatusText }}
    </div>
    <div v-if="loading" class="file-tree-loading-indicator" aria-hidden="true">
      <el-icon class="is-loading">
        <Loading />
      </el-icon>
    </div>
    <div
      v-if="scrollState.showVertical"
      class="file-floating-scrollbar is-vertical"
      aria-hidden="true"
      @pointerdown="handleScrollbarTrackPointerDown('vertical', $event)"
    >
      <div
        class="file-floating-scrollbar-thumb"
        :style="{ height: `${scrollState.verticalThumbSize}px`, transform: `translateY(${scrollState.verticalThumbOffset}px)` }"
        @pointerdown.stop="startScrollbarThumbDrag('vertical', $event)"
      />
    </div>
    <div
      v-if="scrollState.showHorizontal"
      class="file-floating-scrollbar is-horizontal"
      aria-hidden="true"
      @pointerdown="handleScrollbarTrackPointerDown('horizontal', $event)"
    >
      <div
        class="file-floating-scrollbar-thumb"
        :style="{ width: `${scrollState.horizontalThumbSize}px`, transform: `translateX(${scrollState.horizontalThumbOffset}px)` }"
        @pointerdown.stop="startScrollbarThumbDrag('horizontal', $event)"
      />
    </div>
    <Teleport to="body">
      <Transition name="file-hover-popover">
        <div
          v-if="hoverPopover"
          ref="hoverPopoverRef"
          class="file-hover-popover"
          :style="{ left: `${hoverPopover.left}px`, top: `${hoverPopover.top}px` }"
          role="tooltip"
          aria-hidden="true"
        >
          <div class="file-hover-popover-name">{{ hoverPopover.item.name }}</div>
          <div v-if="hoverPopover.meta" class="file-hover-popover-meta">{{ hoverPopover.meta }}</div>
          <div
            v-if="hoverPopover.symlinkText"
            class="file-hover-popover-link"
            :class="{ 'is-broken': hoverPopover.item.link_broken }"
          >
            {{ hoverPopover.symlinkText }}
          </div>
        </div>
      </Transition>
    </Teleport>
  </div>
</template>

<script setup lang="ts">
import { computed, nextTick, onBeforeUnmount, onMounted, ref, toRef, watch } from 'vue'
import { CaretBottom, CaretTop, Document, Folder, Link, Loading, View, WarningFilled } from '@element-plus/icons-vue'
import {
  clearActiveChemSSHFileDragPayload,
  hasChemSSHFileDrag,
  readChemSSHFileDrag,
  writeChemSSHFileDrag,
  type ChemSSHFileDragPayload
} from '../api/fileDrag'
import { hasActivePreviewProvider, type FilePreviewProvider } from '../api/filePreviewProviders'
import { hasFileDrag } from '../api/uploadEntries'
import type { FileItem } from '../api/files'
import { launcherBridgeIconFailureKey } from '../api/launcherBridge'
import { locale, t } from '../i18n'
import { FILE_TREE_WIDE_MIN_WIDTH, useFileTreeColumns } from '../composables/useFileTreeColumns'
import { useFileTreeScrollbars } from '../composables/useFileTreeScrollbars'
import { useFileTreeSort } from '../composables/useFileTreeSort'
import { splitMiddleEllipsis } from '../utils/fileNameDisplay'

const props = withDefaults(
  defineProps<{
    items: FileItem[]
    parentPath?: string | null
    selectedItems?: FileItem[]
    loading?: boolean
    previewProviders?: FilePreviewProvider[]
    systemIconProvider?: {
      enabled: boolean
      iconUrl: (item: FileItem) => string | null
    }
    /** Warning shown instead of the (empty) list when the directory could not be loaded. */
    emptyNotice?: {
      title: string
      description?: string
      actionLabel?: string
    } | null
  }>(),
  {
    selectedItems: () => [],
    loading: false,
    previewProviders: () => [],
    systemIconProvider: undefined,
    emptyNotice: null
  }
)

const emit = defineEmits<{
  'selection-change': [items: FileItem[], primary: FileItem | null]
  'context-menu': [item: FileItem, event: MouseEvent]
  'move-items': [items: FileItem[], targetDirectory: FileItem]
  'upload-drop': [targetDirectory: FileItem, event: DragEvent]
  'upload-target-change': [path: string | null]
  open: [item: FileItem]
  delete: []
  'blank-context-menu': [event: MouseEvent]
  'empty-action': []
}>()

const LONG_PRESS_MS = 430
const SELECT_DRAG_THRESHOLD = 4
const DOUBLE_CLICK_MS = 350
const DOUBLE_CLICK_DISTANCE = 6
// Must match styles.css: 36px row + 1px vertical margins. The list body is a
// flex column so the margins cannot collapse, otherwise every slot would be
// 2px shorter and virtualization geometry would drift from the real layout.
const FILE_ROW_SLOT_HEIGHT = 38
const FILE_ROW_BLOCK_MARGIN = 1
const FILE_BODY_VERTICAL_PADDING = 4
const FILE_BODY_CONTENT_TOP = FILE_BODY_VERTICAL_PADDING + FILE_ROW_BLOCK_MARGIN
const VIRTUAL_ROW_OVERSCAN = 8
const DEFERRED_OPEN_MAX_AGE = 800
const HOVER_POPOVER_DELAY_MS = 180

const { sortKey, sortDirection, sortedItems, toggleSort, sortAria, sortTitle } = useFileTreeSort(
  toRef(props, 'items')
)

const treeRef = ref<HTMLElement | null>(null)
const { activeColumnResize, columnStyle, startColumnResize, resetColumnWidths } = useFileTreeColumns(treeRef)

const bodyRef = ref<HTMLElement | null>(null)
const rowRefs = ref<(HTMLElement | null)[]>([])
const bodyScrollTop = ref(0)
const bodyViewportHeight = ref(0)

function updateVirtualMetrics() {
  const body = bodyRef.value
  if (!body) return
  bodyScrollTop.value = body.scrollTop
  bodyViewportHeight.value = body.clientHeight
  updateScrollbars()
}

const {
  scrollState,
  updateScrollbars,
  startScrollbarThumbDrag,
  stopScrollbarThumbDrag,
  handleScrollbarTrackPointerDown,
  isScrollbarEvent
} = useFileTreeScrollbars(bodyRef, updateVirtualMetrics)

function handleBodyScroll() {
  hideHoverPopover()
  updateVirtualMetrics()
}

const selectedPathSet = computed(() => new Set(props.selectedItems.map(item => item.path)))
const failedSystemIconKeys = ref(new Set<string>())

const parentItem = computed<FileItem | null>(() => {
  if (!props.parentPath) return null
  return {
    name: '..',
    path: props.parentPath,
    type: 'directory',
    size: null,
    mtime: '',
    extension: '',
    preview_type: 'directory',
    format: null
  }
})

const parentSlotHeight = computed(() => (parentItem.value ? FILE_ROW_SLOT_HEIGHT : 0))

const virtualRange = computed(() => {
  const count = sortedItems.value.length
  if (count === 0) return { start: 0, end: 0 }

  const viewportHeight = bodyViewportHeight.value || 0
  const itemScrollTop = Math.max(0, bodyScrollTop.value - parentSlotHeight.value - FILE_BODY_CONTENT_TOP)
  const visibleSlots = Math.ceil(viewportHeight / FILE_ROW_SLOT_HEIGHT)
  const firstVisible = clamp(Math.floor(itemScrollTop / FILE_ROW_SLOT_HEIGHT), 0, Math.max(0, count - 1))
  const lastVisible = Math.min(count, firstVisible + visibleSlots)

  return {
    start: clamp(firstVisible - VIRTUAL_ROW_OVERSCAN, 0, count),
    end: clamp(lastVisible + VIRTUAL_ROW_OVERSCAN, 0, count)
  }
})

const virtualRows = computed(() => {
  const { start, end } = virtualRange.value
  return sortedItems.value.slice(start, end).map((item, offset) => ({
    item,
    index: start + offset,
    nameParts: splitMiddleEllipsis(item.name)
  }))
})

const topSpacerHeight = computed(() => virtualRange.value.start * FILE_ROW_SLOT_HEIGHT)
const bottomSpacerHeight = computed(() =>
  Math.max(0, (sortedItems.value.length - virtualRange.value.end) * FILE_ROW_SLOT_HEIGHT)
)

const statusItems = computed(() => (props.selectedItems.length > 0 ? props.selectedItems : props.items))
const statusFileBytes = computed(() =>
  statusItems.value.reduce((total, item) => (item.type === 'file' ? total + (item.size ?? 0) : total), 0)
)
const fileTreeStatusText = computed(() => {
  const key = props.selectedItems.length > 0 ? 'file.statusSelected' : 'file.statusDirectory'
  return t(key, {
    count: statusItems.value.length,
    size: formatSize(statusFileBytes.value)
  })
})

const focusedIndex = ref<number | null>(null)
const anchorIndex = ref<number | null>(null)
const dragActive = ref(false)
const dragAnchor = ref<number | null>(null)
const dragOverIndex = ref<number | null>(null)
const blankDragActive = ref(false)
const blankDragPathSet = ref(new Set<string>())

function clamp(value: number, min: number, max: number) {
  if (max < min) return min
  return Math.min(Math.max(value, min), max)
}

function clampIndex(index: number) {
  if (sortedItems.value.length === 0) return -1
  return Math.min(Math.max(index, 0), sortedItems.value.length - 1)
}

function setRowRef(el: unknown, index: number) {
  rowRefs.value[index] = el instanceof HTMLElement ? el : null
}

async function focusRow(index: number, options: { scrollIntoView?: boolean } = {}) {
  const next = clampIndex(index)
  if (next < 0) return
  focusedIndex.value = next
  const shouldScroll = options.scrollIntoView ?? true
  if (shouldScroll) scrollIndexIntoView(next)
  await nextTick()
  const row = rowRefs.value[next]
  row?.focus({ preventScroll: !shouldScroll })
}

function scrollIndexIntoView(index: number) {
  const body = bodyRef.value
  if (!body) return

  const stickyOffset = parentSlotHeight.value
  const rowTop = FILE_BODY_CONTENT_TOP + stickyOffset + index * FILE_ROW_SLOT_HEIGHT
  const rowBottom = rowTop + FILE_ROW_SLOT_HEIGHT
  const visibleTop = body.scrollTop + stickyOffset
  const visibleBottom = body.scrollTop + body.clientHeight

  if (rowTop < visibleTop) {
    body.scrollTop = Math.max(0, rowTop - FILE_BODY_CONTENT_TOP - stickyOffset)
  } else if (rowBottom > visibleBottom) {
    body.scrollTop = rowBottom - body.clientHeight
  }

  updateVirtualMetrics()
}

function emitSelection(paths: Set<string>, primary: FileItem | null) {
  const selected = sortedItems.value.filter(item => paths.has(item.path))
  const safePrimary = primary && paths.has(primary.path) ? primary : (selected[selected.length - 1] ?? null)
  emit('selection-change', selected, safePrimary)
}

function selectSingle(index: number) {
  const item = sortedItems.value[index]
  if (!item) return
  anchorIndex.value = index
  focusedIndex.value = index
  emitSelection(new Set([item.path]), item)
}

function toggleSelection(index: number) {
  const item = sortedItems.value[index]
  if (!item) return
  const next = new Set(selectedPathSet.value)
  if (next.has(item.path)) next.delete(item.path)
  else next.add(item.path)
  anchorIndex.value = index
  focusedIndex.value = index
  emitSelection(next, item)
}

function selectRange(start: number, end: number) {
  const next = new Set<string>()
  const from = Math.min(start, end)
  const to = Math.max(start, end)
  for (let index = from; index <= to; index += 1) {
    const item = sortedItems.value[index]
    if (item) next.add(item.path)
  }
  focusedIndex.value = end
  emitSelection(next, sortedItems.value[end] ?? null)
}

function selectAll() {
  const next = new Set(sortedItems.value.map(item => item.path))
  const primary = focusedIndex.value === null ? sortedItems.value[0] : sortedItems.value[focusedIndex.value]
  anchorIndex.value = 0
  emitSelection(next, primary ?? null)
}

function clearSelection() {
  anchorIndex.value = null
  emitSelection(new Set(), null)
  finishSelection()
}

const exportDragPathSet = ref(new Set<string>())
const exportDragArmed = ref(false)
const exportDragActive = ref(false)
const moveDropTargetPath = ref<string | null>(null)
const uploadDropTargetPath = ref<string | null>(null)
const deferredOpenGesture = ref<{ x: number; y: number; time: number } | null>(null)

let blankDragStartX = 0
let blankDragStartY = 0
let blankDragCurrentX = 0
let blankDragCurrentY = 0
let longPressTimer: number | null = null
let lastRowClickGesture: { x: number; y: number; time: number } | null = null
let lastRowClickTimer: number | null = null
// Row whose multi-selection collapses once the press turns out to be a click.
let pendingSelectionCollapse: string | null = null
let pressIndex: number | null = null
let pressStartX = 0
let pressStartY = 0
let scrollResizeObserver: ResizeObserver | null = null
let isMounted = false

interface HoverPopoverState {
  item: FileItem
  left: number
  top: number
  meta: string
  symlinkText: string
}

const hoverPopoverRef = ref<HTMLElement | null>(null)
const hoverPopover = ref<HoverPopoverState | null>(null)
let hoverPopoverTimer: number | null = null
let hoverPopoverPath: string | null = null

function hideHoverPopover() {
  if (hoverPopoverTimer !== null) {
    window.clearTimeout(hoverPopoverTimer)
    hoverPopoverTimer = null
  }
  hoverPopoverPath = null
  hoverPopover.value = null
}

function handleRowMouseEnter(index: number, event: MouseEvent) {
  extendSelection(index, event)
  if (
    activeColumnResize.value ||
    dragActive.value ||
    blankDragActive.value ||
    exportDragActive.value ||
    exportDragArmed.value
  ) {
    hideHoverPopover()
    return
  }

  const item = sortedItems.value[index]
  const rowEl = event.currentTarget instanceof HTMLElement ? event.currentTarget : null
  if (!item || !rowEl) return

  if (hoverPopoverTimer !== null) {
    window.clearTimeout(hoverPopoverTimer)
    hoverPopoverTimer = null
  }
  hoverPopoverPath = item.path

  hoverPopoverTimer = window.setTimeout(() => {
    hoverPopoverTimer = null
    if (!isMounted || hoverPopoverPath !== item.path) return
    if (
      activeColumnResize.value ||
      dragActive.value ||
      blankDragActive.value ||
      exportDragActive.value
    ) {
      hoverPopover.value = null
      return
    }

    const headEl = rowEl.querySelector<HTMLElement>('.file-name-head')
    const isTruncated = headEl ? headEl.scrollWidth > headEl.clientWidth + 1 : false
    const treeWidth = treeRef.value?.getBoundingClientRect().width ?? Infinity
    const hasHiddenColumns = treeWidth < FILE_TREE_WIDE_MIN_WIDTH
    if (!isTruncated && !hasHiddenColumns && !item.is_symlink) {
      hoverPopover.value = null
      return
    }

    const metaParts: string[] = []
    if (item.type === 'file') {
      const formattedSize = formatSize(item.size)
      if (formattedSize) metaParts.push(formattedSize)
    }
    if (item.mtime) {
      const formattedDate = formatDate(item.mtime)
      if (formattedDate) metaParts.push(formattedDate)
    }

    const nameEl = rowEl.querySelector<HTMLElement>('.file-name-cell') ?? rowEl
    const nameRect = nameEl.getBoundingClientRect()
    const rowRect = rowEl.getBoundingClientRect()
    const viewportPad = 8
    const maxWidth = Math.min(420, window.innerWidth - viewportPad * 2)
    const initialLeft = clamp(
      nameRect.left,
      viewportPad,
      Math.max(viewportPad, window.innerWidth - maxWidth - viewportPad)
    )

    hoverPopover.value = {
      item,
      left: initialLeft,
      top: rowRect.bottom + 6,
      meta: metaParts.join(' · '),
      symlinkText: item.is_symlink ? itemTooltip(item) : ''
    }

    void nextTick(() => {
      const popEl = hoverPopoverRef.value
      const current = hoverPopover.value
      if (!popEl || !current || current.item.path !== item.path) return
      const popRect = popEl.getBoundingClientRect()
      const nextLeft = clamp(
        nameRect.left,
        viewportPad,
        Math.max(viewportPad, window.innerWidth - popRect.width - viewportPad)
      )
      let nextTop = rowRect.bottom + 6
      if (nextTop + popRect.height > window.innerHeight - viewportPad) {
        nextTop = Math.max(viewportPad, rowRect.top - popRect.height - 6)
      }
      hoverPopover.value = { ...current, left: nextLeft, top: nextTop }
    })
  }, HOVER_POPOVER_DELAY_MS)
}

function handleRowMouseLeave(path: string) {
  if (hoverPopoverPath === path) {
    hideHoverPopover()
  }
}

function beginSelect(index: number, event: MouseEvent) {
  event.stopPropagation()
  hideHoverPopover()
  // Clicking a row only moves focus. Scrolling here would slide the list under
  // the pressed pointer, which used to turn a plain click into a range select.
  focusRow(index, { scrollIntoView: false })
  finishFileDrag()
  pendingSelectionCollapse = null

  if (event.ctrlKey || event.metaKey) {
    event.preventDefault()
    toggleSelection(index)
    return
  }

  if (event.shiftKey) {
    event.preventDefault()
    const start = anchorIndex.value ?? focusedIndex.value ?? index
    selectRange(start, index)
    return
  }

  const item = sortedItems.value[index]
  if (!item) return

  if (selectedPathSet.value.has(item.path)) {
    anchorIndex.value = index
    focusedIndex.value = index
    // Collapsing a multi-selection waits for the click: pressing on one of the
    // selected rows may start a group drag that needs the whole selection.
    if (props.selectedItems.length > 1) pendingSelectionCollapse = item.path
    emitSelection(new Set(selectedPathSet.value), item)
  } else {
    selectSingle(index)
  }

  startLongPress(index, event)
}

function startLongPress(index: number, event: MouseEvent) {
  cancelLongPress()
  pressIndex = index
  pressStartX = event.clientX
  pressStartY = event.clientY
  longPressTimer = window.setTimeout(() => armFileDrag(index), LONG_PRESS_MS)
  window.addEventListener('mousemove', handlePressMove)
}

function cancelLongPress() {
  if (longPressTimer !== null) {
    window.clearTimeout(longPressTimer)
    longPressTimer = null
  }
}

function resetPressState() {
  cancelLongPress()
  pressIndex = null
  window.removeEventListener('mousemove', handlePressMove)
}

function handlePressMove(event: MouseEvent) {
  if (pressIndex === null || exportDragArmed.value) return
  if (
    Math.abs(event.clientX - pressStartX) < SELECT_DRAG_THRESHOLD &&
    Math.abs(event.clientY - pressStartY) < SELECT_DRAG_THRESHOLD
  )
    return
  cancelLongPress()
  pendingSelectionCollapse = null
  dragActive.value = true
  dragAnchor.value = pressIndex
  dragOverIndex.value = pressIndex
}

function armFileDrag(index: number) {
  const items = dragItemsForIndex(index)
  exportDragPathSet.value = new Set(items.map(item => item.path))
  exportDragArmed.value = items.length > 0
  dragActive.value = false
  dragAnchor.value = null
  dragOverIndex.value = null
}

function dragItemsForIndex(index: number) {
  const item = sortedItems.value[index]
  if (!item) return []
  if (selectedPathSet.value.has(item.path) && props.selectedItems.length > 0) {
    return sortedItems.value.filter(candidate => selectedPathSet.value.has(candidate.path))
  }
  return [item]
}

function beginBlankSelect(event: MouseEvent) {
  const body = bodyRef.value
  if (!body || isScrollbarEvent(body, event)) return
  const target = event.target
  if (target instanceof Element && target.closest('.file-row')) return

  event.preventDefault()
  hideHoverPopover()
  // Blank-area selection prevents the browser's default focus transfer. Take
  // focus from the terminal explicitly, without scrolling or changing selection.
  body.focus({ preventScroll: true })
  dragActive.value = false
  dragAnchor.value = null
  dragOverIndex.value = null
  blankDragActive.value = true
  blankDragStartX = event.clientX
  blankDragStartY = event.clientY
  blankDragCurrentX = event.clientX
  blankDragCurrentY = event.clientY
  updateBlankDragSelection()
  window.addEventListener('mousemove', handleBlankDragMove)
}

function handleBlankDragMove(event: MouseEvent) {
  if (!blankDragActive.value) return
  event.preventDefault()
  blankDragCurrentX = event.clientX
  blankDragCurrentY = event.clientY
  updateBlankDragSelection()
}

function updateBlankDragSelection() {
  const body = bodyRef.value
  const left = Math.min(blankDragStartX, blankDragCurrentX)
  const right = Math.max(blankDragStartX, blankDragCurrentX)
  const top = Math.min(blankDragStartY, blankDragCurrentY)
  const bottom = Math.max(blankDragStartY, blankDragCurrentY)
  const next = new Set<string>()
  const selectedIndices: number[] = []

  if (body && sortedItems.value.length > 0) {
    const bodyRect = body.getBoundingClientRect()
    const contentTop = bodyRect.top + FILE_BODY_CONTENT_TOP + parentSlotHeight.value - body.scrollTop
    const contentBottom = contentTop + sortedItems.value.length * FILE_ROW_SLOT_HEIGHT
    const intersectsHorizontally = right >= bodyRect.left && left <= bodyRect.right

    if (intersectsHorizontally && bottom >= contentTop && top <= contentBottom) {
      const firstIndex = clamp(
        Math.floor((top - contentTop) / FILE_ROW_SLOT_HEIGHT),
        0,
        sortedItems.value.length - 1
      )
      const lastIndex = clamp(
        Math.floor((bottom - contentTop) / FILE_ROW_SLOT_HEIGHT),
        0,
        sortedItems.value.length - 1
      )

      for (let index = firstIndex; index <= lastIndex; index += 1) {
        const item = sortedItems.value[index]
        if (!item) continue
        next.add(item.path)
        selectedIndices.push(index)
      }
    }
  }

  blankDragPathSet.value = next
  const primaryIndex =
    selectedIndices.length === 0
      ? null
      : blankDragCurrentY >= blankDragStartY
        ? selectedIndices[selectedIndices.length - 1]
        : selectedIndices[0]
  anchorIndex.value = selectedIndices[0] ?? null
  focusedIndex.value = primaryIndex
  emitSelection(next, primaryIndex === null ? null : sortedItems.value[primaryIndex] ?? null)
}

function extendSelection(index: number, event: MouseEvent) {
  if (pressIndex === null || exportDragArmed.value) return

  if (!dragActive.value) {
    // Rows can slide under a stationary pointer when the list scrolls or
    // re-renders. Starting a range selection there turned single clicks into
    // accidental drag selections, so require actual pointer movement.
    if (index === pressIndex) return
    if (
      Math.abs(event.clientX - pressStartX) < SELECT_DRAG_THRESHOLD &&
      Math.abs(event.clientY - pressStartY) < SELECT_DRAG_THRESHOLD
    ) {
      return
    }
    cancelLongPress()
    pendingSelectionCollapse = null
    dragActive.value = true
    dragAnchor.value = pressIndex
    dragOverIndex.value = pressIndex
  }

  if (dragAnchor.value === null) return
  dragOverIndex.value = index
  selectRange(dragAnchor.value, index)
}

function finishSelection() {
  if (blankDragActive.value) {
    window.removeEventListener('mousemove', handleBlankDragMove)
  }
  dragActive.value = false
  dragAnchor.value = null
  dragOverIndex.value = null
  blankDragActive.value = false
  blankDragPathSet.value = new Set()
  if (!exportDragActive.value) finishFileDrag()
  resetPressState()
}

function handleFileDragStart(index: number, event: DragEvent) {
  const item = sortedItems.value[index]
  if (!item || !exportDragArmed.value || !exportDragPathSet.value.has(item.path) || !event.dataTransfer) {
    event.preventDefault()
    finishFileDrag()
    return
  }

  const items = dragItemsForIndex(index)
  if (items.length === 0) {
    event.preventDefault()
    finishFileDrag()
    return
  }

  exportDragActive.value = true
  pendingSelectionCollapse = null
  hideHoverPopover()
  resetPressState()
  writeChemSSHFileDrag(event.dataTransfer, items)
  setDragImage(event, items)
}

function handleMoveDragOver(index: number, event: DragEvent) {
  const item = sortedItems.value[index]
  handleMoveDragOverItem(item, event)
}

function handleMoveDragOverItem(item: FileItem | undefined | null, event: DragEvent) {
  if (!item) return
  if (!hasChemSSHFileDrag(event)) {
    handleExternalDragOverItem(item, event)
    return
  }
  const payload = fileDragPayloadForEvent(event)
  if (!payload || !isValidMoveTarget(item, payload)) {
    if (event.dataTransfer) event.dataTransfer.dropEffect = 'none'
    if (moveDropTargetPath.value === item.path) moveDropTargetPath.value = null
    return
  }

  event.preventDefault()
  event.stopPropagation()
  moveDropTargetPath.value = item.path
  if (event.dataTransfer) event.dataTransfer.dropEffect = 'move'
}

// Files dragged in from Explorer/desktop are uploads. The parent `..` row stays
// a navigation shortcut; only real directory rows accept the drop.
function handleExternalDragOverItem(item: FileItem, event: DragEvent) {
  if (!hasFileDrag(event)) return
  if (item.type !== 'directory' || item.path === parentItem.value?.path) {
    setUploadDropTarget(null)
    return
  }
  event.preventDefault()
  event.stopPropagation()
  setUploadDropTarget(item.path)
  if (event.dataTransfer) event.dataTransfer.dropEffect = 'copy'
}

function setUploadDropTarget(path: string | null) {
  if (uploadDropTargetPath.value === path) return
  uploadDropTargetPath.value = path
  emit('upload-target-change', path)
}

function handleMoveDragLeave(index: number, event: DragEvent) {
  const item = sortedItems.value[index]
  handleMoveDragLeaveItem(item, event)
}

function handleMoveDragLeaveItem(item: FileItem | undefined | null, event: DragEvent) {
  if (!item) return
  if (uploadDropTargetPath.value === item.path) {
    const row = event.currentTarget instanceof HTMLElement ? event.currentTarget : null
    const related = event.relatedTarget instanceof Node ? event.relatedTarget : null
    if (row && related && row.contains(related)) return
    setUploadDropTarget(null)
    return
  }
  if (moveDropTargetPath.value !== item.path) return
  const row = event.currentTarget instanceof HTMLElement ? event.currentTarget : null
  const related = event.relatedTarget instanceof Node ? event.relatedTarget : null
  if (row && related && row.contains(related)) return
  moveDropTargetPath.value = null
}

function handleMoveDrop(index: number, event: DragEvent) {
  const item = sortedItems.value[index]
  handleMoveDropItem(item, event)
}

function handleMoveDropItem(item: FileItem | undefined | null, event: DragEvent) {
  if (!item) return
  if (!hasChemSSHFileDrag(event) && hasFileDrag(event)) {
    if (item.type !== 'directory' || item.path === parentItem.value?.path) return
    event.preventDefault()
    event.stopPropagation()
    setUploadDropTarget(null)
    emit('upload-drop', item, event)
    return
  }
  if (hasChemSSHFileDrag(event)) event.preventDefault()
  const payload = fileDragPayloadForEvent(event)
  moveDropTargetPath.value = null
  if (!payload || !isValidMoveTarget(item, payload)) return

  event.preventDefault()
  event.stopPropagation()
  emit('move-items', payload.items, item)
  finishFileDrag()
}

function fileDragPayloadForEvent(event: DragEvent) {
  return readChemSSHFileDrag(event.dataTransfer, { allowActiveFallback: event.type === 'dragover' || event.type === 'dragenter' })
}

function isValidMoveTarget(target: FileItem, payload: ChemSSHFileDragPayload) {
  if (target.type !== 'directory' || payload.paths.length === 0) return false
  const targetPath = normalizePath(target.path)
  return payload.items.every(item => {
    const sourcePath = normalizePath(item.path)
    if (sourcePath === targetPath) return false
    if (item.type === 'directory' && isPathInside(targetPath, sourcePath)) return false
    return true
  })
}

function normalizePath(path: string) {
  return path.replace(/\\/g, '/').replace(/\/+$/, '')
}

function isPathInside(path: string, parent: string) {
  return path === parent || path.startsWith(`${parent}/`)
}

function setDragImage(event: DragEvent, items: FileItem[]) {
  if (!event.dataTransfer) return
  const image = document.createElement('div')
  image.className = 'file-drag-image'
  image.textContent = items.length === 1 ? items[0].name : `${items.length} files`
  document.body.appendChild(image)
  event.dataTransfer.setDragImage(image, 12, 12)
  window.setTimeout(() => image.remove(), 0)
}

function finishFileDrag() {
  cancelLongPress()
  exportDragActive.value = false
  exportDragArmed.value = false
  exportDragPathSet.value = new Set()
  moveDropTargetPath.value = null
  setUploadDropTarget(null)
  clearActiveChemSSHFileDragPayload()
}

function isInDragRange(index: number) {
  const item = sortedItems.value[index]
  if (item && blankDragPathSet.value.has(item.path)) return true
  if (!dragActive.value || dragAnchor.value === null || dragOverIndex.value === null) return false
  const from = Math.min(dragAnchor.value, dragOverIndex.value)
  const to = Math.max(dragAnchor.value, dragOverIndex.value)
  return index >= from && index <= to
}

function moveFocus(index: number, event: KeyboardEvent) {
  event.preventDefault()
  const next = clampIndex(index)
  if (next < 0) return
  const current = focusedIndex.value ?? next
  focusRow(next)

  if (event.shiftKey) {
    const start = anchorIndex.value ?? current
    anchorIndex.value = start
    selectRange(start, next)
    return
  }

  if (event.ctrlKey || event.metaKey) return
  selectSingle(next)
}

function handleKeydown(index: number, event: KeyboardEvent) {
  const key = event.key

  if ((event.ctrlKey || event.metaKey) && key.toLowerCase() === 'a') {
    event.preventDefault()
    selectAll()
    return
  }

  if (key === 'ArrowDown') {
    moveFocus(index + 1, event)
  } else if (key === 'ArrowUp') {
    moveFocus(index - 1, event)
  } else if (key === 'Home') {
    moveFocus(0, event)
  } else if (key === 'End') {
    moveFocus(sortedItems.value.length - 1, event)
  } else if (key === 'PageDown') {
    moveFocus(index + 10, event)
  } else if (key === 'PageUp') {
    moveFocus(index - 10, event)
  } else if (key === ' ') {
    event.preventDefault()
    toggleSelection(index)
  } else if (key === 'Escape') {
    event.preventDefault()
    clearSelection()
  } else if (key === 'Enter') {
    event.preventDefault()
    handleOpen(index)
  } else if (key === 'Delete') {
    if (event.repeat || event.ctrlKey || event.metaKey || event.altKey || event.shiftKey) return
    if (props.selectedItems.length === 0) return
    event.preventDefault()
    emit('delete')
  }
}

function handleOpen(index: number) {
  const item = sortedItems.value[index]
  if (item) emit('open', item)
}

function handleRowClick(index: number, event: MouseEvent) {
  if (event.button !== 0) return
  if (isDoubleClickGesture(event)) {
    pendingSelectionCollapse = null
    if (props.loading) {
      queueDeferredOpenGesture(event)
      return
    }
    clearClickGesture()
    handleOpen(index)
    return
  }

  // A plain click on a row that was part of a multi-selection leaves just that
  // row selected, matching the launcher SFTP page.
  const collapsePath = pendingSelectionCollapse
  pendingSelectionCollapse = null
  if (!collapsePath) return
  const item = sortedItems.value[index]
  if (!item || item.path !== collapsePath) return
  anchorIndex.value = index
  focusedIndex.value = index
  emitSelection(new Set([item.path]), item)
}

function handleParentRowClick(event: MouseEvent) {
  if (event.button !== 0) return
  if (isDoubleClickGesture(event)) {
    if (props.loading) {
      queueDeferredOpenGesture(event)
      return
    }
    clearClickGesture()
    emit('open', parentItem.value!)
  }
}

function isDoubleClickGesture(event: MouseEvent) {
  const now = performance.now()
  const previous = lastRowClickGesture
  lastRowClickGesture = { x: event.clientX, y: event.clientY, time: now }

  if (!previous) {
    scheduleClickGestureClear()
    return false
  }

  const withinTime = now - previous.time <= DOUBLE_CLICK_MS
  const withinDistance =
    Math.abs(event.clientX - previous.x) <= DOUBLE_CLICK_DISTANCE &&
    Math.abs(event.clientY - previous.y) <= DOUBLE_CLICK_DISTANCE
  scheduleClickGestureClear()
  return withinTime && withinDistance
}

function scheduleClickGestureClear() {
  if (lastRowClickTimer !== null) {
    window.clearTimeout(lastRowClickTimer)
  }
  lastRowClickTimer = window.setTimeout(() => {
    clearClickGesture()
  }, DOUBLE_CLICK_MS)
}

function clearClickGesture() {
  if (lastRowClickTimer !== null) {
    window.clearTimeout(lastRowClickTimer)
    lastRowClickTimer = null
  }
  lastRowClickGesture = null
}

function queueDeferredOpenGesture(event: MouseEvent) {
  deferredOpenGesture.value = {
    x: event.clientX,
    y: event.clientY,
    time: performance.now()
  }
}

function resolveDeferredOpenGesture() {
  const gesture = deferredOpenGesture.value
  if (!gesture) return
  deferredOpenGesture.value = null
  clearClickGesture()
  if (performance.now() - gesture.time > DEFERRED_OPEN_MAX_AGE) return

  const row = resolveRowAtPoint(gesture.x, gesture.y)
  if (!row) return
  if (row.role === 'parent') {
    if (parentItem.value) emit('open', parentItem.value)
    return
  }

  const item = sortedItems.value.find(candidate => candidate.path === row.path)
  if (item) emit('open', item)
}

function resolveRowAtPoint(x: number, y: number) {
  const element = document.elementFromPoint(x, y)
  const row = element instanceof Element ? element.closest<HTMLElement>('.file-row') : null
  if (!row) return null
  const path = row.dataset.filePath
  if (!path) return null
  return {
    role: (row.dataset.fileRole === 'parent' ? 'parent' : 'item') as 'parent' | 'item',
    path
  }
}

function openContextMenu(index: number, event: MouseEvent) {
  const item = sortedItems.value[index]
  if (!item) return
  event.stopPropagation()
  hideHoverPopover()
  focusedIndex.value = index
  if (!selectedPathSet.value.has(item.path)) {
    selectSingle(index)
  }
  emit('context-menu', item, event)
}

// Rows handle their own menu; anything else in the tree (blank space, header,
// status line) gets the directory-level menu instead of the browser's.
function handleRootContextMenu(event: MouseEvent) {
  const target = event.target
  if (target instanceof Element && target.closest('.file-row')) return
  hideHoverPopover()
  finishSelection()
  emit('blank-context-menu', event)
}

function itemTooltip(item: FileItem) {
  if (!item.is_symlink) return item.path
  const target = item.link_target || ''
  if (item.link_broken) {
    return target ? t('file.symlinkBrokenWithTarget', { target }) : t('file.symlinkBroken')
  }
  return target ? t('file.symlinkTarget', { target }) : item.path
}

function isPreviewableItem(item: FileItem) {
  return item.preview_type === 'structure' || item.preview_type === 'image' || hasActivePreviewProvider(item, props.previewProviders)
}

function systemIconUrl(item: FileItem | null) {
  if (!item || !props.systemIconProvider?.enabled) return null
  if (item.type === 'directory' && isPreviewableItem(item)) return null
  if (failedSystemIconKeys.value.has(launcherBridgeIconFailureKey(item))) return null
  return props.systemIconProvider.iconUrl(item)
}

function handleSystemIconError(item: FileItem) {
  const next = new Set(failedSystemIconKeys.value)
  next.add(launcherBridgeIconFailureKey(item))
  failedSystemIconKeys.value = next
}

function formatSize(value: number | null) {
  if (value === null || value === undefined) return ''
  if (value < 1024) return `${value} B`
  if (value < 1024 * 1024) return `${(value / 1024).toFixed(1)} KB`
  return `${(value / 1024 / 1024).toFixed(1)} MB`
}

function formatDate(value: string) {
  const date = new Date(value)
  if (Number.isNaN(date.getTime())) return value
  return date.toLocaleString(locale.value === 'zh' ? 'zh-CN' : 'en-US')
}

function syncFocusedSelection() {
  if (props.selectedItems.length === 0) {
    anchorIndex.value = null
    return
  }

  const primary = props.selectedItems[props.selectedItems.length - 1]
  const index = sortedItems.value.findIndex(item => item.path === primary.path)
  if (index >= 0 && !dragActive.value && !blankDragActive.value) {
    focusedIndex.value = index
    anchorIndex.value ??= index
  }
}

watch(
  () => props.selectedItems.map(item => item.path).join('\u0000'),
  syncFocusedSelection,
  { immediate: true }
)

watch(activeColumnResize, value => {
  if (value) hideHoverPopover()
})

watch(
  sortedItems,
  () => {
    hideHoverPopover()
    rowRefs.value = []
    syncFocusedSelection()
    void nextTick(updateVirtualMetrics)
  }
)

watch(
  () => props.loading,
  (loading, previousLoading) => {
    if (previousLoading && !loading) {
      void nextTick(resolveDeferredOpenGesture)
    }
  }
)

onMounted(() => {
  isMounted = true
  window.addEventListener('mouseup', finishSelection)
  void nextTick(() => {
    if (!isMounted) return
    updateVirtualMetrics()
    scrollResizeObserver = new ResizeObserver(updateVirtualMetrics)
    if (bodyRef.value) scrollResizeObserver.observe(bodyRef.value)
    if (treeRef.value) scrollResizeObserver.observe(treeRef.value)
  })
})

onBeforeUnmount(() => {
  isMounted = false
  hideHoverPopover()
  stopScrollbarThumbDrag()
  scrollResizeObserver?.disconnect()
  scrollResizeObserver = null
  clearClickGesture()
  deferredOpenGesture.value = null
  window.removeEventListener('mouseup', finishSelection)
  window.removeEventListener('mousemove', handleBlankDragMove)
  window.removeEventListener('mousemove', handlePressMove)
  cancelLongPress()
})

defineExpose({
  getScrollTop: () => bodyRef.value?.scrollTop ?? 0,
  setScrollTop: (top: number) => {
    if (!bodyRef.value) return
    bodyRef.value.scrollTop = Math.max(0, top)
    updateVirtualMetrics()
  }
})
</script>
