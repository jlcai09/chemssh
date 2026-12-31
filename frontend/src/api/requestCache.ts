/**
 * API Request Cache and Optimization Utilities
 * Provides caching, debouncing, and deduplication for API requests
 */

// Request cache with TTL
interface CacheEntry<T> {
  data: T
  timestamp: number
}

const requestCache = new Map<string, CacheEntry<any>>()
const DEFAULT_CACHE_TTL = 5000 // 5 seconds
const MAX_CACHE_ENTRIES = 256
// Only active cache fetches need invalidation state. The token also keeps
// a pending fetch invalid after a global clear followed by a new request.
const activeCacheFetches = new Map<string, { count: number }>()

// Request deduplication
const pendingRequests = new Map<string, Promise<any>>()

/**
 * Cached request wrapper
 * Returns cached data if available and not expired, otherwise fetches new data
 */
export async function cachedRequest<T>(
  key: string,
  fetcher: () => Promise<T>,
  ttl: number = DEFAULT_CACHE_TTL
): Promise<T> {
  const cached = requestCache.get(key)

  if (cached && Date.now() - cached.timestamp < ttl) {
    requestCache.delete(key)
    requestCache.set(key, cached)
    return cached.data
  }
  requestCache.delete(key)

  const token = activeCacheFetches.get(key) ?? { count: 0 }
  token.count++
  activeCacheFetches.set(key, token)
  try {
    const data = await fetcher()
    if (activeCacheFetches.get(key) === token) {
      requestCache.delete(key)
      requestCache.set(key, { data, timestamp: Date.now() })
      while (requestCache.size > MAX_CACHE_ENTRIES) {
        requestCache.delete(requestCache.keys().next().value!)
      }
    }
    return data
  } finally {
    token.count--
    if (token.count === 0 && activeCacheFetches.get(key) === token) activeCacheFetches.delete(key)
  }
}

/**
 * Clear cache and pending deduplicated request for a specific key or all requests
 */
export function clearCache(key?: string): void {
  if (key) {
    requestCache.delete(key)
    pendingRequests.delete(key)
    activeCacheFetches.delete(key)
  } else {
    requestCache.clear()
    pendingRequests.clear()
    activeCacheFetches.clear()
  }
}

/**
 * Deduplicate concurrent requests
 * If the same request is already pending, return the existing promise
 */
export async function dedupeRequest<T>(
  key: string,
  fetcher: () => Promise<T>
): Promise<T> {
  if (pendingRequests.has(key)) {
    return pendingRequests.get(key)!
  }

  const promise = fetcher()
  pendingRequests.set(key, promise)

  try {
    const result = await promise
    return result
  } finally {
    if (pendingRequests.get(key) === promise) {
      pendingRequests.delete(key)
    }
  }
}

/**
 * Debounce helper
 * Returns a debounced version of the provided function
 */
export function debounce<T extends (...args: any[]) => any>(
  fn: T,
  delay: number
): (...args: Parameters<T>) => void {
  let timeoutId: ReturnType<typeof setTimeout> | null = null

  return function (this: any, ...args: Parameters<T>) {
    if (timeoutId !== null) {
      clearTimeout(timeoutId)
    }

    timeoutId = setTimeout(() => {
      fn.apply(this, args)
      timeoutId = null
    }, delay)
  }
}
