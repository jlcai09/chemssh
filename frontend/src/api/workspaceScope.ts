import type { SystemInfo } from './system'
import type {
  CanvasBoardState,
  CanvasTerminalTabBinding,
  CanvasWindowState,
  ClientPreferences
} from '../types/canvasBoard'

export type WorkspaceScope = {
  key: string
  workspaceRoot: string
  allowOutsideRoot: boolean
  label: string
}

const DEFAULT_SCOPE: WorkspaceScope = {
  key: 'default',
  workspaceRoot: '',
  allowOutsideRoot: false,
  label: 'default'
}

let currentScope: WorkspaceScope = DEFAULT_SCOPE

export function createWorkspaceScope(systemInfo: SystemInfo): WorkspaceScope {
  const workspaceRoot = systemInfo.workspace_root || ''
  const label = [
    systemInfo.username || '',
    systemInfo.hostname || '',
    workspaceRoot
  ].join('|')
  return {
    key: `scope_${hashScopeLabel(label)}`,
    workspaceRoot,
    allowOutsideRoot: Boolean(systemInfo.allow_outside_root),
    label
  }
}

export function setCurrentWorkspaceScope(scope: WorkspaceScope | null | undefined) {
  currentScope = scope ?? DEFAULT_SCOPE
}

export function getCurrentWorkspaceScope() {
  return currentScope
}

export function getCurrentWorkspaceScopeKey() {
  return currentScope.key
}

export function scopedLocalStorageKey(baseKey: string) {
  const scopeKey = getCurrentWorkspaceScopeKey()
  return scopeKey === DEFAULT_SCOPE.key ? baseKey : `${baseKey}.${scopeKey}`
}

export function isPathInsideWorkspace(path: string | null | undefined, workspaceRoot: string | null | undefined) {
  if (!path || !workspaceRoot) return false
  const rootPlatform = pathPlatform(workspaceRoot)
  const targetPlatform = pathPlatform(path)
  if (rootPlatform === 'unknown' || targetPlatform === 'unknown' || rootPlatform !== targetPlatform) return false

  const root = normalizePathForCompare(workspaceRoot, rootPlatform)
  const target = normalizePathForCompare(path, targetPlatform)
  if (!root || !target) return false
  if (rootPlatform === 'windows') {
    const rootDrive = root.slice(0, 2).toLowerCase()
    const targetDrive = target.slice(0, 2).toLowerCase()
    if (rootDrive !== targetDrive) return false
  }
  if (root === '/') return target.startsWith('/')
  if (/^[a-z]:\/$/i.test(root)) return target === root || target.startsWith(root)
  return target === root || target.startsWith(`${root}/`)
}

export function isPathAllowedInWorkspace(
  path: string | null | undefined,
  workspaceRoot: string | null | undefined,
  allowOutsideRoot = false
) {
  if (!path) return false
  if (!allowOutsideRoot) return isPathInsideWorkspace(path, workspaceRoot)
  const targetPlatform = pathPlatform(path)
  if (targetPlatform === 'unknown') return false
  if (!workspaceRoot) return true
  const rootPlatform = pathPlatform(workspaceRoot)
  return rootPlatform !== 'unknown' && rootPlatform === targetPlatform
}

export function workspacePathOrRoot(
  path: string | null | undefined,
  workspaceRoot: string | null | undefined,
  allowOutsideRoot = false
) {
  return isPathAllowedInWorkspace(path, workspaceRoot, allowOutsideRoot) ? String(path) : (workspaceRoot ?? '')
}

export function sanitizeClientPreferencesForWorkspace(
  preferences: ClientPreferences,
  workspaceRoot: string,
  allowOutsideRoot = false
): ClientPreferences {
  const workspace = preferences.workspace
  return {
    ...preferences,
    terminal: preferences.terminal
      ? {
          ...preferences.terminal,
          tabs: sanitizeTerminalTabs(preferences.terminal.tabs, workspaceRoot, allowOutsideRoot)
        }
      : undefined,
    workspace: workspace
      ? {
          ...workspace,
          currentPath: workspacePathOrRoot(workspace.currentPath, workspaceRoot, allowOutsideRoot),
          pinnedFileTabs: Array.isArray(workspace.pinnedFileTabs)
            ? workspace.pinnedFileTabs.filter(
                tab =>
                  tab &&
                  typeof tab.id === 'string' &&
                  tab.id.trim().length > 0 &&
                  typeof tab.path === 'string' &&
                  isPathAllowedInWorkspace(tab.path, workspaceRoot, allowOutsideRoot)
              )
            : undefined,
          favoritePaths: Array.isArray(workspace.favoritePaths)
            ? Array.from(
                new Set(
                  workspace.favoritePaths.filter(
                    path => typeof path === 'string' && isPathAllowedInWorkspace(path, workspaceRoot, allowOutsideRoot)
                  )
                )
              )
            : undefined
        }
      : workspace,
    logs: {
      ...(preferences.logs ?? {}),
      tailLines: preferences.logs?.tailLines ?? 20,
      tailCollapsed: preferences.logs?.tailCollapsed === true
    }
  }
}

export function sanitizeCanvasBoardStateForWorkspace(
  state: CanvasBoardState,
  workspaceRoot: string,
  allowOutsideRoot = false
): CanvasBoardState {
  if (!workspaceRoot) return state
  return {
    ...state,
    boards: state.boards.map(board => ({
      ...board,
      windows: board.windows.map(windowState => sanitizeCanvasWindowState(windowState, workspaceRoot, allowOutsideRoot))
    }))
  }
}

export function sanitizeTerminalTabs(
  tabs: CanvasTerminalTabBinding[] | undefined,
  workspaceRoot: string,
  allowOutsideRoot = false
): CanvasTerminalTabBinding[] | undefined {
  if (!Array.isArray(tabs)) return undefined
  const sanitized = tabs.flatMap(tab => {
    if (!tab.cwd || !isPathAllowedInWorkspace(tab.cwd, workspaceRoot, allowOutsideRoot)) return []
    const filePanePath =
      typeof tab.filePanePath === 'string' && isPathAllowedInWorkspace(tab.filePanePath, workspaceRoot, allowOutsideRoot)
        ? tab.filePanePath
        : undefined
    return [{
      ...tab,
      ...(filePanePath ? { filePanePath } : { filePanePath: undefined })
    }]
  })
  const activeIndex = sanitized.findIndex(tab => tab.active)
  if (sanitized.length > 0 && activeIndex < 0) {
    sanitized[0] = { ...sanitized[0], active: true }
  }
  return sanitized
}

function sanitizeCanvasWindowState(
  windowState: CanvasWindowState,
  workspaceRoot: string,
  allowOutsideRoot = false
): CanvasWindowState {
  const payload = { ...(windowState.payload ?? {}) }
  if (windowState.type === 'file-manager') {
    payload.path = workspacePathOrRoot(payloadString(payload.path), workspaceRoot, allowOutsideRoot)
    payload.selectedPaths = payloadStringArray(payload.selectedPaths).filter(path => isPathAllowedInWorkspace(path, workspaceRoot, allowOutsideRoot))
    const selectedLogPath = payloadString(payload.selectedLogPath)
    payload.selectedLogPath = isPathAllowedInWorkspace(selectedLogPath, workspaceRoot, allowOutsideRoot) ? selectedLogPath : null
  } else if (windowState.type === 'tail' || windowState.type === 'preview') {
    const path = payloadString(payload.path)
    payload.path = isPathAllowedInWorkspace(path, workspaceRoot, allowOutsideRoot) ? path : ''
  } else if (windowState.type === 'terminal') {
    payload.tabBindings = sanitizeTerminalTabs(
      Array.isArray(payload.tabBindings) ? payload.tabBindings as CanvasTerminalTabBinding[] : undefined,
      workspaceRoot,
      allowOutsideRoot
    ) ?? []
  }
  return { ...windowState, payload }
}

function payloadString(value: unknown) {
  return typeof value === 'string' ? value : ''
}

function payloadStringArray(value: unknown) {
  return Array.isArray(value) ? value.filter((item): item is string => typeof item === 'string') : []
}

function pathPlatform(path: string): 'windows' | 'posix' | 'unknown' {
  const trimmed = path.trim()
  if (/^[A-Za-z]:[\\/]/.test(trimmed)) return 'windows'
  if (/^[\\/]{2}[^\\/]/.test(trimmed)) return 'windows'
  if (trimmed.startsWith('/')) return 'posix'
  return 'unknown'
}

function normalizePathForCompare(path: string, platform: 'windows' | 'posix' | 'unknown') {
  let normalized = path.trim().replace(/\\/g, '/').replace(/\/+/g, '/')
  if (platform === 'windows') normalized = normalized.toLowerCase()
  while (normalized.length > 1 && normalized.endsWith('/') && !/^[a-z]:\/$/i.test(normalized)) {
    normalized = normalized.slice(0, -1)
  }
  return normalized
}

function hashScopeLabel(value: string) {
  let hash = 2166136261
  for (let index = 0; index < value.length; index += 1) {
    hash ^= value.charCodeAt(index)
    hash = Math.imul(hash, 16777619)
  }
  return (hash >>> 0).toString(36)
}

function browserOrigin() {
  if (typeof window === 'undefined') return ''
  return window.location.origin
}
