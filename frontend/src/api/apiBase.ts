export function launcherApiPrefix(page: URL): string {
  if (!page.searchParams.get('profile_id')?.trim()) return ''
  return page.pathname.match(/^\/[^/]+\/chemssh(?=\/|$)/)?.[0] ?? ''
}

export function resolveApiBase(configured: string, page?: URL): string {
  return configured.replace(/\/+$/, '') || (page ? launcherApiPrefix(page) : '')
}

const page = typeof window === 'undefined' ? undefined : new URL(window.location.href)
export const LAUNCHER_API_PREFIX = page ? launcherApiPrefix(page) : ''
export const API_BASE = resolveApiBase(import.meta.env?.VITE_API_BASE ?? '', page)

export const LAUNCHER_AUTH_SCOPE_QUERY = 'launcher_auth_scope'

declare global {
  interface Window {
    __CHEMSSH_AUTH_SCOPE__?: string
  }
}

export function getLauncherAuthScope(): string {
  return typeof window === 'undefined' ? '' : window.__CHEMSSH_AUTH_SCOPE__?.trim() ?? ''
}

export function isCurrentLauncherUrl(target: URL, page: URL): boolean {
  const prefix = launcherApiPrefix(page)
  if (!prefix) return false
  const origin = target.origin.replace(/^ws(?=s?:)/, 'http')
  if (origin !== page.origin) return false
  const profile = target.searchParams.get('profile_id')
  if (profile && profile !== page.searchParams.get('profile_id')) return false
  return target.pathname.startsWith(`${prefix}/`) || target.pathname.startsWith('/api/')
}

/** Carry the scope of the document that originated the request, never a
 * scope (or credential) borrowed from a different profile or origin. */
export function scopeLauncherUrl(value: string | URL, page: URL, scope: string): string {
  if (!scope) return value.toString()
  const target = new URL(value, page)
  if (!isCurrentLauncherUrl(target, page)) return value.toString()
  target.searchParams.set(LAUNCHER_AUTH_SCOPE_QUERY, scope)
  return target.toString()
}

export function withLauncherAuthScope(value: string | URL): string {
  const scope = getLauncherAuthScope()
  if (!scope) return value.toString()
  return scopeLauncherUrl(value, new URL(window.location.href), scope)
}
