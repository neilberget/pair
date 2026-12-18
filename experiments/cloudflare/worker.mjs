// Locked test deployment. Only the operator's synthetic driver has access.
// Never serve code, return a private key, or log a URL, header or message.
import { DurableObject } from 'cloudflare:workers'
import { preview } from './landing.mjs'
import { Buffer } from 'node:buffer'
import { createHash, timingSafeEqual } from 'node:crypto'
import { createRegistry, key } from '../links/registry.mjs'
import { mintJoin, unwrapToken, verifyCreator, verifyJoin, wrapToken } from './grants.mjs'

const common = {
  'Cache-Control': 'no-store',
  'Content-Security-Policy': "default-src 'none'; base-uri 'none'; frame-ancestors 'none'; form-action 'none'",
  'Referrer-Policy': 'no-referrer',
  'X-Content-Type-Options': 'nosniff',
  'X-Robots-Tag': 'noindex, nofollow, noarchive',
  'Cross-Origin-Resource-Policy': 'same-origin',
}
const refuse = status => Response.json({ error: 'Unavailable' }, { status, headers: common })
const codeFor = (id, digest) => createHash('sha256').update(id + '.' + digest).digest('base64url')
const matches = (actual, expected) => key(actual) &&
  timingSafeEqual(Buffer.from(actual), Buffer.from(expected))

// Each invitation has one SQLite-backed object. Store the room only after
// reading the entire request. No awaits between reading state and updating it.
export class PairRoom extends DurableObject {
  async perform({ action, id, body, authorization }) {
    const storage = this.ctx.storage
    const links = storage.kv.get('room') ?? new Map()
    const before = links.values().next().value
    const registry = createRegistry({ credential: this.env.STARTER_CREDENTIAL, links })
    // Even if the alarm is delayed, a request can never revive an expired room.
    registry.sweep()
    let result
    if (action === 'lookup') {
      const open = registry.findOpen(id, value => codeFor(value, this.env.CLIENT_DIGEST))
      result = open ? { status: 200, payload: open } : { status: 404, payload: null }
    } else if (action !== 'alarm') {
      result = registry.transact(id, action, body, authorization)
    }
    const after = links.values().next().value
    if (after !== before) {
      if (after) storage.kv.put('room', links)
      else storage.kv.delete('room')
    }
    if (after && (action === 'alarm' || after.expires !== before?.expires)) {
      await storage.setAlarm(after.expires)
    }
    return result
  }

  async alarm() {
    await this.perform({ action: 'alarm' })
  }
}

async function readBody(request) {
  if (!/^application\/json(?:\s*;\s*charset=utf-8)?$/i.test(request.headers.get('content-type') ?? '')) {
    return refuse(415)
  }
  if (Number(request.headers.get('content-length')) > 8192) return refuse(413)
  if (!request.body) return refuse(400)
  const bytes = new Uint8Array(8192)
  let length = 0
  try {
    for await (const chunk of request.body) {
      if (chunk.length > bytes.length - length) return refuse(413)
      bytes.set(chunk, length)
      length += chunk.length
    }
    return JSON.parse(new TextDecoder('utf-8', { fatal: true }).decode(bytes.subarray(0, length)))
  } catch {
    return refuse(400)
  }
}

// Two independent clients, and no shared pilot secret. Each caller holds
// a signed grant for one thing: creating rooms, one join, or one side of one
// room. All of them are checked here, before a room's storage is reached.
// The room object keeps the registry's own bearer checks behind this one.
async function v2(request, env, url) {
  if (request.headers.has('origin') || request.headers.has('sec-fetch-site')) return refuse(403)
  const route = /^\/v2\/(?:(invite)|([A-Za-z0-9_-]{43})(?:\/(join|accept|send|end|read))?)$/.exec(url.pathname)
  if (!route || (!route[1] && !key(route[2]))) return refuse(404)
  let id = route[2]
  const action = route[1] ?? route[3] ?? 'status'
  const offered = /^Bearer ([A-Za-z0-9._-]{1,128})$/.exec(request.headers.get('authorization') ?? '')?.[1]
  // What the registry is shown: the starter credential to create a room,
  // nothing for a join, and otherwise the participant token it issued.
  let authorization
  if (action === 'invite') {
    if (!verifyCreator(env, offered)) return refuse(401)
    authorization = 'Bearer ' + env.STARTER_CREDENTIAL
  } else if (action === 'join') {
    if (!verifyJoin(env, id, offered)) return refuse(401)
  } else {
    const held = unwrapToken(env, id, offered)
    if (!held) return refuse(401)
    if (action === 'accept' && held.role !== 'starter') return refuse(403)
    authorization = 'Bearer ' + held.raw
  }
  const write = action !== 'status'
  if (request.method !== (write ? 'POST' : 'GET')) return refuse(405)
  const body = write ? await readBody(request) : undefined
  if (body instanceof Response) return body
  if (action === 'invite') {
    if (!key(body?.id)) return refuse(400)
    id = body.id
  }
  // The prefix keeps these rooms apart from the ones /api derives.
  const room = env.ROOMS.getByName('v2:' + id)
  let { status, payload } = await room.perform({
    action, id: action === 'invite' ? null : id, body, authorization,
  })
  if (action === 'invite' && status === 201) {
    payload = {
      ...payload, token: wrapToken(env, id, 'starter', payload.token),
      grant: mintJoin(env, id, payload.expires),
    }
  } else if (action === 'join' && status === 200) {
    payload = { ...payload, token: wrapToken(env, id, 'guest', payload.token) }
  }
  return Response.json(payload, { status, headers: common })
}

async function handle(request, env) {
  const url = new URL(request.url)
  if (!key(env.PILOT_ACCESS) || !key(env.STARTER_CREDENTIAL) ||
      env.PILOT_ACCESS === env.STARTER_CREDENTIAL || !/^[a-f0-9]{64}$/.test(env.CLIENT_DIGEST)) {
    return refuse(503)
  }
  if (url.protocol !== 'https:' || url.origin !== env.PILOT_ORIGIN ||
      url.href !== url.origin + url.pathname) return refuse(404)

  // Unauthenticated previews never consult storage, even for a real link.
  const page = /^\/join\/([A-Za-z0-9_-]{43})$/.exec(url.pathname)
  if (page && key(page[1])) {
    if (!['GET', 'HEAD'].includes(request.method)) return refuse(405)
    return preview(request, common)
  }

  if (url.pathname.startsWith('/v2/')) return v2(request, env, url)
  if (!url.pathname.startsWith('/api/')) return refuse(404)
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
    code = id = lookup[1]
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
  const { status, payload } = await room.perform({ action, id, body, authorization })
  return Response.json(payload, { status, headers: common })
}

export default {
  async fetch(request, env) {
    try { return await handle(request, env) } catch { return refuse(503) }
  },
}
