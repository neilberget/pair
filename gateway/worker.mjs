// The relay by itself: what `wrangler deploy` in this folder publishes.
import { PairRoom, relay } from './gateway.mjs'
import { refuse } from './http.mjs'

export { PairRoom }

export default {
  async fetch(request, env) {
    return await relay(request, env) ?? refuse(404)
  },
}
