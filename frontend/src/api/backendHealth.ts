import { computed, ref } from 'vue'

const API_BASE = import.meta.env.VITE_API_BASE ?? ''
const HEALTH_PATH = `${API_BASE}/api/system/health`

const ONLINE_POLL_INTERVAL_MS = 15_000
const OFFLINE_POLL_INTERVAL_MS = 5_000
const PROBE_TIMEOUT_MS = 4_000
const FAILURE_CONFIRM_DELAY_MS = 800

export type BackendHealthStatus = 'online' | 'offline'

export const backendStatus = ref<BackendHealthStatus>('online')
export const isBackendOffline = computed(() => backendStatus.value === 'offline')
export const checkingBackendHealth = ref(false)

let monitorActive = false
let pollTimer: number | null = null
let activeProbe: Promise<boolean> | null = null
let onRecoveredCallback: (() => void) | null = null
let visibilityHandler: (() => void) | null = null
let onlineHandler: (() => void) | null = null

function clearPollTimer() {
  if (pollTimer !== null) {
    window.clearTimeout(pollTimer)
    pollTimer = null
  }
}

function scheduleNextPoll() {
  clearPollTimer()
  if (!monitorActive || typeof window === 'undefined' || document.hidden) return
  const delay = backendStatus.value === 'offline' ? OFFLINE_POLL_INTERVAL_MS : ONLINE_POLL_INTERVAL_MS
  pollTimer = window.setTimeout(() => {
    pollTimer = null
    if (!monitorActive || document.hidden) return
    void probeBackendHealth({ confirmOnFailure: backendStatus.value === 'online' }).finally(() => {
      scheduleNextPoll()
    })
  }, delay)
}

export function markBackendOnline() {
  const wasOffline = backendStatus.value === 'offline'
  backendStatus.value = 'online'
  if (wasOffline) {
    scheduleNextPoll()
    onRecoveredCallback?.()
  }
}

export function reportBackendUnreachable() {
  const changed = backendStatus.value !== 'offline'
  backendStatus.value = 'offline'
  if (changed) {
    scheduleNextPoll()
  }
}

async function pingHealthOnce(timeoutMs: number): Promise<boolean> {
  const controller = new AbortController()
  const timeout = window.setTimeout(() => controller.abort(), timeoutMs)
  try {
    const response = await fetch(HEALTH_PATH, {
      method: 'GET',
      cache: 'no-store',
      credentials: 'include',
      signal: controller.signal
    })
    if (!response.ok) return false
    const contentType = response.headers.get('content-type') ?? ''
    if (!contentType.includes('application/json')) return false
    const data = (await response.json()) as { status?: unknown } | null
    return data?.status === 'ok'
  } catch {
    return false
  } finally {
    window.clearTimeout(timeout)
  }
}

export function probeBackendHealth(
  options: { timeoutMs?: number; confirmOnFailure?: boolean; showChecking?: boolean } = {}
): Promise<boolean> {
  if (activeProbe) return activeProbe

  const timeoutMs = options.timeoutMs ?? PROBE_TIMEOUT_MS
  if (options.showChecking) checkingBackendHealth.value = true

  activeProbe = (async () => {
    let alive = await pingHealthOnce(timeoutMs)
    if (!alive && options.confirmOnFailure) {
      await new Promise(resolve => window.setTimeout(resolve, FAILURE_CONFIRM_DELAY_MS))
      alive = await pingHealthOnce(timeoutMs)
    }
    if (alive) {
      markBackendOnline()
    } else {
      reportBackendUnreachable()
    }
    return alive
  })().finally(() => {
    activeProbe = null
    if (options.showChecking) checkingBackendHealth.value = false
  })

  return activeProbe
}

export function startBackendHealthMonitor(options: { onRecovered?: () => void } = {}) {
  if (typeof window === 'undefined') return
  onRecoveredCallback = options.onRecovered ?? null
  if (monitorActive) return
  monitorActive = true

  visibilityHandler = () => {
    if (document.hidden) {
      clearPollTimer()
    } else {
      void probeBackendHealth({ confirmOnFailure: backendStatus.value === 'online' }).finally(() => {
        scheduleNextPoll()
      })
    }
  }
  onlineHandler = () => {
    if (document.hidden) return
    void probeBackendHealth({ confirmOnFailure: backendStatus.value === 'online' }).finally(() => {
      scheduleNextPoll()
    })
  }

  document.addEventListener('visibilitychange', visibilityHandler)
  window.addEventListener('online', onlineHandler)

  if (!document.hidden) {
    scheduleNextPoll()
  }
}

export function stopBackendHealthMonitor() {
  monitorActive = false
  clearPollTimer()
  onRecoveredCallback = null
  if (typeof document !== 'undefined' && visibilityHandler) {
    document.removeEventListener('visibilitychange', visibilityHandler)
    visibilityHandler = null
  }
  if (typeof window !== 'undefined' && onlineHandler) {
    window.removeEventListener('online', onlineHandler)
    onlineHandler = null
  }
}
