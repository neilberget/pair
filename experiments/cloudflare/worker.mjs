// Test only, never deployed: the operator's first, single-process API under
// /api, kept for the smoke client. It wraps the gateway, which answers /v2
// and /join as it does when deployed. Every /api request needs the
// operator's own header, and its rooms are apart from the ones /v2 names.
import { Buffer } from 'node:buffer'
import { createHash, timingSafeEqual } from 'node:crypto'
import { PairRoom as Room, relay } from '../../gateway/gateway.mjs'
import { common, here, readBody, refuse } from '../../gateway/http.mjs'
import { createRegistry, key } from '../../gateway/registry.mjs'

const codeFor = (id, digest) => createHash('sha256').update(id + '.' + digest).digest('base64url')
const matches = (actual, expected) => key(actual) &&
  timingSafeEqual(Buffer.from(actual), Buffer.from(expected))

export class PairRoom extends Room {
  // The open invitation behind a share code, after the usual expiry check.
  async lookup(code) {
    await this.perform({ action: 'alarm' })
    const links = this.ctx.storage.kv.get('room') ?? new Map()
    const registry = createRegistry({ credential: this.env.STARTER_CREDENTIAL, links })
    const open = registry.findOpen(code, value => codeFor(value, this.env.CLIENT_DIGEST))
    return open ? { status: 200, payload: open } : { status: 404, payload: null }
  }
}

async function api(request, env, url) {
  if (!key(env.PILOT_ACCESS) || !key(env.STARTER_CREDENTIAL) ||
      env.PILOT_ACCESS === env.STARTER_CREDENTIAL || !/^[a-f0-9]{64}$/.test(env.CLIENT_DIGEST)) {
    return refuse(503)
  }
  if (!here(url, env)) return refuse(404)
  if (request.headers.has('origin') || request.headers.has('sec-fetch-site') ||
      !matches(request.headers.get('x-pair-pilot'), env.PILOT_ACCESS)) return refuse(403)
  const authorization = request.headers.get('authorization')
  let id, action, code
  const lookup = /^\/api\/lookup\/([A-Za-z0-9_-]{43})$/.exec(url.pathname)
  if (url.pathname === '/api/invite') {
    if (!authorization?.startsWith('Bearer ') ||
        !matches(authorization.slice(7), env.STARTER_CREDENTIAL)) return refuse(401)
    action = 'invite'
    id = null
  } else if (lookup && key(lookup[1])) {
    action = 'lookup'
    code = lookup[1]
  } else {
    const route = /^\/api\/([A-Za-z0-9_-]{43})(?:\/(join|accept|send|end))?$/.exec(url.pathname)
    if (!route || !key(route[1])) return refuse(404)
    id = route[1]
    action = route[2] ?? 'status'
  }
  const write = action !== 'lookup' && action !== 'status'
  if (request.method !== (write ? 'POST' : 'GET')) return refuse(405)
  const body = write ? await readBody(request) : undefined
  if (body instanceof Response) return body
  if (action === 'invite' && !key(body?.id)) return refuse(400)
  code ??= codeFor(id ?? body.id, env.CLIENT_DIGEST)
  const room = env.ROOMS.getByName(code)
  const { status, payload } = action === 'lookup'
    ? await room.lookup(code)
    : await room.perform({ action, id, body, authorization })
  return Response.json(payload, { status, headers: common })
}

export default {
  async fetch(request, env) {
    const url = new URL(request.url)
    try {
      if (url.pathname.startsWith('/api/')) return await api(request, env, url)
      return await relay(request, env) ?? refuse(404)
    } catch {
      return refuse(503)
    }
  },
}
