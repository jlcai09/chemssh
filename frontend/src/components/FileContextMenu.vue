<template>
  <div ref="menu" class="file-context-menu" role="menu" :style="style" @click.stop @contextmenu.prevent>
    <slot />
  </div>
</template>

<script setup lang="ts">
import { onBeforeUnmount, onMounted, ref, watch } from 'vue'
import { clampContextMenuPosition } from '../utils/contextMenuPosition'

const props = defineProps<{ x: number; y: number }>()
const menu = ref<HTMLElement | null>(null)
const style = ref({ left: '0px', top: '0px', visibility: 'hidden' as 'hidden' | 'visible' })
const observer = new ResizeObserver(position)

function position() {
  const rect = menu.value?.getBoundingClientRect()
  if (!rect) return
  const { left, top } = clampContextMenuPosition(props.x, props.y, rect.width, rect.height, window.innerWidth, window.innerHeight)
  style.value = { left: `${left}px`, top: `${top}px`, visibility: 'visible' }
}

watch(() => [props.x, props.y], position, { flush: 'post' })
onMounted(() => {
  if (menu.value) observer.observe(menu.value)
  window.addEventListener('resize', position)
  position()
})
onBeforeUnmount(() => {
  observer.disconnect()
  window.removeEventListener('resize', position)
})
</script>
