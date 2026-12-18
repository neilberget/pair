// One-shot check for the local starter. Keep all peer data inside the client.
import { setTimeout as delay } from 'node:timers/promises'
import { run } from './client.mjs'

const lifetime = 10 * 60 * 1000
const transient = new Set(['ECONNRESET', 'ECONNREFUSED', 'EPIPE', 'ETIMEDOUT', 'ABORT_ERR'])

// onReady tells the launcher it can safely exit. It conveys no guest details
// and fires only once, even when the request arrived before the watcher.
export async function waitForGuest(url, { signal, timeoutMs = lifetime, onReady } = {}) {
  if (!Number.isSafeInteger(timeoutMs) || timeoutMs < 0 || timeoutMs > lifetime) {
    throw new RangeError('Invalid preview wait time')
  }
  const limit = AbortSignal.timeout(timeoutMs)
  const stop = signal ? AbortSignal.any([limit, signal]) : limit
  let expires = Date.now() + timeoutMs
  let failures = 0
  while (!stop.aborted && Date.now() < expires) {
    let status
    try {
      // status verifies the guest proof and reads the role from this home.
      status = JSON.parse(await run(['status', url], { signal: stop }))
    } catch (error) {
      if (stop.aborted || error.code === 'LINK_CLOSED' || error.code === 'ENOENT') return false
      if (!transient.has(error.code) || ++failures >= 3) {
        throw new Error('Cannot verify the local Pair invitation')
      }
    }
    if (status) {
      failures = 0
      // Never extend a known expiry. The local timer also bounds clock rollback.
      expires = Math.min(expires, status.expires)
      if (status.side !== 'starter' || status.phase === 'connected' ||
          stop.aborted || Date.now() >= expires) return false
      onReady?.()
      onReady = undefined
      if (status.phase === 'pending') return !stop.aborted && Date.now() < expires
    }
    try {
      await delay(Math.min(1000, expires - Date.now()), undefined, { signal: stop })
    } catch (error) {
      if (stop.aborted) return false
      throw error
    }
  }
  return false
}
