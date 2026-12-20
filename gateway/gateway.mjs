// The relay as a module. worker.mjs deploys it by itself. A host Worker can
// mount it instead: it exports a subclass of PairRoom bound as ROOMS, passes
// requests to relay() and ends a room with closeRoom(). It can also say whose
// sign-in token a caller holds, and how long and how much a new room may
// run. README.md has all of it.
// Never serve code, return a private key, or log a URL, header or message.
import { DurableObject } from 'cloudflare:workers'
import { common, here, readBody, readBytes, refuse } from './http.mjs'
import { preview } from './landing.mjs'
import { createRegistry, FILE_HEADER, key, MAX_FILE_BYTES, most } from './registry.mjs'
import { mintJoin, unwrapToken, verifyCreator, verifyJoin, wrapToken } from './grants.mjs'
import { requireVersion } from './version.mjs'

const first = links => links.entries().next().value ?? []
// The prefix keeps these rooms apart from any a wrapper derives another way.
const named = (env, id) => env.ROOMS.getByName('v2:' + id)
const TOKEN = /^[A-Za-z0-9._-]{1,128}$/
const NAME = /^[A-Za-z0-9][A-Za-z0-9._-]{0,31}$/
// Rows of a stored file, each well under the 2 MiB a SQLite value may hold.
const CHUNK = 512 * 1024
const signIn = () => Response.json({ error: 'Sign-in required' }, { status: 403, headers: common })

// The name the host vouches for behind a sign-in token, or null: no host
// hook, no such token, or an answer that is not a short plain name. The
// relay never looks inside the token and never stores it.
async function vouched(hooks, token) {
  if (!hooks.authenticate || typeof token !== 'string' || !TOKEN.test(token)) return null
  const user = (await hooks.authenticate(token))?.user
  return typeof user === 'string' && NAME.test(user) ? user : null
}

// What a host is told about one change: which room, when and how much.
// Never what was said: no box, key, proof, token or credential is copied.
function describe(room, before, after, { action, done, subject, actor }, at) {
  if (!after || after === before) return null
  // A retired ID that has since been forgotten counts as no room at all.
  const prior = before?.phase === 'ended' ? undefined : before
  const messages = (after.messages ?? prior?.messages ?? []).length
  // Names the host itself vouched for. A room where nobody signed in has none.
  const users = after.users ?? prior?.users
  // An ended room has forgotten its limit, so that comes from the room it was.
  const maxMessages = most(after.phase === 'ended' && prior ? prior : after)
  const event = {
    room, at, phase: after.phase, was: prior?.phase ?? null, messages, maxMessages, ...(users && { users }),
  }
  if (after.phase === 'ended') {
    if (!prior) return null
    const by = !done ? 'expiry' : action === 'close' ? 'host' : actor
    return { ...event, type: 'end', by, at: by === 'expiry' ? Math.min(at, prior.expires) : at }
  }
  event.expires = after.expires
  if (!prior) return { ...event, type: 'invite', subject }
  if (after.phase === 'pending' && prior.phase === 'open') return { ...event, type: 'join', guest: after.guest.name }
  if (after.phase === 'connected' && prior.phase === 'pending') return { ...event, type: 'accept' }
  return messages > prior.messages.length ? { ...event, type: 'send' } : null
}

// Each invitation has one SQLite-backed object. Store the room only after
// reading the entire request. No awaits between reading state and updating it.
export class PairRoom extends DurableObject {
  // For a host to override. Called once for each invite, join, accept, send
  // and end, after the change is stored, also when a room ends by the clock
  // with no request. What it throws is dropped: it cannot fail the relay.
  observe(_event) {}

  #chunked = false

  // The table of stored files' ciphertext, made the first time it is needed.
  #chunks() {
    if (!this.#chunked) {
      this.ctx.storage.sql.exec(
        'CREATE TABLE IF NOT EXISTS file_chunks (file_id TEXT NOT NULL, seq INTEGER NOT NULL, ' +
        'data BLOB NOT NULL, PRIMARY KEY (file_id, seq))')
      this.#chunked = true
    }
    return this.ctx.storage.sql
  }

  // `subject` and `actor` only label the event. Neither is checked or stored.
  // `user` is a name the host vouched for in relay(). The room keeps it.
  // `limits` is what the host allows a new room, and the registry checks it.
  // `file` is a file's ID, and `data` the ciphertext of one to upload.
  async perform({ action, id, body, authorization, subject, actor, user, limits, file, data }) {
    const storage = this.ctx.storage
    const links = storage.kv.get('room') ?? new Map()
    const [held, before] = first(links)
    const registry = createRegistry({ credential: this.env.STARTER_CREDENTIAL, links })
    // Even if the alarm is delayed, a request can never revive an expired room.
    registry.sweep()
    let result
    if (action === 'close') {
      result = { status: registry.close(held) ? 200 : 404, payload: null }
    } else if (action === 'upload') {
      result = registry.record(id, file, data?.byteLength, authorization)
    } else if (action === 'download') {
      result = registry.stored(id, file, authorization)
      if (result.status === 200) result = this.#read(file, result)
    } else if (action !== 'alarm') {
      result = registry.transact(id, action, body, authorization, user, limits)
    }
    const [room, after] = first(links)
    // Files live only while their room is connected. Once it is not, no
    // ciphertext of theirs is kept. The clock and the host check every time.
    const wipe = after?.phase !== 'connected' &&
      (before?.phase === 'connected' || action === 'alarm' || action === 'close')
    const upload = action === 'upload' && result.status === 201
    // The bytes and the room that counts them are stored together, or neither is.
    storage.transactionSync(() => {
      if (upload) {
        const sql = this.#chunks()
        for (let seq = 0; seq * CHUNK < data.byteLength; seq++) {
          const part = data.slice(seq * CHUNK, (seq + 1) * CHUNK)
          sql.exec('INSERT INTO file_chunks (file_id, seq, data) VALUES (?, ?, ?)', file, seq, part.buffer)
        }
      }
      if (wipe) this.#chunks().exec('DELETE FROM file_chunks')
      if (after !== before) {
        if (after) storage.kv.put('room', links)
        else storage.kv.delete('room')
      }
    })
    if (after && (action === 'alarm' || after.expires !== before?.expires)) {
      await storage.setAlarm(after.expires)
    }
    const done = result?.status >= 200 && result.status < 300
    const event = describe(room, before, after, { action, done, subject, actor }, Date.now())
    if (event) {
      try { await this.observe(event) } catch {}
    }
    return result
  }

  // A stored file's ciphertext, read in one step with the check that allowed it.
  #read(file, allowed) {
    const rows = this.#chunks().exec('SELECT data FROM file_chunks WHERE file_id = ? ORDER BY seq', file).toArray()
    const length = rows.reduce((sum, row) => sum + row.data.byteLength, 0)
    if (length !== allowed.payload.size + FILE_HEADER) return { status: 503, payload: { error: 'Unavailable' } }
    const bytes = new Uint8Array(length)
    let at = 0
    for (const { data } of rows) {
      bytes.set(new Uint8Array(data), at)
      at += data.byteLength
    }
    return { ...allowed, data: bytes }
  }

  // For the host alone, through closeRoom. No credential is involved.
  async close() {
    return (await this.perform({ action: 'close' })).status === 200
  }

  async alarm() {
    await this.perform({ action: 'alarm' })
  }
}

// Two independent clients, and no shared pilot secret. Each caller holds
// a signed grant for one thing: creating rooms, one join, or one side of one
// room. All of them are checked here, before a room's storage is reached.
// The room object keeps the registry's own bearer checks behind this one.
// A host that signs users in adds one more caller: the holder of a sign-in
// token, who may create rooms as a creation grant does, and may show the
// token beside a join grant to be named to the other side.
async function v2(request, env, url, hooks) {
  if (request.headers.has('origin') || request.headers.has('sec-fetch-site')) return refuse(403)
  const files = /^\/v2\/([A-Za-z0-9_-]{43})\/files\/([A-Za-z0-9_-]{43})$/.exec(url.pathname)
  if (files) return await filed(request, env, files[1], files[2])
  const route = /^\/v2\/(?:(invite)|([A-Za-z0-9_-]{43})(?:\/(join|accept|send|end|read))?)$/.exec(url.pathname)
  if (!route || (!route[1] && !key(route[2]))) return refuse(404)
  let id = route[2]
  const action = route[1] ?? route[3] ?? 'status'
  if ((action === 'invite' || action === 'join') && request.method === 'POST') {
    const min = hooks.minVersion !== undefined ? hooks.minVersion : env.MIN_PAIR_VERSION
    const upgrade = requireVersion(request, min)
    if (upgrade) return upgrade
  }
  const offered = /^Bearer ([A-Za-z0-9._-]{1,128})$/.exec(request.headers.get('authorization') ?? '')?.[1]
  // What the registry is shown: the starter credential to create a room,
  // nothing for a join, and otherwise the participant token it issued.
  let authorization, subject, actor, user, limits
  if (action === 'invite') {
    // A creation grant names an operator's label. Only a sign-in is a verified name.
    subject = verifyCreator(env, offered)?.subject
    if (!subject) subject = user = await vouched(hooks, offered)
    if (!subject) return refuse(401)
    authorization = 'Bearer ' + env.STARTER_CREDENTIAL
  } else if (action === 'join') {
    if (!verifyJoin(env, id, offered)) return refuse(401)
    // Optional, and beside the join grant. One that no longer stands is refused,
    // never quietly dropped: the guest would be shown as someone they are not.
    const shown = request.headers.get('pair-identity')
    if (shown !== null && hooks.authenticate) {
      user = await vouched(hooks, shown)
      if (!user) return signIn()
    }
  } else {
    const held = unwrapToken(env, id, offered)
    if (!held) return refuse(401)
    if (action === 'accept' && held.role !== 'starter') return refuse(403)
    authorization = 'Bearer ' + held.raw
    actor = held.role
  }
  const write = action !== 'status'
  if (request.method !== (write ? 'POST' : 'GET')) return refuse(405)
  const body = write ? await readBody(request) : undefined
  if (body instanceof Response) return body
  if (action === 'invite') {
    if (!key(body?.id)) return refuse(400)
    // Without a host that signs users in, no guest could ever join such a room.
    if (body.verified !== undefined && !hooks.authenticate) return refuse(400)
    id = body.id
    // Only the three numbers cross to the room, whatever else the host's answer holds.
    const { linkTtlMs, sessionTtlMs, maxMessages } = await hooks.limits?.({ user: user ?? null, subject }) ?? {}
    limits = { linkTtlMs, sessionTtlMs, maxMessages }
  }
  let { status, payload } = await named(env, id).perform({
    action, id: action === 'invite' ? null : id, body, authorization, subject, actor, user, limits,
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

// One encrypted file of a connected room: POST stores its ciphertext once,
// GET gives it back to either side. The relay never sees its key or name,
// only its size. The room object checks the token, phase and limits again.
async function filed(request, env, id, fileId) {
  if (!key(id) || !key(fileId)) return refuse(404)
  const offered = /^Bearer ([A-Za-z0-9._-]{1,128})$/.exec(request.headers.get('authorization') ?? '')?.[1]
  const held = unwrapToken(env, id, offered)
  if (!held) return refuse(401)
  const upload = request.method === 'POST'
  if (!upload && request.method !== 'GET') return refuse(405)
  const data = upload ? await readBytes(request, MAX_FILE_BYTES + FILE_HEADER) : undefined
  if (data instanceof Response) return data
  const { status, payload, data: bytes } = await named(env, id).perform({
    action: upload ? 'upload' : 'download', id, file: fileId, data,
    authorization: 'Bearer ' + held.raw, actor: held.role,
  })
  if (!bytes) return Response.json(payload, { status, headers: common })
  return new Response(bytes, {
    status, headers: { ...common, 'Content-Type': 'application/octet-stream', 'Content-Length': String(bytes.byteLength) },
  })
}

// The answer to a request under /v2/ or /join/, or null for any other
// path, which is the host's to answer. `hooks.authenticate`, if the host
// gives one, turns a sign-in token into { user } or null. `hooks.limits`
// says what a new room is allowed, for an invite alone. `hooks.minVersion`,
// or `env.MIN_PAIR_VERSION`, refuses older clients on new invites and joins.
// What a hook throws is a 503.
export async function relay(request, env, hooks = {}) {
  const url = new URL(request.url)
  const page = url.pathname.startsWith('/join/')
  if (!page && !url.pathname.startsWith('/v2/')) return null
  try {
    if (!key(env.STARTER_CREDENTIAL)) return refuse(503)
    if (!here(url, env)) return refuse(404)
    if (!page) return await v2(request, env, url, hooks)
    // Unauthenticated previews never consult storage, even for a real link.
    if (!key(/^\/join\/([A-Za-z0-9_-]{43})$/.exec(url.pathname)?.[1])) return refuse(404)
    if (!['GET', 'HEAD'].includes(request.method)) return refuse(405)
    return preview(request, common)
  } catch {
    return refuse(503)
  }
}

// For the host alone: ends a room in any phase, as either participant
// could. True if there was a room to end. Its observer hears of it as an
// end by "host". Call this only once the host's own checks have passed.
export async function closeRoom(env, id) {
  return key(id) && named(env, id).close()
}
