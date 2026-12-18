// Disposable, single-process invitation broker. The two bearer tokens
// authorize access to opaque boxes. Only the clients have decryption keys.
// This file is the HTTP side. The protocol itself is in the gateway's registry.mjs.
import { createRegistry, key } from '../../gateway/registry.mjs'

const MAX_BODY = 8192
const utf8 = new TextDecoder('utf-8', { fatal: true })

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

export function createBroker({ credential, now, ttlMs, sessionMs }) {
  const registry = createRegistry({ credential, now, ttlMs, sessionMs })

  // Always read the whole request before the registry checks phase, expiry,
  // key or index. No asynchronous work between the check and its write.
  // A repeated Authorization header is passed as present but never valid.
  function transact(req, res, id, action, body) {
    const auth = req.headersDistinct.authorization
    const authorization = auth === undefined ? undefined : auth.length === 1 ? auth[0] : ''
    const { status, payload } = registry.transact(id, action, body, authorization)
    send(res, status, payload)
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

  handle.inspect = registry.inspect
  handle.findOpen = registry.findOpen
  handle.sweep = registry.sweep
  return handle
}
