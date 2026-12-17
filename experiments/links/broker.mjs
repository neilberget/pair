// Disposable, single-process invitation broker. The two bearer tokens
// authorize access to opaque boxes. Only the clients have decryption keys.
import { createHash, randomBytes, timingSafeEqual } from 'node:crypto'

const MAX_BODY = 8192
const MAX_LINKS = 128 // Includes recently retired IDs.
const utf8 = new TextDecoder('utf-8', { fatal: true })
const digest = value => createHash('sha256').update(value).digest()
const issue = () => randomBytes(32).toString('base64url')
const bearer = token => digest('Bearer ' + token)

function key(value) {
  if (typeof value !== 'string' || value.length !== 43) return false
  const bytes = Buffer.from(value, 'base64url')
  return bytes.length === 32 && bytes.toString('base64url') === value
}

function fields(body, ...names) {
  return body !== null && typeof body === 'object' && !Array.isArray(body) &&
    Object.keys(body).length === names.length && names.every(name => Object.hasOwn(body, name))
}

function send(res, status, payload) {
  res.writeHead(status, {
    'content-type': 'application/json; charset=utf-8',
    'cache-control': 'no-store',
    'x-content-type-options': 'nosniff',
  })
  res.end(JSON.stringify(payload))
}

function fail(res, status, error) {
  send(res, status, { error })
}

function readBody(req, res, done) {
  if (!/^application\/json(?:\s*;\s*charset=utf-8)?$/i.test(req.headers['content-type'] ?? '')) {
    return fail(res, 415, 'Expected application/json')
  }
  const chunks = []
  let size = 0
  req.on('data', chunk => {
    if (size > MAX_BODY) return
    size += chunk.length
    if (size > MAX_BODY) {
      res.setHeader('connection', 'close')
      return fail(res, 413, 'Request too large')
    }
    chunks.push(chunk)
  })
  req.once('end', () => {
    if (size > MAX_BODY || !req.complete || res.destroyed) return
    let body
    try {
      body = JSON.parse(utf8.decode(Buffer.concat(chunks)))
    } catch {
      return fail(res, 400, 'Invalid JSON')
    }
    done(body)
  })
}

export function createBroker({ credential, now = Date.now, ttlMs = 600000, sessionMs = 900000 }) {
  if (typeof credential !== 'string' || !credential.trim()) throw new Error('Missing starter credential')
  const creator = bearer(credential)
  const links = new Map()

  // Discard all private data when retiring. Prevent a previously shared
  // URL from being reissued for the lifetime of another complete exchange.
  function retire(id, at) {
    links.set(id, { phase: 'ended', expires: at + ttlMs + sessionMs })
  }

  function lookup(id, at) {
    for (const [name, link] of links) {
      if (at < link.expires) continue
      if (link.phase === 'ended') links.delete(name)
      else retire(name, at)
    }
    const link = links.get(id)
    return link?.phase === 'ended' ? undefined : link
  }

  // Always read the whole request before checking phase, expiry, key or
  // index. No asynchronous work between the check and the matching write.
  function transact(req, res, id, action, body) {
    const at = now()
    const link = lookup(id, at)
    const auth = req.headersDistinct.authorization
    const offered = digest(auth?.length === 1 ? auth[0] : '')
    const invalid = () => fail(res, 400, 'Invalid request')
    const denied = () => fail(res, 401, 'Invalid credential')
    const conflict = () => fail(res, 409, 'Invitation no longer available')

    if (action === 'invite') {
      if (!timingSafeEqual(creator, offered)) return denied()
      if (!fields(body, 'id') || !key(body.id)) return invalid()
      if (links.has(body.id)) return conflict()
      if (links.size >= MAX_LINKS) return fail(res, 503, 'Invitation limit reached')
      const token = issue()
      const expires = at + ttlMs
      links.set(body.id, {
        phase: 'open', expires, starter: bearer(token), guest: null, messages: [],
        guestProof: null, starterProof: null,
      })
      return send(res, 201, { token, phase: 'open', expires })
    }

    if (!link) return fail(res, 404, 'Invitation unavailable')
    if (action === 'join') {
      if (auth) return denied()
      if (link.phase !== 'open') return conflict()
      if (!fields(body, 'name', 'key', 'proof') || !key(body.key) || body.key === id || !key(body.proof) ||
          typeof body.name !== 'string' || !/^[A-Za-z0-9][A-Za-z0-9 ._-]{0,31}$/.test(body.name)) {
        return invalid()
      }
      const token = issue()
      link.guest = { name: body.name, key: body.key }
      link.guestAuth = bearer(token)
      link.guestProof = body.proof
      link.phase = 'pending'
      return send(res, 200, { token, phase: link.phase, expires: link.expires })
    }

    const starter = timingSafeEqual(link.starter, offered)
    const isGuest = link.guestAuth && timingSafeEqual(link.guestAuth, offered)
    if (!starter && !isGuest) return denied()
    if (action === 'status') {
      const { phase, expires, guest, guestProof, starterProof, messages } = link
      return send(res, 200, { phase, expires, guest, guestProof, starterProof, messages })
    }
    if (action === 'end') {
      if (!fields(body)) return invalid()
      retire(id, at)
      return send(res, 200, { phase: 'ended' })
    }
    if (action === 'accept') {
      if (!starter) return fail(res, 403, 'Only the starter can accept')
      if (!fields(body, 'key', 'proof') || !key(body.key) || !key(body.proof)) return invalid()
      if (link.phase !== 'pending' || body.key !== link.guest.key) return conflict()
      link.starterProof = body.proof
      link.phase = 'connected'
      link.expires = at + sessionMs
      return send(res, 200, { phase: link.phase, expires: link.expires })
    }

    if (link.phase !== 'connected') return fail(res, 409, 'Waiting for acceptance')
    if (!fields(body, 'index', 'box') || !Number.isSafeInteger(body.index) ||
        typeof body.box !== 'string' || body.box.length < 32 || body.box.length > 6000 ||
        Buffer.from(body.box, 'base64url').toString('base64url') !== body.box) return invalid()
    if (link.messages.length >= 40) return fail(res, 409, 'Message limit reached')
    if (body.index !== link.messages.length) return fail(res, 409, 'Message index changed')
    link.messages.push({ side: starter ? 'starter' : 'guest', box: body.box })
    return send(res, 200, { index: body.index })
  }

  function handle(req, res) {
    if (req.url === '/api/invite' && req.method === 'POST') {
      return readBody(req, res, body => transact(req, res, null, 'invite', body))
    }
    const match = /^\/api\/([A-Za-z0-9_-]{43})(?:\/(join|accept|send|end))?$/.exec(req.url)
    if (!match || !key(match[1])) return fail(res, 404, 'Unknown endpoint')
    const [, id, action = 'status'] = match
    if (action === 'status' && req.method === 'GET') return transact(req, res, id, action)
    if (action !== 'status' && req.method === 'POST') {
      return readBody(req, res, body => transact(req, res, id, action, body))
    }
    return fail(res, 405, 'Method not allowed')
  }

  handle.inspect = id => {
    const link = lookup(id, now())
    return link?.phase === 'open' ? { phase: link.phase, expires: link.expires } : null
  }
  // The room table is bounded, including retired entries. Only open
  // invitations are visible through their public share code.
  handle.findOpen = (code, address) => {
    const at = now()
    for (const [id, link] of links) {
      if (link.phase === 'open' && link.expires > at && address(id) === code) {
        return { id, expires: link.expires }
      }
    }
    return null
  }
  return handle
}
