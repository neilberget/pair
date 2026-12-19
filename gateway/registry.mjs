// The invitation protocol without a transport. Every call is synchronous:
// a caller that has the whole request in hand gets the check and its
// matching write with nothing in between. Only node:crypto and node:buffer
// are imported, so the loopback broker and a Worker can share this file.
import { Buffer } from 'node:buffer'
import { createHash, randomBytes, timingSafeEqual } from 'node:crypto'

const MAX_LINKS = 128 // Includes recently retired IDs.
const ACTIONS = new Set(['invite', 'join', 'status', 'end', 'accept', 'send', 'read'])
const digest = value => createHash('sha256').update(value).digest()
const issue = () => randomBytes(32).toString('base64url')
// Kept as hex text, so a stored link survives a JSON round trip.
const bearer = token => digest('Bearer ' + token).toString('hex')
const reply = (status, payload) => ({ status, payload })
// What a room says of who signed in. Absent from a room where nobody did
// and nothing asked for it, so such a room reads as it always has.
const signed = ({ users, verifiedOnly }) => ({ ...(users && { users }), ...(verifiedOnly && { verifiedOnly }) })
const fail = (status, error) => reply(status, { error })

// What every client older than `limits: true` takes for granted and tells
// its user: a link good for ten minutes, a session of fifteen, 40 messages.
const ASSUMED = { linkTtlMs: 600000, sessionTtlMs: 900000, maxMessages: 40 }
// The least and the most a room may be given, whoever asks.
export const BOUNDS = {
  linkTtlMs: [60000, 7200000], sessionTtlMs: [60000, 14400000], maxMessages: [1, 200],
}
// No more than an older client assumes, for each limit named.
const cap = (limits, ...names) =>
  ({ ...limits, ...Object.fromEntries(names.map(name => [name, Math.min(limits[name], ASSUMED[name])])) })
// How many messages a stored room takes. One stored before rooms kept their limits takes 40.
export const most = link => link.limits?.maxMessages ?? ASSUMED.maxMessages

// Encrypted files, for rooms whose two clients both say `files: true`. Sizes
// are of the plaintext. A stored file is its ciphertext: a 12-byte IV, then
// the sealed bytes and a 16-byte tag, so FILE_HEADER more than the plaintext.
export const MAX_FILE_BYTES = 10 * 1024 * 1024
export const FILE_HEADER = 28
export const MAX_TOTAL_FILE_BYTES = 50 * 1024 * 1024
export const MAX_FILES = 20
// What invite, join and status say of them, in a room that takes files.
const FILES = { maxFileBytes: MAX_FILE_BYTES, maxTotalBytes: MAX_TOTAL_FILE_BYTES, maxFiles: MAX_FILES }
const filing = link => link.filesEnabled === true ? { files: FILES } : {}
// The same room with no trace of files, for one where a side never asked.
const unfiled = ({ filesEnabled, fileMeta, totalFileBytes, ...link }) => link

function matches(stored, offered) {
  if (typeof stored !== 'string') return false
  const expected = Buffer.from(stored, 'hex')
  return expected.length === offered.length && timingSafeEqual(expected, offered)
}

export function key(value) {
  if (typeof value !== 'string' || value.length !== 43) return false
  const bytes = Buffer.from(value, 'base64url')
  return bytes.length === 32 && bytes.toString('base64url') === value
}

function fields(body, ...names) {
  return body !== null && typeof body === 'object' && !Array.isArray(body) &&
    Object.keys(body).length === names.length && names.every(name => Object.hasOwn(body, name))
}

// The same, for a body that may also carry flags. Each is left out or exactly true.
function flagged(body, flags, ...names) {
  if (body === null || typeof body !== 'object' || Array.isArray(body)) return false
  const rest = { ...body }
  for (const flag of flags) if (rest[flag] === true) delete rest[flag]
  return fields(rest, ...names)
}

// `links` needs get, set, has, delete, size and iteration over entries.
// A stored link is plain JSON data and is never changed in place: every
// change is a set() of a new object, so a store that records writes or
// hands out copies sees all of them. `ttlMs`, `sessionMs` and `maxMessages`
// are what a room gets when its invite names no limits of its own.
export function createRegistry({
  credential, now = Date.now, ttlMs = 1800000, sessionMs = 3600000, maxMessages = 100, links = new Map(),
}) {
  if (typeof credential !== 'string' || !credential.trim()) throw new Error('Missing starter credential')
  const creator = bearer(credential)
  const defaults = { linkTtlMs: ttlMs, sessionTtlMs: sessionMs, maxMessages }
  // A room's own limits. One stored before rooms kept them is as old clients assume.
  const held = link => link.limits ?? cap(defaults, 'linkTtlMs', 'sessionTtlMs', 'maxMessages')
  // What an answer says of them. A join can bring both down, so status has the last word.
  const told = link => (({ sessionTtlMs, maxMessages }) => ({ sessionTtlMs, maxMessages }))(held(link))
  // The limits for a new room: each one given as a whole number, kept
  // within BOUNDS, and the default for any other.
  const settle = given => Object.fromEntries(Object.entries(defaults).map(([name, usual]) => {
    const value = given?.[name]
    const [least, top] = BOUNDS[name]
    return [name, Number.isSafeInteger(value) ? Math.min(Math.max(value, least), top) : usual]
  }))

  // Discard all private data when retiring. Prevent a previously shared
  // URL from being reissued for the lifetime of another complete exchange.
  function retire(id, at) {
    const { linkTtlMs, sessionTtlMs } = held(links.get(id))
    const expires = at + linkTtlMs + sessionTtlMs
    links.set(id, { phase: 'ended', expires })
    return expires
  }

  // Returns when the next entry falls due, or null when none is left.
  function expire(at) {
    let next = null
    for (const [id, link] of [...links]) {
      let { expires } = link
      if (!(at < expires)) {
        if (link.phase === 'ended') {
          links.delete(id)
          continue
        }
        expires = retire(id, at)
      }
      if (next === null || expires < next) next = expires
    }
    return next
  }

  function lookup(id, at) {
    expire(at)
    const link = links.get(id)
    return link?.phase === 'ended' ? undefined : link
  }

  // `id` is null for invite. `authorization` is the whole header value,
  // "Bearer " included, or undefined when the request had none. A caller
  // that saw the header more than once passes a string that cannot match,
  // such as the empty one: present, and wrong. `user` is a name the caller
  // has verified for this request by its own means, or nothing. It is
  // never read from a body: an invite's becomes the starter and a join's
  // the guest. `limits` is what the caller allows a new room, and counts
  // for an invite alone: any of linkTtlMs, sessionTtlMs and maxMessages.
  //
  // A client says `limits: true` to be given more than older clients assume,
  // and then reads what its room allows from the answers. A room gets more
  // only if both sides say it: an invite without it makes a room as older
  // clients assume, and a join without it brings the room down to fifteen
  // minutes and 40 messages, which that guest's user was told before agreeing.
  function transact(id, action, body, authorization, user, limits) {
    if (!ACTIONS.has(action)) return fail(404, 'Unknown endpoint')
    const at = now()
    const link = lookup(id, at)
    const auth = authorization !== undefined && authorization !== null
    const offered = digest(typeof authorization === 'string' ? authorization : '')
    const invalid = () => fail(400, 'Invalid request')
    const denied = () => fail(401, 'Invalid credential')
    const conflict = () => fail(409, 'Invitation no longer available')

    if (action === 'invite') {
      if (!matches(creator, offered)) return denied()
      // `verified: true` lets only a guest with a verified name ask to join.
      if (!flagged(body, ['verified', 'limits', 'files'], 'id') || !key(body.id)) return invalid()
      const only = body.verified === true
      if (links.has(body.id)) return conflict()
      if (links.size >= MAX_LINKS) return fail(503, 'Invitation limit reached')
      const token = issue()
      const allowed = body.limits === true ? settle(limits)
        : cap(settle(limits), 'linkTtlMs', 'sessionTtlMs', 'maxMessages')
      const expires = at + allowed.linkTtlMs
      const link = {
        phase: 'open', expires, starter: bearer(token), guest: null, guestAuth: null, messages: [],
        guestProof: null, starterProof: null, limits: allowed,
        ...((user || only) && { users: { starter: user ?? null, guest: null } }),
        ...(only && { verifiedOnly: true }),
        // Only a room whose starter takes files keeps any record of them.
        ...(body.files === true && { filesEnabled: true, fileMeta: [], totalFileBytes: 0 }),
      }
      links.set(body.id, link)
      return reply(201, { token, phase: 'open', expires, ...told(link), ...signed(link), ...filing(link) })
    }

    if (!link) return fail(404, 'Invitation unavailable')
    if (action === 'join') {
      if (auth) return denied()
      if (link.phase !== 'open') return conflict()
      if (!flagged(body, ['limits', 'files'], 'name', 'key', 'proof') || !key(body.key) || body.key === id || !key(body.proof) ||
          typeof body.name !== 'string' || !/^[A-Za-z0-9][A-Za-z0-9 ._-]{0,31}$/.test(body.name)) {
        return invalid()
      }
      // Refused with the request slot still free, so the guest can sign in and ask again.
      if (link.verifiedOnly && !user) return fail(403, 'Sign-in required')
      const token = issue()
      const allowed = body.limits === true ? held(link) : cap(held(link), 'sessionTtlMs', 'maxMessages')
      // A guest that does not take files makes a room without them, so a
      // newer starter never sends that guest a file it cannot read.
      const pending = {
        ...(body.files === true ? link : unfiled(link)), phase: 'pending', guest: { name: body.name, key: body.key },
        guestAuth: bearer(token), guestProof: body.proof, limits: allowed,
        ...(user && { users: { starter: link.users?.starter ?? null, guest: user } }),
      }
      links.set(id, pending)
      return reply(200, {
        token, phase: 'pending', expires: link.expires, ...told(pending), ...signed(pending), ...filing(pending),
      })
    }

    const starter = matches(link.starter, offered)
    const isGuest = matches(link.guestAuth, offered)
    if (!starter && !isGuest) return denied()
    if (action === 'status') {
      const { phase, expires, guest, guestProof, starterProof, messages, read = {} } = link
      return reply(200, {
        phase, expires, guest, guestProof, starterProof, messages, read, ...told(link), ...signed(link),
        ...filing(link),
      })
    }
    if (action === 'end') {
      if (!fields(body)) return invalid()
      retire(id, at)
      return reply(200, { phase: 'ended' })
    }
    if (action === 'accept') {
      if (!starter) return fail(403, 'Only the starter can accept')
      if (!fields(body, 'key', 'proof') || !key(body.key) || !key(body.proof)) return invalid()
      if (link.phase !== 'pending' || body.key !== link.guest.key) return conflict()
      const expires = at + held(link).sessionTtlMs
      links.set(id, { ...link, phase: 'connected', starterProof: body.proof, expires })
      return reply(200, { phase: 'connected', expires })
    }

    if (link.phase !== 'connected') return fail(409, 'Waiting for acceptance')
    if (action === 'read') {
      // How far one side's agent has been shown the conversation, with a tag
      // only the other side can check. It only moves forward, and a repeat
      // or a late arrival changes nothing.
      if (!fields(body, 'count', 'proof') || !Number.isSafeInteger(body.count) || body.count < 1 ||
          !key(body.proof)) return invalid()
      if (body.count > link.messages.length) return fail(409, 'Message index changed')
      const side = starter ? 'starter' : 'guest'
      const held = link.read?.[side]
      if (held?.count >= body.count) return reply(200, { count: held.count })
      links.set(id, { ...link, read: { ...link.read, [side]: { count: body.count, proof: body.proof } } })
      return reply(200, { count: body.count })
    }
    // A file's message is the sealed note that names it, in a room that takes files.
    const file = body?.kind === 'file' && link.filesEnabled === true
    if (!(file ? fields(body, 'index', 'box', 'kind') : fields(body, 'index', 'box')) ||
        !Number.isSafeInteger(body.index) ||
        typeof body.box !== 'string' || body.box.length < 32 || body.box.length > 6000 ||
        Buffer.from(body.box, 'base64url').toString('base64url') !== body.box) return invalid()
    if (link.messages.length >= held(link).maxMessages) return fail(409, 'Message limit reached')
    if (body.index !== link.messages.length) return fail(409, 'Message index changed')
    const message = { side: starter ? 'starter' : 'guest', box: body.box, ...(file && { kind: 'file' }) }
    links.set(id, { ...link, messages: [...link.messages, message] })
    return reply(200, { index: body.index })
  }

  // The room and side behind a participant's token, for one file, or the
  // refusal to give instead. Files move only in a connected room that takes them.
  function participant(id, fileId, authorization) {
    if (!key(fileId)) return { refusal: fail(400, 'Invalid request') }
    const link = lookup(id, now())
    if (!link) return { refusal: fail(404, 'Invitation unavailable') }
    const offered = digest(typeof authorization === 'string' ? authorization : '')
    const starter = matches(link.starter, offered)
    if (!starter && !matches(link.guestAuth, offered)) return { refusal: fail(401, 'Invalid credential') }
    if (link.phase !== 'connected') return { refusal: fail(409, 'Waiting for acceptance') }
    if (link.filesEnabled !== true) return { refusal: fail(409, 'Files unavailable') }
    return { link, side: starter ? 'starter' : 'guest' }
  }

  // Records that `length` bytes of ciphertext were given for a new file.
  // Only the size is kept here: the caller stores the bytes, and only after a
  // 201, in the same step as the room. `authorization` is as for transact.
  function record(id, fileId, length, authorization) {
    if (!Number.isSafeInteger(length) || length <= FILE_HEADER) return fail(400, 'Invalid request')
    const size = length - FILE_HEADER
    if (size > MAX_FILE_BYTES) return fail(413, 'File too large')
    const { refusal, link, side } = participant(id, fileId, authorization)
    if (refusal) return refusal
    if (link.fileMeta.some(file => file.id === fileId)) return fail(409, 'File already exists')
    if (link.fileMeta.length >= MAX_FILES || link.totalFileBytes + size > MAX_TOTAL_FILE_BYTES) {
      return fail(409, 'File limit reached')
    }
    links.set(id, {
      ...link, fileMeta: [...link.fileMeta, { id: fileId, side, size }], totalFileBytes: link.totalFileBytes + size,
    })
    return reply(201, { id: fileId, size })
  }

  // Whether a participant may fetch a file the room holds, and its plaintext size.
  function stored(id, fileId, authorization) {
    const { refusal, link } = participant(id, fileId, authorization)
    if (refusal) return refusal
    const file = link.fileMeta.find(file => file.id === fileId)
    return file ? reply(200, { id: fileId, size: file.size }) : fail(404, 'File unavailable')
  }

  function inspect(id) {
    const link = lookup(id, now())
    return link?.phase === 'open' ? { phase: link.phase, expires: link.expires } : null
  }

  // The room table is bounded, including retired entries. Only open
  // invitations are visible through their public share code.
  function findOpen(code, address) {
    const at = now()
    for (const [id, link] of links) {
      if (link.phase === 'open' && link.expires > at && address(id) === code) {
        return { id, expires: link.expires }
      }
    }
    return null
  }

  // Retires what has expired and drops retired entries past their reuse
  // guard, with no request needed. Returns when to run next, or null.
  const sweep = () => expire(now())

  // For whoever runs the relay, never for a request: no credential is
  // checked. Ends a link in any phase as `end` does, and says whether
  // there was one to end.
  function close(id) {
    const at = now()
    if (!lookup(id, at)) return false
    retire(id, at)
    return true
  }

  return { transact, record, stored, inspect, findOpen, sweep, close }
}
