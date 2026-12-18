// Pair link experiment. One file, Node 22+, no package installs or shell hooks.
// This is for synthetic examples on one machine. No agent or tool is launched.
import {
  createCipheriv, createDecipheriv, createHash, createHmac, createPrivateKey, createPublicKey,
  diffieHellman, generateKeyPairSync, hkdfSync, randomBytes, timingSafeEqual,
} from 'node:crypto'
import { constants, closeSync, fstatSync, lstatSync, mkdirSync, openSync,
  readFileSync, realpathSync, unlinkSync, writeFileSync } from 'node:fs'
import { homedir } from 'node:os'
import { join } from 'node:path'
import { request } from 'node:http'
import { pathToFileURL } from 'node:url'
import { setTimeout as delay } from 'node:timers/promises'

function check(ok, message = 'Invalid response from Pair') {
  if (!ok) throw new Error(message)
}

const encoded = bytes => bytes.toString('base64url')
function raw(key) {
  check(typeof key === 'string' && key.length === 43)
  const bytes = Buffer.from(key, 'base64url')
  check(bytes.length === 32 && encoded(bytes) === key)
  return bytes
}

// The original URL commits to the starter public key AND the client bytes.
// This is integrity relative to a trusted sender, not publisher identity.
export const clientDigest = createHash('sha256').update(readFileSync(new URL(import.meta.url))).digest('hex')
export function inviteCode(starter, digest = clientDigest) {
  raw(starter)
  return createHash('sha256').update(starter + '.' + digest).digest('base64url')
}

export function parseLink(url) {
  const match = /^http:\/\/127\.0\.0\.1:([1-9][0-9]{3,4})\/join\/([A-Za-z0-9_-]{43})$/.exec(url)
  check(match && +match[1] >= 1024 && +match[1] <= 65535, 'Expected a local Pair preview link')
  raw(match[2])
  return { origin: 'http://127.0.0.1:' + match[1], id: match[2] }
}

export function stateDir() {
  const dir = join(homedir(), '.pair-link-preview')
  mkdirSync(dir, { recursive: true, mode: 0o700 })
  const stat = lstatSync(dir)
  check(stat.isDirectory() && stat.uid === process.getuid() && !(stat.mode & 0o077),
    'Use a private Pair preview directory')
  return dir
}

function load(path) {
  const fd = openSync(path, constants.O_RDONLY | constants.O_NOFOLLOW | constants.O_NONBLOCK)
  try {
    const stat = fstatSync(fd)
    check(stat.isFile() && stat.size < 4096 && stat.uid === process.getuid() && !(stat.mode & 0o077),
      'Invalid client state')
    return JSON.parse(readFileSync(fd, 'utf8'))
  } finally {
    closeSync(fd)
  }
}

// A guest may forget its keys even if the service is gone. The filename
// alone omits the port, so it cannot identify the original session.
export function matchesGuest(file, url) {
  try {
    const local = load(file)
    if (local.side !== 'guest' || local.url !== url) return false
    raw(local.token)
    raw(local.secret?.x)
    // A checkout update must not strand local keys. Only cleanup uses
    // the saved build digest. Network operations still require this build.
    const digest = local.clientDigest ?? clientDigest
    return typeof digest === 'string' && /^[a-f0-9]{64}$/.test(digest) &&
      parseLink(url).id === inviteCode(local.id, digest)
  } catch {
    return false
  }
}

// Reserve the local slot before contacting the broker. Trying to join your
// own invitation from the same home must not consume the one guest slot.
async function reserve(path, claim) {
  const fd = openSync(path, 'wx', 0o600)
  try {
    const data = await claim()
    raw(data.token)
    writeFileSync(fd, JSON.stringify(data))
  } catch (error) {
    unlinkSync(path)
    throw error
  } finally {
    closeSync(fd)
  }
}

// Use numeric loopback and no proxy or redirect handling, even for a pasted URL.
async function api(origin, path, token, data, signal) {
  check(/^http:\/\/127\.0\.0\.1:[1-9][0-9]{3,4}$/.test(origin), 'Invalid local service')
  const headers = { 'Content-Type': 'application/json' }
  if (token) headers.Authorization = 'Bearer ' + encoded(raw(token))
  const timeout = AbortSignal.timeout(4000)
  const response = await new Promise((resolve, reject) => {
    const req = request(origin + '/api/' + path, {
      headers, method: data ? 'POST' : 'GET', agent: false,
      signal: signal ? AbortSignal.any([signal, timeout]) : timeout,
    }, resolve)
    req.on('error', reject)
    req.end(data && JSON.stringify(data))
  })
  const parts = []
  let size = 0
  for await (const part of response) {
    size += part.length
    check(size <= 256 * 1024, 'Oversized Pair response')
    parts.push(part)
  }
  if (response.statusCode === 404) {
    const error = new Error('Link unavailable, expired or ended')
    error.code = 'LINK_CLOSED'
    throw error
  }
  if (response.statusCode === 409) throw new Error('Session changed or link already used. Check status.')
  check(response.statusCode === 200 || response.statusCode === 201, 'Pair refused the request')
  return JSON.parse(Buffer.concat(parts))
}

export function freshKey() {
  return generateKeyPairSync('x25519').privateKey.export({ format: 'jwk' })
}

// Bind key confirmation to the exact link, both public keys and the guest
// label. A label is chosen by the guest and does not verify a human identity.
export function channel(url, side, secret, guest, id, pinnedOrigin) {
  // The separate synthetic relay probe supplies its own trusted HTTPS origin.
  // The client CLI, URL parser and network transport remain loopback-only.
  const origin = pinnedOrigin === undefined ? parseLink(url).origin : pinnedOrigin
  if (pinnedOrigin !== undefined) {
    check(typeof origin === 'string' && /^https:\/\/[a-z0-9-]+(?:\.[a-z0-9-]+)+$/.test(origin),
      'Invalid pilot origin')
  }
  check(url === origin + '/join/' + inviteCode(id), 'Client or starter does not match this invitation')
  check(/^[A-Za-z0-9][A-Za-z0-9 ._-]{0,31}$/.test(guest.name) && typeof guest.name === 'string')
  const key = guest.key
  raw(key)
  check(id !== key && (side === 'starter' || side === 'guest'))
  const privateKey = createPrivateKey({ format: 'jwk', key: secret })
  const local = createPublicKey(privateKey).export({ format: 'jwk' }).x
  check(local === (side === 'starter' ? id : key), 'Wrong local session')
  const peer = side === 'starter' ? key : id
  const publicKey = createPublicKey({ format: 'jwk', key: { kty: 'OKP', crv: 'X25519', x: peer } })
  const shared = diffieHellman({ privateKey, publicKey })
  const binding = JSON.stringify(['pair-link-preview-v1', url, key, guest.name])
  const derive = usage => hkdfSync('sha256', shared, Buffer.from(binding), usage, 32)
  const proof = who => createHmac('sha256', derive('confirm/' + who)).update(binding).digest()
  return {
    prove: () => encoded(proof(side)),
    verify(who, value) {
      check(timingSafeEqual(proof(who), raw(value)), 'Key confirmation failed')
    },
    seal(index, text) {
      const iv = randomBytes(12)
      const writer = createCipheriv('aes-256-gcm', derive('message/' + side), iv)
      writer.setAAD(Buffer.from(JSON.stringify([side, index])))
      const body = Buffer.concat([writer.update(text), writer.final()])
      return encoded(Buffer.concat([iv, writer.getAuthTag(), body]))
    },
    open({ side: author, box }, index) {
      check(author === 'starter' || author === 'guest')
      check(typeof box === 'string' && box.length < 6000)
      const bytes = Buffer.from(box, 'base64url')
      check(bytes.length > 28 && bytes.length <= 4124 && encoded(bytes) === box)
      const reader = createDecipheriv('aes-256-gcm', derive('message/' + author), bytes.subarray(0, 12))
      reader.setAuthTag(bytes.subarray(12, 28))
      reader.setAAD(Buffer.from(JSON.stringify([author, index])))
      const text = Buffer.concat([reader.update(bytes.subarray(28)), reader.final()])
      return { side: author, text: new TextDecoder('utf-8', { fatal: true }).decode(text) }
    },
  }
}

async function input() {
  check(!process.stdin.isTTY, 'Pipe approved text to send on stdin')
  const chunks = []
  let count = 0
  for await (const bytes of process.stdin) {
    count += bytes.length
    check(count <= 4096, 'Text exceeds 4096 bytes')
    chunks.push(bytes)
  }
  const text = new TextDecoder('utf-8', { fatal: true }).decode(Buffer.concat(chunks))
  check(text.trim(), 'Supply a message')
  return text
}

const usage = `Pair link preview · synthetic text on one machine only
  invite
  join URL --name NAME --confirm
  status URL
  wait URL [MILLISECONDS]   (first incoming text, default 30000, max 60000)
  accept URL GUEST_KEY --confirm
  send URL      (approved text on stdin)
  log URL
  end URL

Ask before installing or joining. Names are self-reported. End an
unexpected request and make another link. Never send private data.`

// A short wait only for the first inbound message. Keep approval, guest
// text and session keys out of the result. A timeout does not end the pair.
async function firstMessage(read, side, limit, signal) {
  const timer = AbortSignal.timeout(limit)
  const stop = signal ? AbortSignal.any([timer, signal]) : timer
  let last
  try {
    for (;;) {
      stop.throwIfAborted()
      const { phase, expires, messages, pipe } = await read(stop)
      check(phase !== 'open', 'Wait for a join request before waiting for a message')
      if (Date.now() >= expires) return 'closed'
      if (phase === 'connected') {
        const log = messages.map(pipe.open)
        if (log.some(entry => entry.side !== side)) return 'ready'
      }
      last = phase
      await delay(Math.max(1, Math.min(500, expires - Date.now())), undefined, { signal: stop })
    }
  } catch (error) {
    signal?.throwIfAborted()
    if (error.code === 'LINK_CLOSED') return 'closed'
    if (timer.aborted && last && (error.code === 'ABORT_ERR' || error === timer.reason)) return last
    throw error
  }
}

export async function run([verb, url, ...args], { signal } = {}) {
  if (!verb || verb === '--help') return usage
  if (verb === 'invite' && url === undefined) {
    const { origin, credential } = load(join(stateDir(), 'starter.json'))
    const secret = freshKey()
    const id = secret.x
    const link = origin + '/join/' + inviteCode(id)
    parseLink(link)
    await reserve(join(stateDir(), inviteCode(id) + '.json'), async () => {
      const { token } = await api(origin, 'invite', credential, { id })
      return { url: link, side: 'starter', id, secret, token }
    })
    return link
  }

  const { origin, id: code } = parseLink(url)
  const file = join(stateDir(), code + '.json')
  if (verb === 'join') {
    check(args.length === 3 && args[0] === '--name' && args[2] === '--confirm',
      'Ask the user before joining. Use join URL --name NAME --confirm')
    const { id } = await api(origin, 'lookup/' + code)
    const secret = freshKey()
    const guest = { name: args[1], key: secret.x }
    const proof = channel(url, 'guest', secret, guest, id).prove()
    await reserve(file, async () => {
      const { token } = await api(origin, id + '/join', null, { ...guest, proof })
      return { url, side: 'guest', id, secret, token, clientDigest }
    })
    return 'pending · waiting for the starter'
  }
  if (verb === 'accept') {
    check(args.length === 2 && args[1] === '--confirm',
      'Ask the starter before accepting. Use accept URL GUEST_KEY --confirm')
  } else if (verb === 'wait') {
    check(!args.length || (args.length === 1 && /^[1-9][0-9]{0,4}$/.test(args[0]) &&
      Number(args[0]) <= 60000), usage)
  } else {
    check(['status', 'send', 'log', 'end'].includes(verb) && !args.length, usage)
  }
  const local = load(file)
  check(local.url === url, 'Different link')
  const { side, id, secret, token } = local
  check(code === inviteCode(id), 'Use the original client for this invitation')
  const pin = file + '.accepted'
  const verifyPin = guest => {
    const approved = load(pin)
    check(guest.key === approved.key && guest.name === approved.name, 'Guest changed')
  }
  const update = (action, body) => api(origin, id + '/' + action, token, body)
  if (verb === 'end') {
    await update('end', {})
    unlinkSync(file)
    if (side === 'starter') {
      try { unlinkSync(pin) } catch (e) { if (e.code !== 'ENOENT') throw e }
    }
    return 'ended'
  }
  // Both ordinary reads and the bounded wait require the same peer proofs.
  const read = async signal => {
    const s = await api(origin, id, token, undefined, signal)
    const { phase, expires, guest, messages } = s
    check(['open', 'pending', 'connected'].includes(phase) && Number.isSafeInteger(expires))
    check(Array.isArray(messages) && messages.length <= 40 && (phase === 'connected' || !messages.length))
    check(phase === 'open' ? guest === null && side === 'starter' : guest?.key)
    const pipe = guest && channel(url, side, secret, guest, id)
    if (pipe) pipe.verify('guest', s.guestProof)
    if (phase === 'connected') {
      if (side === 'starter') verifyPin(guest)
      pipe.verify('starter', s.starterProof)
    }
    return { phase, expires, guest, messages, pipe }
  }
  if (verb === 'wait') return firstMessage(read, side, Number(args[0] ?? 30000), signal)
  const { phase, expires, guest, messages, pipe } = await read(signal)
  if (verb === 'status') {
    return JSON.stringify({ side, phase, expires, guest: guest && { name: guest.name, key: guest.key }, count: messages.length })
  }
  if (verb === 'accept') {
    check(side === 'starter' && phase === 'pending' && args[0] === guest.key,
      'No matching pending request')
    // Pin the local decision. A status response alone must never authorize
    // exchanging text with a guest or replacing a previously accepted peer.
    try {
      writeFileSync(pin, JSON.stringify({ name: guest.name, key: guest.key }),
        { flag: 'wx', mode: 0o600 })
    } catch (error) {
      if (error.code !== 'EEXIST') throw error
      verifyPin(guest)
    }
    await update('accept', { key: guest.key, proof: pipe.prove() })
    return 'connected'
  }
  check(phase === 'connected', 'Both people must agree before exchanging text')
  const log = messages.map(pipe.open)
  if (verb === 'log') return JSON.stringify(log)
  check(log.length < 40, 'Message limit reached')
  const index = log.length
  await update('send', { index, box: pipe.seal(index, await input()) })
  return 'sent'
}

if (process.argv[1] && import.meta.url === pathToFileURL(realpathSync(process.argv[1])).href) {
  run(process.argv.slice(2)).then(console.log).catch(error => {
    if (error.code === 'ENOENT') console.error('Pair preview not configured or link unknown')
    else if (error.code === 'EEXIST') console.error('This session already exists in this home')
    else if (error instanceof SyntaxError) console.error('Invalid client state or response')
    else console.error(error.message)
    process.exitCode = 1
  })
}
