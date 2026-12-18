type PaintWindow = Pick<Window, 'requestAnimationFrame' | 'cancelAnimationFrame' | 'setTimeout' | 'clearTimeout'> &
  Partial<Pick<Window, 'requestIdleCallback' | 'cancelIdleCallback'>>

export function afterPaintIdle(run: () => void, browser: PaintWindow = window): () => void {
  let cancelled = false
  let frame: number | undefined
  let idle: number | undefined
  let timer: number | undefined

  function invoke() {
    if (!cancelled) run()
  }

  // Leave a paint between UI readiness and scheduling the deferred work.
  frame = browser.requestAnimationFrame(() => {
    frame = browser.requestAnimationFrame(() => {
      frame = undefined
      if (browser.requestIdleCallback) idle = browser.requestIdleCallback(invoke)
      else timer = browser.setTimeout(invoke, 250)
    })
  })

  return () => {
    cancelled = true
    if (frame !== undefined) browser.cancelAnimationFrame(frame)
    if (idle !== undefined) browser.cancelIdleCallback?.(idle)
    if (timer !== undefined) browser.clearTimeout(timer)
  }
}
