<template>
  <button class="context-menu-item" type="button" role="menuitem" @click="open('default')">
    <el-icon><Document /></el-icon>
    <span>{{ t(canOpen('default') ? 'context.openLocal' : 'canvas.window.preview') }}</span>
    <span />
  </button>
  <button
    v-if="canOpen('text') || item.preview_type === 'text'"
    class="context-menu-item"
    type="button"
    role="menuitem"
    @click="open('text')"
  >
    <el-icon><EditPen /></el-icon>
    <span>{{ t(canOpen('text') ? 'context.openNotepad' : 'preview.edit') }}</span>
    <span />
  </button>
</template>

<script setup lang="ts">
import { Document, EditPen } from '@element-plus/icons-vue'
import { ElMessage } from 'element-plus'
import type { FileItem } from '../api/files'
import { canLauncherOpenItem, openWithLocalApp, openWithNotepad, type LauncherBridgeCapabilities } from '../api/launcherBridge'
import { useSystemStore } from '../stores/system'
import { t } from '../i18n'

const props = defineProps<{ item: FileItem; capabilities?: LauncherBridgeCapabilities | null }>()
const emit = defineEmits<{ close: []; preview: [item: FileItem, editText: boolean] }>()
const system = useSystemStore()

function canOpen(mode: 'default' | 'text') {
  return canLauncherOpenItem(props.item, mode, props.capabilities, system.systemInfo)
}

async function open(mode: 'default' | 'text') {
  const { item, capabilities } = props
  const local = canOpen(mode)
  emit('close')
  if (!local) {
    emit('preview', item, mode === 'text')
    return
  }
  try {
    const openFile = mode === 'text' ? openWithNotepad : openWithLocalApp
    await openFile(item.path, capabilities)
    ElMessage.success(t('message.localOpenStarted'))
  } catch (error) {
    ElMessage.error(error instanceof Error ? error.message : t('message.localOpenFailed'))
  }
}
</script>
