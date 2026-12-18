// Locked test deployment. Only the operator's synthetic driver has access.
// Never serve code, return a private key, or log a URL, header or message.
import { DurableObject } from 'cloudflare:workers'
import { Buffer } from 'node:buffer'
import { createHash, timingSafeEqual } from 'node:crypto'
import { createRegistry, key } from '../links/registry.mjs'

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
    const text = 'Pair · private relay test. Reading this page does not join. No installation or public access is available.\n'
    return new Response(request.method === 'GET' ? text : null, {
      headers: { ...common, 'Content-Type': 'text/plain; charset=utf-8' },
    })
  }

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
