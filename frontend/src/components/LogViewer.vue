<template>
  <div class="log-viewer" :class="{ 'is-collapsed': collapsed, 'is-pinned': isPinned }">
    <div class="panel-header">
      <div class="log-title" :title="effectivePath || title">
        <span class="eyebrow">tail</span>
        <strong>{{ title }}</strong>
        <span v-if="isPinned" class="log-pinned-badge">{{ t('log.pinnedBadge') }}</span>
      </div>
      <div class="header-actions">
        <slot name="header-actions" />
        <template v-if="!collapsed">
          <el-input
            v-model="filterQuery"
            class="tail-filter-input"
            size="small"
            clearable
            :placeholder="t('log.filterPlaceholder')"
            :prefix-icon="Search"
          />
          <span v-if="filterActive" class="tail-filter-count">{{ filteredLineCount }}/{{ totalLineCount }}</span>
          <el-tooltip
            :content="isPinned ? t('log.unpin') : t('log.pin')"
            placement="bottom"
            popper-class="chemssh-passive-tooltip"
            :enterable="false"
            :show-after="500"
          >
            <el-button
              :icon="isPinned ? Lock : Unlock"
              circle
              size="small"
              :type="isPinned ? 'primary' : 'default'"
              :disabled="!effectivePath && !isPinned"
              @click="togglePin"
            />
          </el-tooltip>
          <el-popover trigger="click" placement="bottom-end" :width="220" popper-class="tail-settings-popper">
            <template #reference>
              <el-button
                :icon="Refresh"
                circle
                size="small"
                :type="autoRefresh ? 'success' : 'default'"
                :loading="loading"
                :title="refreshButtonTooltip"
                :aria-label="refreshButtonTooltip"
              />
            </template>
            <div class="queue-menu-panel">
              <div class="queue-menu-title">{{ t('log.refreshSettings') }}</div>
              <el-switch v-model="autoRefresh" size="small" :active-text="t('log.auto')" />
              <label class="queue-refresh-input-row">
                <span>{{ t('log.tailLines') }}</span>
                <el-input-number
                  v-model="lines"
                  class="queue-refresh-input"
                  size="small"
                  :min="1"
                  :max="500"
                  :step="10"
                  :controls="false"
                />
              </label>
              <el-button size="small" text :disabled="!effectivePath" @click="refresh()">{{ t('queue.refreshNow') }}</el-button>
            </div>
          </el-popover>
        </template>
        <el-tooltip
          v-if="collapsible"
          :content="collapsed ? t('log.expand') : t('log.collapse')"
          placement="bottom"
          popper-class="chemssh-passive-tooltip"
          :enterable="false"
          :show-after="500"
        >
          <button
            class="log-collapse-toggle"
            type="button"
            :aria-label="collapsed ? t('log.expand') : t('log.collapse')"
            :aria-expanded="!collapsed"
            @click="collapsed = !collapsed"
          >
            <el-icon>
              <CaretTop v-if="collapsed" />
              <CaretBottom v-else />
            </el-icon>
          </button>
        </el-tooltip>
      </div>
    </div>
    <div v-show="!collapsed" class="log-content-wrap">
      <pre ref="contentRef" class="log-content" @scroll="handleContentScroll">{{ displayedContent || emptyMessage }}</pre>
      <button
        v-if="!followBottom && Boolean(displayedContent)"
        class="log-jump-bottom"
        type="button"
        @click="jumpToBottom"
      >
        <el-icon><Bottom /></el-icon>
        <span>{{ t('log.jumpBottom') }}</span>
      </button>
    </div>
  </div>
</template>

<script setup lang="ts">
import { computed, nextTick, onBeforeUnmount, ref, watch } from 'vue'
import { ElMessage } from 'element-plus'
import { Bottom, CaretBottom, CaretTop, Lock, Refresh, Search, Unlock } from '@element-plus/icons-vue'
import { tailFile } from '../api/files'
import { isImagePreviewPath } from '../api/fileTypes'
import { isBackendOffline } from '../api/backendHealth'
import { isBackendOfflineError } from '../api/http'
import { t } from '../i18n'

const props = defineProps<{
  path?: string | null
  initialLines?: number
  collapsible?: boolean
}>()

const collapsed = defineModel<boolean>('collapsed', { default: false })

const emit = defineEmits<{
  'lines-change': [lines: number]
}>()

const contentRef = ref<HTMLElement | null>(null)
const loading = ref(false)
const lines = ref(clampLines(props.initialLines ?? 20))
const autoRefresh = ref(false)
const content = ref('')
const pinnedPath = ref<string | null>(null)
const filterQuery = ref('')
const followBottom = ref(true)
let timer: number | undefined
let refreshSerial = 0

const isPinned = computed(() => Boolean(pinnedPath.value))
const effectivePath = computed(() => {
  const path = pinnedPath.value ?? props.path
  return path && !isImagePreviewPath(path) ? path : null
})
const title = computed(() => (effectivePath.value ? effectivePath.value.split(/[\\/]/).pop() : t('log.title')))
const refreshButtonTooltip = computed(() =>
  autoRefresh.value
    ? t('log.autoRefreshOnHint', { lines: lines.value })
    : t('log.refreshSettingsHint', { lines: lines.value })
)

const allLines = computed(() => (content.value ? content.value.split(/\r?\n/) : []))
const filterActive = computed(() => filterQuery.value.trim().length > 0)
const filteredLines = computed(() => {
  const q = filterQuery.value.trim().toLowerCase()
  if (!q) return allLines.value
  return allLines.value.filter(line => line.toLowerCase().includes(q))
})
const totalLineCount = computed(() => allLines.value.length)
const filteredLineCount = computed(() => filteredLines.value.length)
const displayedContent = computed(() => (filterActive.value ? filteredLines.value.join('\n') : content.value))
const emptyMessage = computed(() => (filterActive.value && content.value ? t('log.filterNoMatches') : t('log.empty')))

async function scrollToBottom() {
  await nextTick()
  if (!contentRef.value) return
  contentRef.value.scrollTop = contentRef.value.scrollHeight
}

function handleContentScroll() {
  const el = contentRef.value
  if (!el) return
  const distanceFromBottom = el.scrollHeight - el.scrollTop - el.clientHeight
  followBottom.value = distanceFromBottom <= 24
}

function jumpToBottom() {
  followBottom.value = true
  void scrollToBottom()
}

function togglePin() {
  if (pinnedPath.value) {
    pinnedPath.value = null
    return
  }
  if (effectivePath.value) {
    pinnedPath.value = effectivePath.value
  }
}

function lockToPath(targetPath: string, options: { autoRefresh?: boolean } = {}) {
  if (!targetPath) return
  pinnedPath.value = targetPath
  followBottom.value = true
  if (options.autoRefresh !== false) autoRefresh.value = true
  if (collapsed.value) collapsed.value = false
  void refresh()
  schedule()
}

function unlock() {
  pinnedPath.value = null
}

async function refresh(options: { background?: boolean } = {}) {
  const target = effectivePath.value
  const serial = ++refreshSerial
  if (!target) {
    loading.value = false
    content.value = ''
    return
  }
  loading.value = true
  try {
    const response = await tailFile(target, lines.value)
    if (serial !== refreshSerial) return
    content.value = response.content
    if (followBottom.value) {
      void scrollToBottom()
    }
  } catch (error) {
    if (serial !== refreshSerial) return
    if (options.background && isBackendOfflineError(error)) return
    ElMessage.error(error instanceof Error ? error.message : t('log.readFailed'))
  } finally {
    if (serial === refreshSerial) loading.value = false
  }
}

function schedule() {
  if (timer) window.clearInterval(timer)
  timer = undefined
  if (!autoRefresh.value || !effectivePath.value || collapsed.value) return
  timer = window.setInterval(() => {
    if (isBackendOffline.value) return
    void refresh({ background: true })
  }, 5000)
}

function clampLines(value: number) {
  if (!Number.isFinite(value)) return 20
  return Math.min(500, Math.max(1, Math.round(value)))
}

watch(
  effectivePath,
  () => {
    content.value = ''
    followBottom.value = true
    void refresh()
    schedule()
  },
  { immediate: true }
)

watch([autoRefresh, lines], () => {
  emit('lines-change', lines.value)
  schedule()
  void refresh()
})

watch(
  () => props.initialLines,
  value => {
    if (value === undefined) return
    const next = clampLines(value)
    if (next !== lines.value) lines.value = next
  }
)

watch(displayedContent, () => {
  if (followBottom.value) void scrollToBottom()
})

watch(collapsed, value => {
  if (!value) void refresh()
  schedule()
})

onBeforeUnmount(() => {
  if (timer) window.clearInterval(timer)
})

defineExpose({
  lockToPath,
  unlock,
  refresh
})
</script>
