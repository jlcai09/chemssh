import { cachedRequest, dedupeRequest } from './requestCache'
import { isBackendOffline, markBackendOnline, probeBackendHealth } from './backendHealth'
import { ElMessageBox } from 'element-plus'
import { t } from '../i18n'
import { attachmentFilename } from './downloadFilename'
import { API_BASE, getLauncherAuthScope, isCurrentLauncherUrl, withLauncherAuthScope } from './apiBase'

export { API_BASE } from './apiBase'
const ENV_AUTH_TOKEN = import.meta.env?.VITE_CHEMSSH_TOKEN ?? ''
const TOKEN_STORAGE_KEY = 'chemssh.token.v1'
const AUTH_REQUIRED_CODE = 'AUTH_REQUIRED'
export const BACKEND_OFFLINE_CODE = 'BACKEND_OFFLINE'
const GATEWAY_UNAVAILABLE_STATUSES = new Set([502, 503, 504])

declare global {
  interface Window {
    __CHEMSSH_TOKEN__?: string
  }
}

export class ApiError extends Error {
  code: string
  status?: number

  constructor(code: string, message: string, status?: number) {
    super(message)
    this.code = code
    this.status = status
  }
}

let pendingAuthPrompt: Promise<string> | null = null
const pageAuthOverrides = new Map<string, string | null>()

function tokenStorageKey() {
  const profile = new URLSearchParams(window.location.search).get('profile_id')?.trim()
  if (profile) {
    const scope = getLauncherAuthScope()
    return `${TOKEN_STORAGE_KEY}:profile:${encodeURIComponent(profile)}:${encodeURIComponent(scope)}`
  }
  if (API_BASE) return `${TOKEN_STORAGE_KEY}:api:${encodeURIComponent(new URL(API_BASE, window.location.href).href)}`
  return TOKEN_STORAGE_KEY
}

function mayPersistToken() {
  // Older launchers don't identify the destination beyond a mutable profile ID.
  return !new URLSearchParams(window.location.search).get('profile_id')?.trim() || Boolean(getLauncherAuthScope())
}

export function setAuthToken(token: string | null) {
  if (typeof window === 'undefined') return
  const key = tokenStorageKey()
  pageAuthOverrides.set(key, token)
  if (!mayPersistToken()) return
  try {
    if (token) window.sessionStorage.setItem(key, token)
    else window.sessionStorage.removeItem(key)
  } catch {
    // Keep the replacement for this page when storage is blocked.
  }
}

export function getAuthToken(): string | null {
  const urlToken = consumeUrlToken()
  if (urlToken) return urlToken

  if (typeof window !== 'undefined') {
    const key = tokenStorageKey()
    if (pageAuthOverrides.has(key)) return pageAuthOverrides.get(key) ?? null
    if (mayPersistToken()) {
      try {
        const storedToken = window.sessionStorage.getItem(key)?.trim()
        if (storedToken) return storedToken
      } catch {
        // Storage may be unavailable in a restricted webview.
      }
    }
    const windowToken = window.__CHEMSSH_TOKEN__?.trim()
    if (windowToken) return windowToken
    if (new URLSearchParams(window.location.search).get('profile_id')?.trim()) return null
  }

  const envToken = String(ENV_AUTH_TOKEN || '').trim()
  return envToken || null
}

export function authHeaders(headers?: HeadersInit, options: { replaceAuth?: boolean } = {}): Headers {
  const next = new Headers(headers)
  if (options.replaceAuth) next.delete('Authorization')
  const token = getAuthToken()
  if (token && !next.has('Authorization')) {
    next.set('Authorization', `Bearer ${token}`)
  }
  return next
}

export function applyAuthQuery(params: URLSearchParams) {
  const token = getAuthToken()
  if (token && !params.has('token') && !params.has('access_token')) {
    params.set('token', token)
  }
}

export function apiUrl(path: string): string {
  const baseUrl = /^https?:\/\//i.test(path) ? path : `${API_BASE}${path}`
  const fallbackBase = typeof window !== 'undefined' ? window.location.href : 'http://localhost/'
  const parsed = new URL(baseUrl, fallbackBase)
  if (getLauncherAuthScope() && !isCurrentLauncherUrl(parsed, new URL(fallbackBase))) return baseUrl
  const token = getAuthToken()
  if (!token) return withLauncherAuthScope(baseUrl)
  if (!parsed.searchParams.has('token') && !parsed.searchParams.has('access_token')) {
    parsed.searchParams.set('token', token)
  }
  return withLauncherAuthScope(parsed)
}

function consumeUrlToken(): string | null {
  if (typeof window === 'undefined') return null

  const url = new URL(window.location.href)
  const queryToken = url.searchParams.get('chemssh_token') ?? url.searchParams.get('token') ?? ''
  const hashParams = url.hash.startsWith('#') ? new URLSearchParams(url.hash.slice(1)) : new URLSearchParams()
  const hashToken = hashParams.get('chemssh_token') ?? hashParams.get('token') ?? ''
  const token = (queryToken || hashToken).trim()
  if (!token) return null

  setAuthToken(token)
  url.searchParams.delete('chemssh_token')
  url.searchParams.delete('token')
  hashParams.delete('chemssh_token')
  hashParams.delete('token')
  url.hash = hashParams.toString() ? `#${hashParams.toString()}` : ''
  window.history.replaceState(window.history.state, document.title, url.toString())
  return token
}

function requestHeaders(options: RequestInit, replaceAuth = false): Headers {
  const headers = authHeaders(options.headers, { replaceAuth })
  if (!(options.body instanceof FormData) && !headers.has('Content-Type')) {
    headers.set('Content-Type', 'application/json')
  }
  return headers
}

export function isAuthRequiredError(error: unknown): error is ApiError {
  return error instanceof ApiError && (error.code === AUTH_REQUIRED_CODE || error.status === 401)
}

export function isBackendOfflineError(error: unknown): error is ApiError {
  return error instanceof ApiError && error.code === BACKEND_OFFLINE_CODE
}

function isAbortError(error: unknown): boolean {
  return (
    (typeof DOMException !== 'undefined' && error instanceof DOMException && error.name === 'AbortError') ||
    (error instanceof Error && error.name === 'AbortError')
  )
}

function createNetworkError(message: string, status?: number): ApiError {
  if (typeof window !== 'undefined') void probeBackendHealth({ confirmOnFailure: true })
  return isBackendOffline.value
    ? new ApiError(BACKEND_OFFLINE_CODE, t('service.stoppedMessage'), status)
    : new ApiError(status ? 'HTTP_ERROR' : 'NETWORK_ERROR', message, status)
}

export async function promptForAuthToken(message?: string): Promise<string> {
  if (!pendingAuthPrompt) {
    pendingAuthPrompt = ElMessageBox.prompt(message || t('auth.message'), t('auth.title'), {
      confirmButtonText: t('auth.confirm'),
      cancelButtonText: t('common.cancel'),
      inputType: 'password',
      inputPlaceholder: t('auth.placeholder'),
      closeOnClickModal: false,
      inputValidator: value => String(value ?? '').trim() ? true : t('auth.required')
    })
      .then(({ value }) => {
        const token = String(value ?? '').trim()
        setAuthToken(token)
        return token
      })
      .catch(() => {
        throw new ApiError('AUTH_CANCELLED', t('auth.cancelled'), 401)
      })
      .finally(() => {
        pendingAuthPrompt = null
      })
  }
  return pendingAuthPrompt
}

async function isAuthChallenge(response: Response): Promise<boolean> {
  if (response.status !== 401) return false
  try {
    const data = await response.clone().json()
    const code = data?.error?.code
    return !code || code === AUTH_REQUIRED_CODE
  } catch {
    return true
  }
}

export async function fetchWithAuthRetry(
  input: RequestInfo | URL,
  options: RequestInit = {},
  makeHeaders: (replaceAuth: boolean) => Headers = replaceAuth => authHeaders(options.headers, { replaceAuth })
): Promise<Response> {
  const { headers: _headers, credentials, ...rest } = options
  let replaceAuth = false

  for (;;) {
    let response: Response
    const headers = makeHeaders(replaceAuth)
    const attemptedBearer = headers.get('Authorization')
    try {
      const scopedInput = typeof input === 'string' || input instanceof URL
        ? withLauncherAuthScope(input)
        : input
      response = await fetch(scopedInput, {
        ...rest,
        credentials: credentials ?? 'include',
        headers
      })
    } catch (error) {
      if (isAbortError(error) || rest.signal?.aborted) throw error
      throw createNetworkError(error instanceof Error ? error.message : 'Network request failed')
    }
    if (!(await isAuthChallenge(response))) return response
    markBackendOnline()
    const currentToken = getAuthToken()
    // A concurrent request may have already recovered from this credential's 401.
    if (!currentToken || attemptedBearer === `Bearer ${currentToken}`) {
      setAuthToken(null)
      await promptForAuthToken()
    }
    replaceAuth = true
  }
}

export async function request<T>(path: string, options: RequestInit = {}): Promise<T> {
  const { headers: _headers, credentials, ...rest } = options
  const response = await fetchWithAuthRetry(`${API_BASE}${path}`, {
    ...rest,
    credentials: credentials ?? 'include',
    headers: options.headers
  }, replaceAuth => requestHeaders(options, replaceAuth))
  const text = await response.text()
  let data: any = null
  if (text) {
    try {
      data = JSON.parse(text)
    } catch {
      data = null
    }
  }

  if (!response.ok) {
    const error = data?.error
    const hasBackendError = Boolean(error && (typeof error === 'string' || (typeof error.code === 'string' && error.code !== `HTTP_${response.status}`)))
    if (GATEWAY_UNAVAILABLE_STATUSES.has(response.status) && !hasBackendError) {
      throw createNetworkError(response.statusText, response.status)
    }
    markBackendOnline()
    const code = typeof error === 'string' ? 'HTTP_ERROR' : (error?.code ?? 'HTTP_ERROR')
    const message = typeof error === 'string' ? (error || response.statusText) : (error?.message ?? response.statusText)
    throw new ApiError(code, message, response.status)
  }
  markBackendOnline()
  return data as T
}

/**
 * Cached GET request with deduplication
 * Automatically caches GET requests for 5 seconds and deduplicates concurrent requests
 */
export async function cachedGet<T>(path: string, ttl?: number): Promise<T> {
  const cacheKey = `GET:${path}`

  return cachedRequest(
    cacheKey,
    () => dedupeRequest(cacheKey, () => request<T>(path, { method: 'GET' })),
    ttl
  )
}

export async function requestBlob(path: string, options: RequestInit = {}) {
  const { headers: _headers, credentials, ...rest } = options
  const response = await fetchWithAuthRetry(`${API_BASE}${path}`, {
    ...rest,
    credentials: credentials ?? 'include',
    headers: options.headers
  }, replaceAuth => requestHeaders(options, replaceAuth))

  if (!response.ok) {
    const text = await response.text()
    let message = response.statusText
    let code = 'HTTP_ERROR'
    let hasBackendError = false
    if (text) {
      try {
        const data = JSON.parse(text)
        const error = data?.error
        hasBackendError = Boolean(error && (typeof error === 'string' || (typeof error.code === 'string' && error.code !== `HTTP_${response.status}`)))
        code = typeof error === 'string' ? code : (error?.code ?? code)
        message = typeof error === 'string' ? (error || message) : (error?.message ?? message)
      } catch {
        message = text
      }
    }
    if (GATEWAY_UNAVAILABLE_STATUSES.has(response.status) && !hasBackendError) {
      throw createNetworkError(response.statusText, response.status)
    }
    markBackendOnline()
    throw new ApiError(code, message, response.status)
  }
  markBackendOnline()

  const disposition = response.headers.get('content-disposition') ?? ''
  return {
    blob: await response.blob(),
    filename: attachmentFilename(disposition)
  }
}

export function downloadUrl(path: string): string {
  const query = new URLSearchParams({ path })
  applyAuthQuery(query)
  return withLauncherAuthScope(`${API_BASE}/api/files/download?${query.toString()}`)
}

export function downloadSelectionUrl(paths: string[], options: { forceArchive?: boolean } = {}): string {
  if (paths.length === 1 && !options.forceArchive) return downloadUrl(paths[0])
  const query = new URLSearchParams()
  for (const path of paths) query.append('path', path)
  applyAuthQuery(query)
  return withLauncherAuthScope(`${API_BASE}/api/files/download-selection?${query.toString()}`)
}
