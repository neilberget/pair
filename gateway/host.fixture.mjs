// Local test entry point only: a host Worker as README.md describes one.
// Its room keeps what it was told and then fails, as a careless host might.
import probe, { PairRoom as Room } from './expiry.fixture.mjs'
import { closeRoom, relay } from './gateway.mjs'

// A host that signs users in. A token names its user, except one it took back.
const authenticate = async token => {
  const [, user] = /^signed-in-(.+)$/.exec(token) ?? []
  return user && user !== 'revoked' ? { user } : null
}

// What this host allows a room, by the name its starter signed in with or
// was granted. Any other name gets the relay's own limits.
const allowed = {
  tuned: { linkTtlMs: 1200000, sessionTtlMs: 7200000, maxMessages: 3 },
  brief: { linkTtlMs: 120000, sessionTtlMs: 300000, maxMessages: 2 },
  greedy: { linkTtlMs: 1e12, sessionTtlMs: 1e12, maxMessages: 1e6, note: 'never kept' },
  meagre: { linkTtlMs: 1, sessionTtlMs: 0, maxMessages: -5 },
  odd: { linkTtlMs: '1200000', sessionTtlMs: 1.5, maxMessages: null },
}
const limits = async ({ user, subject }) => {
  if ((user ?? subject) === 'broken') throw new Error('This host cannot say')
  return allowed[user ?? subject]
}

export class PairRoom extends Room {
  observe(event) {
    const kv = this.ctx.storage.kv
    kv.put('seen', [...kv.get('seen') ?? [], event])
    throw new Error('This host fails after every event')
  }

  seen() {
    return this.ctx.storage.kv.get('seen') ?? []
  }
}

export default {
  async fetch(request, env) {
    const [, verb, id] = /^\/host\/(seen|close)\/(.+)$/.exec(new URL(request.url).pathname) ?? []
    if (verb === 'close') return Response.json(await closeRoom(env, id))
    if (verb === 'seen') return Response.json(await env.ROOMS.getByName('v2:' + id).seen())
    return await relay(request, env, { authenticate, limits }) ?? probe.fetch(request, env)
  },
}
