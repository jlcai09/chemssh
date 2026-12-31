import { shallowRef } from 'vue'
import { loadClientCache, saveClientPreferences as saveClientPreferencesRequest } from './clientCache'
import {
  getCurrentWorkspaceScope,
  sanitizeClientPreferencesForWorkspace,
  scopedLocalStorageKey,
  setCurrentWorkspaceScope,
  type WorkspaceScope
} from './workspaceScope'
import type { ClientPreferences, ThemePreferences } from '../types/canvasBoard'

const LOCAL_PREFS_KEY = 'chemssh.preferences.v1'
export const DEFAULT_THEME_PREFERENCES: ThemePreferences = {
  animatedBackdrop: false,
  glassBlur: false
}

const preferences = shallowRef(readLocalPreferences())
let loadPromise: Promise<ClientPreferences> | null = null
let saveTimer: number | undefined

export function getClientPreferences() {
  return preferences.value
}

export function configureClientPreferencesScope(scope: WorkspaceScope) {
  const current = getCurrentWorkspaceScope()
  if (current.key === scope.key && current.allowOutsideRoot === scope.allowOutsideRoot) return
  if (saveTimer) window.clearTimeout(saveTimer)
  saveTimer = undefined
  loadPromise = null
  setCurrentWorkspaceScope(scope)
  preferences.value = readLocalPreferences()
}

export function clearLocalClientPreferences() {
  preferences.value = defaultClientPreferences()
  if (saveTimer) window.clearTimeout(saveTimer)
  saveTimer = undefined
  try {
    window.localStorage.removeItem(scopedLocalStorageKey(LOCAL_PREFS_KEY))
    window.localStorage.removeItem(LOCAL_PREFS_KEY)
  } catch {
    // Ignore storage failures.
  }
}

export async function loadClientPreferencesState() {
  if (loadPromise) return loadPromise
  loadPromise = loadClientCache()
    .then(cache => {
      setClientPreferencesState(cache.preferences)
      return preferences.value
    })
    .catch(() => preferences.value)
  return loadPromise
}

export function setClientPreferencesState(next: Partial<ClientPreferences> | null | undefined) {
  const patch = (next ?? { version: 1 }) as unknown as Record<string, unknown>
  const merged = deepMerge(preferences.value as unknown as Record<string, unknown>, patch)
  const terminalPatch = patch.terminal
  if (isPlainObject(terminalPatch) && 'startup' in terminalPatch) {
    // startup is a profile-keyed map: replace it as a whole instead of deep-merging,
    // otherwise deleting one Launcher profile's entry would keep it alive.
    const startup = terminalPatch.startup
    const terminal = merged.terminal
    if (isPlainObject(terminal)) {
      if (startup === undefined) delete terminal.startup
      else if (isPlainObject(startup)) terminal.startup = { ...startup }
    }
  }
  preferences.value = normalizeScopedPreferences(merged)
  writeLocalPreferences(preferences.value)
}

export async function saveClientPreferencesPatch(
  patch: Partial<ClientPreferences>,
  options: { immediate?: boolean } = {}
) {
  setClientPreferencesState(patch)
  if (saveTimer) window.clearTimeout(saveTimer)
  if (options.immediate) {
    await persistPreferences()
    return
  }
  saveTimer = window.setTimeout(() => {
    void persistPreferences()
  }, 700)
}

async function persistPreferences() {
  if (saveTimer) window.clearTimeout(saveTimer)
  saveTimer = undefined
  await saveClientPreferencesRequest(preferences.value)
}

export function normalizeClientPreferences(value: Partial<ClientPreferences> | Record<string, unknown> | null | undefined): ClientPreferences {
  if (!value) return defaultClientPreferences()
  const typed = value as Partial<ClientPreferences>
  return {
    ...typed,
    version: 1,
    terminal: {
      ...(typed.terminal ?? {}),
      tabs: Array.isArray(typed.terminal?.tabs) ? typed.terminal.tabs : undefined
    },
    logs: {
      ...(typed.logs ?? {}),
      tailLines: typed.logs?.tailLines ?? 20,
      tailCollapsed: typed.logs?.tailCollapsed === true
    },
    theme: normalizeThemePreferences(typed.theme)
  }
}

export function normalizeThemePreferences(value?: Partial<ThemePreferences> | null): ThemePreferences {
  return {
    animatedBackdrop: value?.animatedBackdrop === true,
    glassBlur: value?.glassBlur === true
  }
}

function defaultClientPreferences(): ClientPreferences {
  return {
    version: 1,
    logs: { tailLines: 20, tailCollapsed: false },
    theme: normalizeThemePreferences(DEFAULT_THEME_PREFERENCES)
  }
}

function deepMerge<T extends Record<string, unknown>>(target: T, patch: Record<string, unknown>): T {
  const next = { ...target } as Record<string, unknown>
  for (const [key, value] of Object.entries(patch)) {
    if (isPlainObject(value) && isPlainObject(next[key])) {
      next[key] = deepMerge(next[key] as Record<string, unknown>, value)
    } else {
      next[key] = value
    }
  }
  return next as T
}

function isPlainObject(value: unknown): value is Record<string, unknown> {
  return Boolean(value) && typeof value === 'object' && !Array.isArray(value)
}

function readLocalPreferences(): ClientPreferences {
  try {
    const scopedRaw = window.localStorage.getItem(scopedLocalStorageKey(LOCAL_PREFS_KEY))
    const raw = scopedRaw ?? window.localStorage.getItem(LOCAL_PREFS_KEY)
    if (!raw) return defaultClientPreferences()
    return normalizeScopedPreferences(JSON.parse(raw) as ClientPreferences)
  } catch {
    return defaultClientPreferences()
  }
}

function writeLocalPreferences(value: ClientPreferences) {
  try {
    window.localStorage.setItem(scopedLocalStorageKey(LOCAL_PREFS_KEY), JSON.stringify(value))
  } catch {
    // Preferences are best-effort; live UI state still updates.
  }
}

function normalizeScopedPreferences(value: Partial<ClientPreferences> | Record<string, unknown> | null | undefined): ClientPreferences {
  const normalized = normalizeClientPreferences(value)
  const { workspaceRoot, allowOutsideRoot } = getCurrentWorkspaceScope()
  return workspaceRoot ? sanitizeClientPreferencesForWorkspace(normalized, workspaceRoot, allowOutsideRoot) : normalized
}
