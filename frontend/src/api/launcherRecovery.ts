type LauncherRecoveryContext = {
  parent: WindowProxy | null
  referrer: string
  profileId: string
  authScope: string
  initialOpenSeq: number
  currentURL: () => string
}

export function launcherParentOrigin(referrer: string) {
  try {
    const url = new URL(referrer)
    // Tauri's custom WebView scheme is not special to the URL parser. Only
    // accept its known local host, and still require this exact event.origin.
    if (url.protocol === 'tauri:' && url.host === 'localhost' && !url.username && !url.password) {
      return 'tauri://localhost'
    }
    return url.origin === 'null' ? '' : url.origin
  } catch {
    return ''
  }
}

/** An exact-origin parent hint is accepted with the scoped identity and a fresh
 * generation. Some WebViews omit referrers or use an opaque Tauri origin; the
 * private-port variant then proves this is the exact mounted document of the
 * direct parent. Neither message supplies backend authority: App corroborates
 * the current scoped endpoint with a real health response before retrying. */
export function createLauncherRecoveryReceiver(context: LauncherRecoveryContext) {
  const origin = launcherParentOrigin(context.referrer)
  let lastOpenSeq = Number.isSafeInteger(context.initialOpenSeq) && context.initialOpenSeq > 0
    ? context.initialOpenSeq : 0
  let acceptedRecovery = false

  return (event: Pick<MessageEvent, 'source' | 'origin' | 'data' | 'ports'>): boolean => {
    if (!context.parent || !context.profileId || !context.authScope || event.source !== context.parent) return false
    const data = event.data
    if (!data || typeof data !== 'object' ||
        data.type !== 'chemssh-launcher:session-reconnected' ||
        data.profileId !== context.profileId || data.authScope !== context.authScope ||
        !Number.isSafeInteger(data.openSeq) || data.openSeq <= 0) return false

    const port = event.ports[0]
    const hasPrivateProtocol = port !== undefined || data.url !== undefined
    if (hasPrivateProtocol) {
      if (!port || event.ports.length !== 1 || data.url !== context.currentURL()) return false
      // An ordinary known origin cannot be replaced by a different origin.
      // Only the exact Tauri custom-scheme referrer may serialize as "null".
      if (origin && event.origin !== origin && !(origin === 'tauri://localhost' && event.origin === 'null')) return false
    } else if (!origin || event.origin !== origin) {
      return false
    }

    if (data.openSeq < lastOpenSeq || (data.openSeq === lastOpenSeq && !acceptedRecovery)) return false
    // Retried delivery of an already accepted generation may receive an ACK,
    // but cannot trigger another health/reconnect pass.
    const isNew = data.openSeq > lastOpenSeq
    lastOpenSeq = data.openSeq
    acceptedRecovery = true
    if (port) port.postMessage(true)
    return isNew
  }
}

/** The parent sends this optional readiness probe to the exact proxy origin
 * with a private reply port. A boolean contains no page data. In WebViews
 * with opaque referrer origins, this probe only avoids replacing a live page;
 * the separate scoped recovery notification can prompt a real health check. */
export function confirmLauncherPageReady(
  event: Pick<MessageEvent, 'source' | 'data' | 'ports'>,
  parent: WindowProxy,
  currentURL: string
): boolean {
  if (event.source !== parent || event.data?.type !== 'chemssh-launcher:probe-session-page' ||
      event.data.url !== currentURL || !event.ports[0]) return false
  event.ports[0].postMessage(true)
  return true
}
