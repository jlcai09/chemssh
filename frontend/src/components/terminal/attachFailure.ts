export type AttachFailureAction = 'retry' | 'pause'

export function getAttachFailureAction(code: number, attempt: number, retryLimit: number): AttachFailureAction {
  // 1008 is a policy/authentication error; reconnecting immediately will not
  // help. Every other transport close is retried against the existing id.
  // Session replacement is driven by an explicit NOT_FOUND message, never by
  // a WebSocket close code.
  return code === 1008 || attempt > retryLimit ? 'pause' : 'retry'
}

export type TerminalAttachPauseReason = 'transport' | 'manual'

export function getTerminalAttachPauseReason(code: number): TerminalAttachPauseReason {
  // The server uses 1013 for a terminal attached elsewhere. Availability of
  // the HTTP service does not make that terminal available to this tab.
  return code === 1008 || code === 1013 ? 'manual' : 'transport'
}

type PausedTerminalAttach = {
  sessionId: string | null
  terminal: unknown
  socket: unknown
  attachPauseReason: TerminalAttachPauseReason | null
  attachRetryCount: number
  connected: boolean
  starting: boolean
  recovering: boolean
  exited: boolean
}

/** Claim an existing retry exactly once without changing the terminal view,
 * session identity, or scrollback. The caller attaches this ID, not a new shell. */
export function takePausedTerminalAttach(tab: PausedTerminalAttach, automatic: boolean): string | null {
  if (!tab.sessionId || !tab.terminal || tab.socket || !tab.attachPauseReason ||
      tab.connected || tab.starting || tab.recovering || tab.exited ||
      (automatic && tab.attachPauseReason !== 'transport')) return null
  tab.attachPauseReason = null
  tab.attachRetryCount = 0
  return tab.sessionId
}
