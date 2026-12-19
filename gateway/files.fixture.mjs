// Local test entry point only: the host of host.fixture.mjs, whose rooms can
// also say what their file table holds. Nothing here is deployed.
import host, { PairRoom as Room } from './host.fixture.mjs'

export class PairRoom extends Room {
  // Null before a room has ever stored a file, then its rows and bytes.
  chunks() {
    const sql = this.ctx.storage.sql
    if (!sql.exec("SELECT count(*) AS n FROM sqlite_master WHERE name = 'file_chunks'").one().n) return null
    return sql.exec('SELECT count(*) AS rows, coalesce(sum(length(data)), 0) AS bytes, ' +
      'coalesce(max(length(data)), 0) AS widest FROM file_chunks').one()
  }
}

export default {
  async fetch(request, env) {
    const [, id] = /^\/chunks\/(.+)$/.exec(new URL(request.url).pathname) ?? []
    if (id) return Response.json(await env.ROOMS.getByName('v2:' + id).chunks())
    return host.fetch(request, env)
  },
}
