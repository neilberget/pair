// Local test entry point only. Shorten the wait for an actual workerd alarm.
// The deployed worker has neither of these methods nor any test time overrides.
import worker, { PairRoom as Room } from './worker.mjs'

export class PairRoom extends Room {
  async inspectExpiry(shorten) {
    const storage = this.ctx.storage
    const rooms = storage.kv.get('room')
    const link = rooms?.values().next().value
    if (shorten && link) {
      link.expires = Date.now() + 50
      storage.kv.put('room', rooms)
      await storage.setAlarm(link.expires)
    }
    return {
      fields: Object.keys(link ?? {}).sort(), phase: link?.phase,
      expires: link?.expires, alarm: await storage.getAlarm(),
    }
  }
}

export default {
  async fetch(request, env) {
    const path = new URL(request.url).pathname
    if (!path.startsWith('/probe/')) return worker.fetch(request, env)
    const room = env.ROOMS.getByName(path.slice('/probe/'.length))
    return Response.json(await room.inspectExpiry(request.method === 'POST'))
  },
}
