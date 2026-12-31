import { withLauncherAuthScope } from './apiBase'
import { API_BASE, ApiError, applyAuthQuery, authHeaders, fetchWithAuthRetry } from './http'
import { isPathAllowedInWorkspace, isPathInsideWorkspace } from './workspaceScope'
import type { SystemInfo } from './system'
import type { FileItem } from './files'

export type LauncherBridgeCapabilities = {
  enabled: boolean
  version: number
  launcher?: string
  session_id?: string
  workspace_root?: string
  features: {
    system_icons?: boolean
    open_default?: boolean
    open_text?: boolean
    open_sync_events?: boolean
  }
  endpoints: {
    icon?: string
    open?: string
    open_text?: string
    sync_events?: string
  }
}

export type LauncherBridgeOpenResponse = {
  ok: boolean
  remote_path: string
  local_path?: string
}

export type LauncherBridgeSyncEvent = {
  seq: number
  time?: string
  remote_path: string
  local_path?: string
  status: 'done' | 'error' | string
  error?: string
}

export type LauncherClientIdentity = {
  enabled: boolean
  version: number
  client_id: string
  source?: string
}

let currentCapabilities: LauncherBridgeCapabilities | null = null

export async function loadLauncherBridgeCapabilities(): Promise<LauncherBridgeCapabilities | null> {
  try {
    const capabilities = await bridgeRequest<LauncherBridgeCapabilities>('/api/chemssh-bridge/capabilities', { cache: 'no-store' })
    if (!capabilities?.enabled) {
      currentCapabilities = null
      return null
    }
    currentCapabilities = {
      ...capabilities,
      features: capabilities.features ?? {},
      endpoints: capabilities.endpoints ?? {}
    }
    return currentCapabilities
  } catch {
    currentCapabilities = null
    return null
  }
}

export function launcherFileIconUrl(
  item: Pick<FileItem, 'name' | 'type'> & { preview_type?: FileItem['preview_type'] },
  size = 16
): string | null {
  const endpoint = currentCapabilities?.endpoints.icon
  if (!currentCapabilities?.enabled || !currentCapabilities.features.system_icons || !endpoint) return null
  if (item.type === 'directory' && item.preview_type === 'structure') return null
  const url = new URL(bridgeUrl(endpoint), window.location.href)
  url.searchParams.set('name', item.type === 'directory' ? 'folder' : item.name)
  url.searchParams.set('is_dir', item.type === 'directory' ? '1' : '0')
  url.searchParams.set('size', String(size))
  applyAuthQuery(url.searchParams)
  return withLauncherAuthScope(url)
}

export function canLauncherOpenItem(
  item: Pick<FileItem, 'type' | 'path'>,
  mode: 'default' | 'text',
  capabilities: LauncherBridgeCapabilities | null | undefined,
  system: Pick<SystemInfo, 'workspace_root' | 'allow_outside_root'> | null
) {
  if (item.type !== 'file' || !capabilities?.enabled) return false
  const endpoint = mode === 'text'
    ? capabilities.features.open_text && capabilities.endpoints.open_text
    : capabilities.features.open_default && capabilities.endpoints.open
  const root = system?.workspace_root || capabilities.workspace_root
  return Boolean(endpoint && root && isPathAllowedInWorkspace(item.path, root, system?.allow_outside_root === true))
}

export function openWithLocalApp(path: string, capabilities = currentCapabilities): Promise<LauncherBridgeOpenResponse> {
  const endpoint = capabilities?.endpoints.open
  if (!endpoint || !capabilities?.enabled || !capabilities.features.open_default) {
    throw new ApiError('LAUNCHER_BRIDGE_UNAVAILABLE', 'Launcher local open is unavailable')
  }
  return bridgeRequest<LauncherBridgeOpenResponse>(endpoint, {
    method: 'POST',
    body: JSON.stringify({ path })
  })
}

export function openWithNotepad(path: string, capabilities = currentCapabilities): Promise<LauncherBridgeOpenResponse> {
  const endpoint = capabilities?.endpoints.open_text
  if (!endpoint || !capabilities?.enabled || !capabilities.features.open_text) {
    throw new ApiError('LAUNCHER_BRIDGE_UNAVAILABLE', 'Launcher text open is unavailable')
  }
  return bridgeRequest<LauncherBridgeOpenResponse>(endpoint, {
    method: 'POST',
    body: JSON.stringify({ path })
  })
}

export async function pollLauncherOpenSyncEvents(afterSeq: number): Promise<LauncherBridgeSyncEvent[]> {
  const endpoint = currentCapabilities?.endpoints.sync_events
  if (!endpoint || !currentCapabilities?.features.open_sync_events) return []
  const query = new URLSearchParams({ after: String(afterSeq) })
  const response = await bridgeRequest<{ events?: LauncherBridgeSyncEvent[] }>(`${endpoint}?${query.toString()}`)
  return Array.isArray(response.events) ? response.events : []
}

export async function loadLauncherClientIdentity(): Promise<LauncherClientIdentity | null> {
  try {
    const identity = await bridgeRequest<LauncherClientIdentity>('/api/chemssh-bridge/client-identity')
    if (!identity?.enabled || !identity.client_id) {
      return null
    }
    return identity
  } catch {
    return null
  }
}

export function launcherBridgeIconFailureKey(item: Pick<FileItem, 'name' | 'type' | 'extension'>, size = 16) {
  if (item.type === 'directory') return `directory:${size}`
  const extension = item.extension || item.name.split('.').pop() || item.name
  return `file:${extension.toLowerCase()}:${size}`
}

export function parentDirectoryPath(path: string) {
  const normalized = normalizeRemotePath(path)
  const index = normalized.lastIndexOf('/')
  if (index < 0) return ''
  if (index === 0) return '/'
  return normalized.slice(0, index)
}

export { isPathInsideWorkspace }

function normalizeRemotePath(path: string) {
  return path.replace(/\\/g, '/').replace(/\/+$/, '')
}

async function bridgeRequest<T>(endpoint: string, options: RequestInit = {}): Promise<T> {
  const headers = authHeaders(options.headers)
  if (!(options.body instanceof FormData) && !headers.has('Content-Type')) {
    headers.set('Content-Type', 'application/json')
  }
  const { headers: _headers, credentials, ...rest } = options
  const response = await fetchWithAuthRetry(bridgeUrl(endpoint), {
    ...rest,
    credentials: credentials ?? 'include',
    headers
  }, replaceAuth => {
    const retryHeaders = authHeaders(options.headers, { replaceAuth })
    if (!(options.body instanceof FormData) && !retryHeaders.has('Content-Type')) {
      retryHeaders.set('Content-Type', 'application/json')
    }
    return retryHeaders
  })
  const text = await response.text()
  const data = text ? JSON.parse(text) : null

  if (!response.ok) {
    const error = data?.error
    const code = typeof error === 'string' ? 'HTTP_ERROR' : (error?.code ?? 'HTTP_ERROR')
    const message = typeof error === 'string' ? (error || response.statusText) : (error?.message ?? response.statusText)
    throw new ApiError(code, message, response.status)
  }
  return data as T
}

function bridgeUrl(endpoint: string) {
  if (/^https?:\/\//i.test(endpoint)) return endpoint
  const path = endpoint.startsWith('/') ? endpoint : `/${endpoint}`
  // The launcher itself serves these endpoints at the proxy origin root;
  // include the explicit profile for old and new launcher versions alike.
  if (typeof window !== 'undefined' && path.startsWith('/api/chemssh-bridge/')) {
    const page = new URL(window.location.href)
    const profileId = page.searchParams.get('profile_id')
    if (profileId) {
      const url = new URL(path, page)
      url.searchParams.set('profile_id', profileId)
      return url.toString()
    }
  }
  return `${API_BASE}${path}`
}
