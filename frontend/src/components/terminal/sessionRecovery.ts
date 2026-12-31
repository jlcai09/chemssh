import type { CanvasTerminalTabBinding } from '../../types/canvasBoard'

const STORAGE_KEY = 'chemssh.terminal.recovery.v1'

type RecoveryStorage = Pick<Storage, 'getItem' | 'setItem'>
export type RecoverableTerminalTab = {
  binding: CanvasTerminalTabBinding
  sessionId: string | null
}

export function terminalRecoveryScope(
  origin: string,
  apiBase: string,
  profile: string,
  authScope: string,
  clientId: string,
  workspace: string,
  panel: string
): string {
  return JSON.stringify([origin, apiBase, profile, authScope, clientId, workspace, panel])
}

export function createTerminalRecoveryStore(storage: RecoveryStorage | null, reloading: boolean) {
  const panels = new Map<string, RecoverableTerminalTab[]>()

  function save() {
    try {
      storage?.setItem(STORAGE_KEY, JSON.stringify([...panels]))
    } catch {
      // Incognito or a disabled browser store: the server still expires orphans.
    }
  }

  // sessionStorage survives a reload of this top-level tab. A newly opened
  // tab can inherit an opener's copy, so do not adopt IDs on ordinary navigation.
  if (reloading) {
    try {
      const records: unknown = JSON.parse(storage?.getItem(STORAGE_KEY) ?? '[]')
      if (Array.isArray(records)) {
        for (const record of records) {
          if (!Array.isArray(record) || typeof record[0] !== 'string' || !Array.isArray(record[1])) continue
          const tabs = record[1].filter((tab: unknown): tab is RecoverableTerminalTab => {
            if (!tab || typeof tab !== 'object') return false
            const candidate = tab as Partial<RecoverableTerminalTab>
            return Boolean(candidate.binding && typeof candidate.binding.tabId === 'string') &&
              (candidate.sessionId === null ||
                (typeof candidate.sessionId === 'string' && /^term_[A-Za-z0-9_-]+$/.test(candidate.sessionId)))
          })
          if (tabs.length > 0) panels.set(record[0], tabs)
        }
      }
    } catch {
      // A malformed snapshot cannot prevent the terminal from opening.
    }
  } else {
    save()
  }

  return {
    read: (scope: string) => panels.get(scope) ?? [],
    write(scope: string, tabs: RecoverableTerminalTab[]) {
      if (tabs.length) panels.set(scope, tabs)
      else panels.delete(scope)
      save()
    }
  }
}

function browserStore() {
  try {
    return typeof window === 'undefined' ? null : window.sessionStorage
  } catch {
    return null
  }
}

export const terminalRecovery = createTerminalRecoveryStore(
  browserStore(),
  (typeof performance !== 'undefined' &&
    (performance.getEntriesByType('navigation')[0] as PerformanceNavigationTiming | undefined)?.type === 'reload')
)
