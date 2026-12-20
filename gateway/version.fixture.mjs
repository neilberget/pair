// Local test entry point only: exercises hooks.minVersion and mid-session bumps.
import { PairRoom, relay } from './gateway.mjs'
import { refuse } from './http.mjs'

export { PairRoom }

let override

export default {
  async fetch(request, env) {
    const url = new URL(request.url)
    if (url.pathname === '/test/min-version') {
      const value = await request.json()
      override = value.unset ? undefined : value.minVersion
      return Response.json({ ok: true })
    }
    const hooks = override !== undefined ? { minVersion: override } : {}
    return await relay(request, env, hooks) ?? refuse(404)
  },
}
