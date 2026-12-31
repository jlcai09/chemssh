<template>
  <div
    ref="containerRef"
    class="codemirror-text-editor"
    :class="{ 'is-readonly': readonly }"
    :style="editorStyle"
  />
</template>

<script setup lang="ts">
import { computed, onBeforeUnmount, onMounted, ref, watch } from 'vue'
import { basicSetup } from 'codemirror'
import { Compartment, EditorSelection, EditorState, Prec, type Extension, Transaction } from '@codemirror/state'
import { EditorView, keymap } from '@codemirror/view'
import { indentUnit, StreamLanguage } from '@codemirror/language'
import { indentWithTab } from '@codemirror/commands'
import { openSearchPanel, search } from '@codemirror/search'
import { locale } from '../i18n'

const props = withDefaults(
  defineProps<{
    modelValue: string
    path?: string | null
    readonly?: boolean
    wordWrap?: boolean
  }>(),
  {
    path: null,
    readonly: false,
    wordWrap: true
  }
)

const emit = defineEmits<{
  'update:modelValue': [value: string]
  save: []
}>()

const MIN_FONT_SIZE = 10
const MAX_FONT_SIZE = 28
const DEFAULT_FONT_SIZE = 13

const containerRef = ref<HTMLElement | null>(null)
const fontSize = ref(DEFAULT_FONT_SIZE)

const editorStyle = computed(() => ({
  '--cm-editor-font-size': `${fontSize.value}px`,
  '--cm-editor-line-height': `${Math.round(fontSize.value * 1.6)}px`
}))

const languageCompartment = new Compartment()
const readOnlyCompartment = new Compartment()
const phrasesCompartment = new Compartment()
const wrapCompartment = new Compartment()

let view: EditorView | null = null
let syncing = false
let languageLoadToken = 0

const zhPhrases: Record<string, string> = {
  'Go to line': '跳转到行',
  go: '跳转',
  Find: '查找',
  Replace: '替换',
  next: '下一个',
  previous: '上一个',
  all: '全部',
  'match case': '区分大小写',
  'by word': '全字匹配',
  regexp: '正则',
  replace: '替换',
  'replace all': '全部替换',
  close: '关闭',
  'current match': '当前匹配',
  'on line': '位于第',
  'replaced match on line $': '已替换第 $ 行的匹配',
  'replaced $ matches': '已替换 $ 处匹配'
}

function normalizeLF(text: string): string {
  return text.replace(/\r\n?/g, '\n')
}

function readOnlyExtension(readonly: boolean): Extension {
  // 仅使用 EditorState.readOnly（不禁用 EditorView.editable），确保只读态仍可聚焦、
  // 选中复制并拦截 Ctrl/Cmd+F 打开 CodeMirror 搜索面板，而非穿透到浏览器原生查找。
  return EditorState.readOnly.of(readonly)
}

function phrasesExtension(currentLocale: string): Extension {
  return EditorState.phrases.of(currentLocale === 'zh' ? zhPhrases : {})
}

function wordWrapExtension(enabled: boolean): Extension {
  return enabled ? EditorView.lineWrapping : []
}

// 语言包按需懒加载：避免首屏或编辑器主 chunk 打包所有语法解析器，仅在打开对应文件时动态 import。
const loadedLanguages = new Map<string, Extension>()

const languageLoaders: Record<string, () => Promise<Extension>> = {
  python: async () => (await import('@codemirror/lang-python')).python(),
  shell: async () => {
    const { shell } = await import('@codemirror/legacy-modes/mode/shell')
    return StreamLanguage.define(shell)
  },
  javascript: async () => (await import('@codemirror/lang-javascript')).javascript({ jsx: false, typescript: false }),
  jsx: async () => (await import('@codemirror/lang-javascript')).javascript({ jsx: true, typescript: false }),
  typescript: async () => (await import('@codemirror/lang-javascript')).javascript({ jsx: false, typescript: true }),
  tsx: async () => (await import('@codemirror/lang-javascript')).javascript({ jsx: true, typescript: true }),
  json: async () => (await import('@codemirror/lang-json')).json(),
  yaml: async () => (await import('@codemirror/lang-yaml')).yaml(),
  html: async () => (await import('@codemirror/lang-html')).html(),
  css: async () => (await import('@codemirror/lang-css')).css(),
  markdown: async () => (await import('@codemirror/lang-markdown')).markdown(),
  xml: async () => (await import('@codemirror/lang-xml')).xml()
}

function languageForPath(path?: string | null): string {
  const name = (path ?? '').split(/[\\/]/).pop()?.toLowerCase() ?? ''
  const extension = name.includes('.') ? name.split('.').pop() : ''

  if (extension === 'py') return 'python'
  if (['sh', 'bash', 'zsh', 'csh', 'ksh', 'script'].includes(extension ?? '')) return 'shell'
  if (extension === 'jsx') return 'jsx'
  if (['js', 'mjs', 'cjs'].includes(extension ?? '')) return 'javascript'
  if (extension === 'tsx') return 'tsx'
  if (['ts', 'mts', 'cts'].includes(extension ?? '')) return 'typescript'
  if (extension === 'json') return 'json'
  if (['yaml', 'yml'].includes(extension ?? '')) return 'yaml'
  if (['html', 'htm'].includes(extension ?? '')) return 'html'
  if (extension === 'css') return 'css'
  if (['md', 'markdown'].includes(extension ?? '')) return 'markdown'
  if (['xml', 'xsd'].includes(extension ?? '')) return 'xml'
  if (['log', 'out', 'err', 'txt', 'dat', 'inp', 'in'].includes(extension ?? '')) return 'plaintext'
  if (['incar', 'poscar', 'potcar', 'kpoints', 'outcar', 'oszicar'].includes(name)) return 'plaintext'
  return 'plaintext'
}

async function loadLanguageExtension(language: string): Promise<Extension> {
  if (language === 'plaintext') return []
  const cached = loadedLanguages.get(language)
  if (cached) return cached
  const loader = languageLoaders[language]
  if (!loader) return []
  const extension = await loader()
  loadedLanguages.set(language, extension)
  return extension
}

async function applyLanguage(path?: string | null) {
  const token = ++languageLoadToken
  const language = languageForPath(path)
  const extension = await loadLanguageExtension(language)
  if (!view || token !== languageLoadToken) return
  view.dispatch({
    effects: languageCompartment.reconfigure(extension)
  })
}

function setEditorValue(value: string) {
  if (!view) return
  const normalized = normalizeLF(value)
  const current = view.state.doc.toString()
  if (current === normalized) return

  syncing = true
  const maxPos = normalized.length
  const nextSelection = EditorSelection.create(
    view.state.selection.ranges.map(range =>
      EditorSelection.range(Math.min(range.anchor, maxPos), Math.min(range.head, maxPos))
    ),
    view.state.selection.mainIndex
  )
  view.dispatch({
    changes: { from: 0, to: current.length, insert: normalized },
    selection: nextSelection,
    annotations: Transaction.addToHistory.of(false)
  })
  syncing = false
}

function handleWheel(event: WheelEvent) {
  if (!event.ctrlKey && !event.metaKey) return
  if (event.deltaY === 0) return
  event.preventDefault()
  const delta = event.deltaY < 0 ? 1 : -1
  fontSize.value = Math.min(MAX_FONT_SIZE, Math.max(MIN_FONT_SIZE, fontSize.value + delta))
}

onMounted(() => {
  const container = containerRef.value
  if (!container) return

  const initialDoc = normalizeLF(props.modelValue)
  const highPriorityKeymap = Prec.highest(
    keymap.of([
      {
        key: 'Mod-s',
        preventDefault: true,
        run: () => {
          emit('save')
          return true
        }
      },
      {
        key: 'Mod-f',
        preventDefault: true,
        run: openSearchPanel
      }
    ])
  )

  const state = EditorState.create({
    doc: initialDoc,
    extensions: [
      basicSetup,
      search({ top: true }),
      wrapCompartment.of(wordWrapExtension(props.wordWrap)),
      indentUnit.of('  '),
      EditorState.tabSize.of(2),
      keymap.of([indentWithTab]),
      highPriorityKeymap,
      languageCompartment.of([]),
      readOnlyCompartment.of(readOnlyExtension(props.readonly)),
      phrasesCompartment.of(phrasesExtension(locale.value)),
      EditorView.updateListener.of(update => {
        if (!update.docChanged || syncing) return
        emit('update:modelValue', normalizeLF(update.state.doc.toString()))
      })
    ]
  })

  view = new EditorView({
    state,
    parent: container
  })

  container.addEventListener('wheel', handleWheel, { passive: false })

  void applyLanguage(props.path)
})

watch(
  () => props.modelValue,
  value => setEditorValue(value)
)

watch(
  () => props.path,
  path => {
    void applyLanguage(path)
  }
)

watch(
  () => props.readonly,
  readonly => {
    view?.dispatch({
      effects: readOnlyCompartment.reconfigure(readOnlyExtension(readonly))
    })
  }
)

watch(
  () => props.wordWrap,
  enabled => {
    view?.dispatch({
      effects: wrapCompartment.reconfigure(wordWrapExtension(enabled))
    })
  }
)

watch(locale, nextLocale => {
  view?.dispatch({
    effects: phrasesCompartment.reconfigure(phrasesExtension(nextLocale))
  })
})

onBeforeUnmount(() => {
  containerRef.value?.removeEventListener('wheel', handleWheel)
  view?.destroy()
  view = null
})
</script>
