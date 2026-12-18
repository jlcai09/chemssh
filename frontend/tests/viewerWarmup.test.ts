import assert from 'node:assert/strict'
import test from 'node:test'
import { scheduleViewerWarmup } from '../src/viewer/loadViewer.ts'

function browserStub(withIdle = true) {
  const frames = new Map<number, () => void>()
  const idle = new Map<number, () => void>()
  const timers = new Map<number, () => void>()
  let id = 0
  const enqueue = (queue: Map<number, () => void>, callback: () => void) => {
    queue.set(++id, callback)
    return id
  }
  const flush = (queue: Map<number, () => void>) => {
    const pending = [...queue.values()]
    queue.clear()
    pending.forEach(callback => callback())
  }
  const browser = {
    requestAnimationFrame: (cb: () => void) => enqueue(frames, cb),
    cancelAnimationFrame: (id: number) => { frames.delete(id) },
    ...(withIdle ? {
      requestIdleCallback: (cb: () => void) => enqueue(idle, cb),
      cancelIdleCallback: (id: number) => { idle.delete(id) }
    } : {}),
    setTimeout: (cb: () => void) => enqueue(timers, cb),
    clearTimeout: (id: number) => { timers.delete(id) }
  }
  return { browser, frame: () => flush(frames), idle: () => flush(idle), timer: () => flush(timers) }
}

test('viewer warmup waits for two animation frames and an idle callback', () => {
  const browser = browserStub()
  let calls = 0
  scheduleViewerWarmup(browser.browser, async () => { calls++; throw new Error('offline') })
  browser.frame()
  browser.idle()
  assert.equal(calls, 0)
  browser.frame()
  assert.equal(calls, 0)
  browser.idle()
  assert.equal(calls, 1)
})

test('viewer warmup falls back to a timer without idle callback support', () => {
  const browser = browserStub(false)
  let calls = 0
  scheduleViewerWarmup(browser.browser, async () => { calls++; throw new Error('offline') })
  browser.frame()
  browser.frame()
  assert.equal(calls, 0)
  browser.timer()
  assert.equal(calls, 1)
})

test('viewer warmup can be cancelled before or after scheduling idle work', () => {
  for (const withIdle of [true, false]) {
    for (const frameCount of [0, 1, 2]) {
      const browser = browserStub(withIdle)
      let calls = 0
      const cancel = scheduleViewerWarmup(browser.browser, async () => { calls++; throw new Error('offline') })
      for (let i = 0; i < frameCount; i++) browser.frame()
      cancel()
      browser.frame()
      browser.frame()
      browser.idle()
      browser.timer()
      assert.equal(calls, 0)
    }
  }
})
