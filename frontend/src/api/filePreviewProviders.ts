import type { FileItem } from './files'
import { extensionFromName } from './fileTypes'
import type { StructureSource } from '../types/structure'

export interface FilePreviewProvider {
  id: string
  pluginId?: string
  panelId?: string
  title: string
  priority?: number
  apiBase?: string
  accepts?: {
    extensions?: string[]
    filenames?: string[]
    preview_types?: string[]
  }
  probe?: {
    method?: string
    apiPath?: string
  }
  open?: {
    mode?: string
    reuse?: string
    structureSource?: StructureSource
  }
}

export interface PreviewProbeResponse {
  can_preview?: boolean
  reason?: string | null
}

function isLocalApiPath(path: unknown): path is string {
  return typeof path === 'string' && /^\/[A-Za-z0-9_.~-]+(?:\/[A-Za-z0-9_.~-]+)*$/.test(path) &&
    !path.split('/').some(segment => segment === '.' || segment === '..')
}

export function validatePluginPreviewProvider(
  candidate: unknown,
  pluginId: string,
  apiBase: string
): FilePreviewProvider | null {
  if (!candidate || typeof candidate !== 'object' || Array.isArray(candidate)) return null
  const provider = candidate as FilePreviewProvider
  if (!/^[a-z0-9][a-z0-9_-]*$/.test(pluginId) || !isLocalApiPath(apiBase) || apiBase !== `/api/plugins/${pluginId}/api` ||
      typeof provider.id !== 'string' || !provider.id || typeof provider.title !== 'string') return null
  if (provider.apiBase !== undefined && provider.apiBase !== apiBase) return null
  if (provider.probe && (!isLocalApiPath(provider.probe.apiPath) || provider.probe.apiPath.startsWith('//') ||
      (provider.probe.method !== undefined && provider.probe.method !== 'POST'))) return null
  const source = provider.open?.structureSource
  if (source && (!isLocalApiPath(source.apiBase) || !source.apiBase.startsWith(`${apiBase}/`) ||
      source.apiBase.startsWith('//') || typeof source.id !== 'string' || typeof source.parser !== 'string')) return null
  if (provider.open && provider.open.mode !== undefined && provider.open.mode !== 'preview-window') return null
  if (provider.open && provider.open.reuse !== undefined && provider.open.reuse !== 'preview-tab') return null
  for (const values of [provider.accepts?.extensions, provider.accepts?.filenames, provider.accepts?.preview_types]) {
    if (values !== undefined && (!Array.isArray(values) || values.some(value => typeof value !== 'string'))) return null
  }
  return { ...provider, pluginId, apiBase }
}

export function providerMatchesItem(provider: FilePreviewProvider, item: FileItem) {
  const accepts = provider.accepts
  if (!accepts) return true
  const extension = (item.extension || extensionFromName(item.name)).toLowerCase()
  const extensions = (accepts.extensions ?? []).map(value => value.toLowerCase())
  const filenames = (accepts.filenames ?? []).map(value => value.toLowerCase())
  const previewTypes = accepts.preview_types ?? []
  const matchesExtension = extensions.length === 0 || extensions.includes(extension)
  const matchesFilename = filenames.length === 0 || filenames.includes(item.name.toLowerCase())
  const matchesPreviewType = previewTypes.length === 0 || previewTypes.includes(item.preview_type)
  return matchesExtension && matchesFilename && matchesPreviewType
}

export function hasActivePreviewProvider(item: FileItem, providers: FilePreviewProvider[] = []) {
  if (item.type !== 'file') return false
  return providers.some(provider => providerMatchesItem(provider, item))
}
