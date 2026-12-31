import { getClientPreferences, saveClientPreferencesPatch } from '../../api/clientPreferences'
import { getClientId, getLauncherProfileId } from '../../api/clientSession'
import type { TerminalStartupPreference } from '../../types/canvasBoard'

export const shellChoices = ['bash', 'fish', 'zsh', 'pwsh', 'powershell', 'cmd']

export type StartupSettings = {
  shell?: string
  startup_command?: string
  apply_to_tmux?: boolean
}

function profileKey() {
  return getLauncherProfileId() || 'direct'
}

function legacyStorageKey(root?: string | null) {
  const parts = ['chemssh.terminal.startup', getClientId(), root ?? '']
  const profileId = getLauncherProfileId()
  if (profileId) parts.push(profileId)
  return JSON.stringify(parts)
}

function normalizeStartup(value: unknown): StartupSettings {
  const record = (value && typeof value === 'object' ? value : {}) as Record<string, unknown>
  return {
    shell: typeof record.shell === 'string' ? record.shell.trim() || undefined : undefined,
    startup_command: typeof record.startupCommand === 'string' ? record.startupCommand : undefined,
    apply_to_tmux: record.applyToTmux === true ? true : undefined
  }
}

function readLegacyStartup(root?: string | null): StartupSettings {
  try {
    const value = JSON.parse(window.localStorage.getItem(legacyStorageKey(root)) || '{}')
    return {
      shell: typeof value.shell === 'string' ? value.shell.trim() || undefined : undefined,
      startup_command: typeof value.startup_command === 'string' ? value.startup_command : undefined,
      apply_to_tmux: value.apply_to_tmux === true ? true : undefined
    }
  } catch {
    return {}
  }
}

export function readStartup(root?: string | null): StartupSettings {
  const startup = getClientPreferences().terminal?.startup
  const stored = startup && typeof startup === 'object' ? startup[profileKey()] : undefined
  if (stored && typeof stored === 'object') return normalizeStartup(stored)
  // Fall back to the pre-server-cache localStorage value until the user saves again.
  return readLegacyStartup(root)
}

export async function saveStartup(root: string | null | undefined, shell: string, command: string, applyToTmux = false) {
  const key = profileKey()
  const current = getClientPreferences().terminal?.startup
  const next: Record<string, TerminalStartupPreference> = {
    ...(current && typeof current === 'object' ? current : {})
  }
  const entry: TerminalStartupPreference = {}
  if (shell) entry.shell = shell
  if (command) entry.startupCommand = command
  if (applyToTmux) entry.applyToTmux = true
  if (Object.keys(entry).length === 0) delete next[key]
  else next[key] = entry
  await saveClientPreferencesPatch(
    { terminal: { startup: Object.keys(next).length > 0 ? next : undefined } },
    { immediate: true }
  )
  try {
    window.localStorage.removeItem(legacyStorageKey(root))
  } catch {
    // Ignore storage failures.
  }
}
