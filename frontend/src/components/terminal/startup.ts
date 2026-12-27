import { getClientId } from '../../api/clientSession'

export const shellChoices = ['bash', 'fish', 'zsh', 'pwsh', 'powershell', 'cmd']

function storageKey(root?: string | null) {
  return JSON.stringify(['chemssh.terminal.startup', getClientId(), root ?? ''])
}

export function readStartup(root?: string | null): { shell?: string; startup_command?: string } {
  try {
    const value = JSON.parse(localStorage.getItem(storageKey(root)) || '{}')
    return {
      shell: typeof value.shell === 'string' ? value.shell.trim() || undefined : undefined,
      startup_command: typeof value.startup_command === 'string' ? value.startup_command : undefined
    }
  } catch {
    return {}
  }
}

export function saveStartup(root: string | null | undefined, shell: string, command: string) {
  const key = storageKey(root)
  if (!shell && !command.trim()) localStorage.removeItem(key)
  else localStorage.setItem(key, JSON.stringify({ shell, startup_command: command }))
}
