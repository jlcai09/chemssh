<template>
  <button
    ref="trigger"
    type="button"
    class="context-menu-item has-submenu"
    role="menuitem"
    aria-haspopup="menu"
    :aria-expanded="open"
    @mouseenter="show"
    @mouseleave="scheduleClose"
    @focusout="scheduleClose"
    @click.stop="show"
    @keydown.enter.prevent="focusFirst"
    @keydown.space.prevent="focusFirst"
    @keydown.right.prevent="focusFirst"
  >
    <slot name="label" />
  </button>
  <Teleport to="body">
    <div v-if="open" ref="submenu" class="file-context-menu context-submenu" role="menu"
      :style="style" @mouseenter="cancelClose" @mouseleave="scheduleClose" @focusin="cancelClose"
      @focusout="scheduleClose" @click.stop @contextmenu.prevent @keydown.left.prevent="returnToTrigger"
    >
      <slot />
    </div>
  </Teleport>
</template>

<script setup lang="ts">
import { nextTick, onBeforeUnmount, ref, watch } from 'vue'
import { positionContextSubmenu } from '../utils/contextMenuPosition'

const trigger = ref<HTMLElement | null>(null)
const submenu = ref<HTMLElement | null>(null)
const open = ref(false)
const style = ref({ left: '0px', top: '0px', visibility: 'hidden' as 'hidden' | 'visible' })
let timer: number | undefined
const observer = new ResizeObserver(position)

function position() {
  if (!open.value || !trigger.value || !submenu.value) return
  const anchor = trigger.value.getBoundingClientRect()
  const parent = trigger.value.closest('.file-context-menu')?.getBoundingClientRect()
  const rect = submenu.value.getBoundingClientRect()
  if (!parent || anchor.bottom <= parent.top || anchor.top >= parent.bottom) {
    open.value = false
    return
  }
  const { left, top } = positionContextSubmenu(parent, anchor.top, rect.width, rect.height, window.innerWidth, window.innerHeight)
  style.value = { left: `${left}px`, top: `${top}px`, visibility: 'visible' }
}

function cancelClose() {
  window.clearTimeout(timer)
}

function scheduleClose() {
  cancelClose()
  timer = window.setTimeout(() => {
    if (trigger.value?.matches(':hover') || submenu.value?.matches(':hover, :focus-within')) return
    open.value = false
  }, 120)
}

function show() {
  cancelClose()
  open.value = true
}

async function focusFirst() {
  show()
  await nextTick()
  submenu.value?.querySelector<HTMLElement>('button:not(:disabled)')?.focus()
}

function returnToTrigger() {
  open.value = false
  trigger.value?.focus()
}

watch(submenu, element => {
  observer.disconnect()
  window.removeEventListener('resize', position)
  window.removeEventListener('scroll', position, true)
  if (!element) {
    style.value.visibility = 'hidden'
    return
  }
  observer.observe(element)
  const parent = trigger.value?.closest('.file-context-menu')
  if (parent) observer.observe(parent)
  window.addEventListener('resize', position)
  window.addEventListener('scroll', position, true)
  position()
}, { flush: 'post' })

onBeforeUnmount(() => {
  cancelClose()
  observer.disconnect()
  window.removeEventListener('resize', position)
  window.removeEventListener('scroll', position, true)
})
</script>
