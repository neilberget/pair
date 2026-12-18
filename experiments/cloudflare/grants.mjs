// Signed grants for the pilot's two independent clients. Each one carries
// an HMAC-SHA256 tag under the operator's starter credential, so the Worker
// can refuse a request without reading a room. Every tag covers the pilot
// origin, this format's version and a single purpose. A grant issued for
// one purpose, room or role never passes as another. Only node:crypto and
// node:buffer are imported, so the Worker and Node share this file.
import { Buffer } from 'node:buffer'
import { createHmac, timingSafeEqual } from 'node:crypto'
import { key } from '../links/registry.mjs'

export const MAX_CREATOR_MS = 30 * 24 * 60 * 60 * 1000
const SUBJECT = /^[a-z0-9](?:[a-z0-9-]{0,30}[a-z0-9])?$/
const CREATOR = /^([a-z0-9-]{1,32})\.([1-9][0-9]{12})\.([A-Za-z0-9_-]{43})$/
const JOIN = /^([1-9][0-9]{12})\.([A-Za-z0-9_-]{43})$/
const TOKEN = /^([A-Za-z0-9_-]{43})\.([A-Za-z0-9_-]{43})$/
const ROLES = ['starter', 'guest']
// Thirteen digits, so the text of an expiry has one form.
const time = value => Number.isSafeInteger(value) && value >= 1e12 && value < 1e13

// No field can hold a newline: each is checked by its caller or is fixed.
function tag(env, purpose, ...fields) {
  return createHmac('sha256', Buffer.from(env.STARTER_CREDENTIAL, 'base64url'))
    .update(['pair-pilot-grant', 'v2', env.PILOT_ORIGIN, purpose, ...fields].join('\n'))
    .digest('base64url')
}

function same(offered, expected) {
  return key(offered) && timingSafeEqual(Buffer.from(offered), Buffer.from(expected))
}

function settings(env) {
  let origin
  try { origin = new URL(env?.PILOT_ORIGIN) } catch {}
  if (!key(env?.STARTER_CREDENTIAL) || origin?.protocol !== 'https:' || origin.origin !== env.PILOT_ORIGIN) {
    throw new TypeError('Invalid pilot settings')
  }
}

// The right to create invitations until `expiresMs`, at most 30 days away.
// The result is "<subject>.<expiresMs>.<tag>" and names no room. The same
// subject and expiry always give the same string. Run by the operator only.
export function mintCreator(env, subject, expiresMs, now = Date.now()) {
  settings(env)
  if (typeof subject !== 'string' || !SUBJECT.test(subject)) throw new TypeError('Invalid subject')
  if (!time(expiresMs) || !(now < expiresMs) || expiresMs - now > MAX_CREATOR_MS) {
    throw new RangeError('Invalid expiry')
  }
  return subject + '.' + expiresMs + '.' + tag(env, 'create', subject, expiresMs)
}

// The Worker applies the 30-day limit to its own clock as well, so a longer
// grant is refused even when it was signed with the right credential.
export function verifyCreator(env, grant, now = Date.now()) {
  const [, subject, text, mac] = CREATOR.exec(grant) ?? []
  const expires = Number(text)
  if (!mac || !SUBJECT.test(subject) || !same(mac, tag(env, 'create', subject, expires))) return null
  if (!(now < expires) || expires - now > MAX_CREATOR_MS) return null
  return { subject, expires }
}

// What a guest holds: "<expiresMs>.<tag>", good for joining one room only.
export function mintJoin(env, id, expires) {
  if (!key(id) || !time(expires)) throw new TypeError('Invalid invitation')
  return expires + '.' + tag(env, 'join', id, expires)
}

export function verifyJoin(env, id, grant, now = Date.now()) {
  const [, text, mac] = JOIN.exec(grant) ?? []
  const expires = Number(text)
  return Boolean(mac) && key(id) && same(mac, tag(env, 'join', id, expires)) && now < expires
}

// A participant token leaves as "<raw>.<tag>". The tag names the room and
// the role, so a forged or misdirected token stops before any storage.
export function wrapToken(env, id, role, raw) {
  if (!key(id) || !ROLES.includes(role) || !key(raw)) throw new TypeError('Invalid token')
  return raw + '.' + tag(env, 'participant', id, role, raw)
}

export function unwrapToken(env, id, token) {
  const [, raw, mac] = TOKEN.exec(token) ?? []
  if (!mac || !key(id) || !key(raw)) return null
  const [starter, guest] = ROLES.map(role => same(mac, tag(env, 'participant', id, role, raw)))
  return starter ? { role: 'starter', raw } : guest ? { role: 'guest', raw } : null
}
