import assert from 'node:assert/strict'
import { randomBytes } from 'node:crypto'
import test, { after, before } from 'node:test'
import { setTimeout as delay } from 'node:timers/promises'
import { fixture } from './fixture.mjs'
import {
  MAX_CREATOR_MS, mintCreator, mintJoin, unwrapToken, verifyCreator, verifyJoin, wrapToken,
} from './grants.mjs'

const key = () => randomBytes(32).toString('base64url')
const candidate = name => ({ name, key: key(), proof: key() })
const DAY = 24 * 60 * 60 * 1000
const MAC = /^[A-Za-z0-9_-]{43}$/
// Change one character of the tag and keep the encoding canonical.
const forge = value => value.slice(0, -2) + (value.at(-2) === 'A' ? 'B' : 'A') + value.at(-1)

test('a creation grant is stable, bounded to 30 days and tied to its settings', () => {
  const env = { STARTER_CREDENTIAL: key(), PILOT_ORIGIN: 'https://pair.example' }
  const now = 1800000000000
  const expires = now + MAX_CREATOR_MS
  const grant = mintCreator(env, 'sam-laptop', expires, now)
  const [subject, text, mac, ...rest] = grant.split('.')
  assert.deepEqual([subject, text, rest], ['sam-laptop', String(expires), []])
  assert.match(mac, MAC)
  assert.equal(mintCreator(env, 'sam-laptop', expires, now), grant)
  assert.notEqual(mintCreator(env, 'sam-desktop', expires, now).split('.')[2], mac)
  assert.equal(grant.includes(env.STARTER_CREDENTIAL), false)
  assert.deepEqual(verifyCreator(env, grant, now), { subject, expires })
  assert.deepEqual(verifyCreator(env, grant, expires - 1), { subject, expires })

  for (const at of [expires, expires + 1, now - 1]) assert.equal(verifyCreator(env, grant, at), null)
  for (const other of [
    { ...env, STARTER_CREDENTIAL: key() }, { ...env, PILOT_ORIGIN: 'https://other.example' },
  ]) assert.equal(verifyCreator(other, grant, now), null)
  for (const edited of [
    forge(grant), grant.replace('sam-laptop', 'sam-desktop'), grant.replace(text, String(expires - 1)),
    grant + '.', '.' + grant, grant.toUpperCase(), 'sam-laptop.' + text, mac, '', undefined, null, 7,
    env.STARTER_CREDENTIAL,
  ]) assert.equal(verifyCreator(env, edited, now), null)

  for (const bad of ['', 'Sam', 'sam.laptop', 'sam laptop', '-sam', 'sam-', 'a'.repeat(33), 'sam\n', 7, null]) {
    assert.throws(() => mintCreator(env, bad, expires, now), TypeError)
  }
  for (const bad of [now, now - 1, expires + 1, now + 0.5, String(expires), NaN, Infinity, undefined]) {
    assert.throws(() => mintCreator(env, 'sam', bad, now), RangeError)
  }
  for (const bad of [
    {}, undefined, { ...env, STARTER_CREDENTIAL: 'short' }, { ...env, PILOT_ORIGIN: 'http://pair.example' },
    { ...env, PILOT_ORIGIN: 'https://pair.example/' }, { ...env, PILOT_ORIGIN: 'https://pair.example\n' },
  ]) assert.throws(() => mintCreator(bad, 'sam', expires, now), TypeError)
  assert.throws(() => mintCreator(env, 'sam', Date.now() - 1), RangeError)
  assert.ok(verifyCreator(env, mintCreator(env, 'a', Date.now() + 1000)))
})

test('a grant for one purpose, room or role never passes as another', () => {
  const env = { STARTER_CREDENTIAL: key(), PILOT_ORIGIN: 'https://pair.example' }
  const now = 1800000000000
  const expires = now + 600000
  const id = key(), other = key(), raw = key()
  const creator = mintCreator(env, 'sam', expires, now)
  const join = mintJoin(env, id, expires)
  const starter = wrapToken(env, id, 'starter', raw)
  const guest = wrapToken(env, id, 'guest', raw)
  assert.match(join, /^[0-9]{13}\.[A-Za-z0-9_-]{43}$/)
  assert.match(starter, /^[A-Za-z0-9_-]{43}\.[A-Za-z0-9_-]{43}$/)
  assert.equal(new Set([creator, join, starter, guest].map(value => value.split('.').at(-1))).size, 4)

  assert.equal(verifyJoin(env, id, join, now), true)
  assert.equal(verifyJoin(env, id, join, expires - 1), true)
  assert.equal(verifyJoin(env, id, join, expires), false)
  assert.equal(verifyJoin(env, other, join, now), false)
  assert.equal(verifyJoin(env, id, mintJoin(env, other, expires), now), false)
  assert.equal(verifyJoin({ ...env, PILOT_ORIGIN: 'https://other.example' }, id, join, now), false)
  assert.equal(verifyJoin({ ...env, STARTER_CREDENTIAL: key() }, id, join, now), false)
  const [, mac] = join.split('.')
  for (const edited of [
    forge(join), (expires + 1) + '.' + mac, creator, 'sam.' + join, starter, raw + '.' + mac, mac, '', undefined,
  ]) assert.equal(verifyJoin(env, id, edited, now), false)

  assert.deepEqual(unwrapToken(env, id, starter), { role: 'starter', raw })
  assert.deepEqual(unwrapToken(env, id, guest), { role: 'guest', raw })
  assert.equal(unwrapToken(env, other, starter), null)
  assert.equal(unwrapToken({ ...env, PILOT_ORIGIN: 'https://other.example' }, id, starter), null)
  const fresh = key()
  for (const edited of [
    forge(starter), fresh + '.' + starter.split('.')[1], raw, raw + '.' + raw, raw + '.' + mac,
    join, creator, starter + '.', '', undefined,
  ]) assert.equal(unwrapToken(env, id, edited), null)

  assert.throws(() => mintJoin(env, 'short', expires), TypeError)
  assert.throws(() => mintJoin(env, id, expires / 1000), TypeError)
  assert.throws(() => wrapToken(env, id, 'operator', raw), TypeError)
  assert.throws(() => wrapToken(env, id, 'guest', 'short'), TypeError)
})

// One workerd instance for the HTTP tests below. Every room has a new key.
let relay
before(async () => { relay = await fixture() })
after(() => relay?.close())

function client() {
  const { mf, origin, credential } = relay
  // A second secret the relay has never seen, such as an operator might hold elsewhere.
  const access = key()
  const env = { STARTER_CREDENTIAL: credential, PILOT_ORIGIN: origin }
  const request = (path, init = {}, host = origin) =>
    mf.dispatchFetch(host + path, { ...init, redirect: 'manual' })
  // No pilot header anywhere: a /v2 caller has only what it was handed.
  async function v2(path, bearer, body, extra = {}) {
    const headers = { 'Content-Type': 'application/json', ...extra }
    if (bearer !== undefined) headers.Authorization = 'Bearer ' + bearer
    const res = await request('/v2/' + path, {
      method: body === undefined ? 'GET' : 'POST', headers, body: JSON.stringify(body),
    })
    assert.match(res.headers.get('cache-control') ?? '', /no-store/)
    assert.equal(res.headers.get('access-control-allow-origin'), null)
    return res
  }
  const creator = mintCreator(env, 'test-starter', Date.now() + DAY)
  const invite = id => v2('invite', creator, { id })
  return { env, request, v2, creator, invite, credential, access }
}

async function ok(response, expected = 200) {
  const res = await response
  assert.equal(res.status, expected)
  return res.json()
}

async function refused(response, expected) {
  const res = await response
  assert.equal(res.status, expected)
  assert.deepEqual(Object.keys(await res.json()), ['error'])
}

test('two clients complete an exchange with a creation grant and a one-room link', async () => {
  const { env, request, v2, invite, credential, access, creator } = client()
  const id = key()
  const created = await ok(invite(id), 201)
  assert.deepEqual(Object.keys(created), ['token', 'phase', 'expires', 'sessionTtlMs', 'maxMessages', 'grant'])
  const { token, expires, grant } = created
  assert.equal(created.phase, 'open')
  assert.ok(Number.isSafeInteger(expires) && expires > Date.now() && expires <= Date.now() + 600000)
  assert.equal(grant.split('.')[0], String(expires))
  assert.equal(grant, mintJoin(env, id, expires))
  assert.equal(unwrapToken(env, id, token).role, 'starter')

  const page = await request('/join/' + id)
  assert.equal(page.status, 200)
  const text = await page.text()
  for (const value of [id, grant, token]) assert.equal(text.includes(value), false)

  const peer = candidate('Guest')
  const joined = await ok(v2(id + '/join', grant, peer))
  assert.deepEqual(Object.keys(joined), ['token', 'phase', 'expires', 'sessionTtlMs', 'maxMessages'])
  assert.deepEqual([joined.phase, joined.expires], ['pending', expires])
  const guest = joined.token
  assert.equal(unwrapToken(env, id, guest).role, 'guest')
  // The guest received nothing that works anywhere else.
  for (const value of [credential, access, creator, token]) {
    assert.equal(JSON.stringify(joined).includes(value), false)
  }
  for (const held of [guest, grant]) await refused(v2('invite', held, { id: key() }), 401)

  const pending = await ok(v2(id, token))
  assert.deepEqual(pending.guest, { name: peer.name, key: peer.key })
  assert.equal(pending.guestProof, peer.proof)
  const decision = { key: peer.key, proof: key() }
  await refused(v2(id + '/send', guest, { index: 0, box: key() }), 409)
  const accepted = await ok(v2(id + '/accept', token, decision))
  assert.deepEqual(Object.keys(accepted), ['phase', 'expires'])
  assert.equal((await ok(v2(id, guest))).starterProof, decision.proof)
  const boxes = [key(), key()]
  assert.deepEqual(await ok(v2(id + '/send', token, { index: 0, box: boxes[0] })), { index: 0 })
  assert.deepEqual(await ok(v2(id + '/send', guest, { index: 1, box: boxes[1] })), { index: 1 })
  assert.deepEqual((await ok(v2(id, token))).messages, [
    { side: 'starter', box: boxes[0] }, { side: 'guest', box: boxes[1] },
  ])
  // Each side marks how far its agent was shown the conversation, for the other to see.
  const tag = key()
  assert.deepEqual((await ok(v2(id, guest))).read, {})
  await refused(v2(id + '/read', guest, { count: 3, proof: tag }), 409)
  await refused(v2(id + '/read', grant, { count: 1, proof: tag }), 401)
  assert.deepEqual(await ok(v2(id + '/read', guest, { count: 1, proof: tag })), { count: 1 })
  assert.deepEqual((await ok(v2(id, token))).read, { guest: { count: 1, proof: tag } })
  assert.deepEqual(await ok(v2(id + '/end', guest, {})), { phase: 'ended' })
  for (const side of [token, guest]) await refused(v2(id, side), 404)
  await refused(v2(id + '/read', guest, { count: 1, proof: tag }), 404)
})

test('only a current creation grant for this pilot can create a room', async () => {
  const { env, request, v2, invite, credential, access, creator } = client()
  const id = key()
  const now = Date.now()
  for (const bearer of [
    undefined, '', key(), credential, access, forge(creator),
    creator.replace('test-starter', 'test-admin'),
    mintCreator(env, 'late', now - DAY, now - 2 * DAY),
    mintCreator(env, 'long', now + 31 * DAY, now + 2 * DAY),
    mintCreator({ ...env, PILOT_ORIGIN: 'https://other.example' }, 'test-starter', now + DAY),
    mintCreator({ ...env, STARTER_CREDENTIAL: access }, 'test-starter', now + DAY),
    mintJoin(env, id, now + 600000), wrapToken(env, id, 'starter', key()),
  ]) await refused(v2('invite', bearer, { id }), 401)
  // No other header adds anything, and nothing is served under /api.
  await refused(v2('invite', credential, { id }, { 'X-Pair-Pilot': access }), 401)
  await refused(v2('invite', undefined, { id }, { 'X-Pair-Pilot': access }), 401)
  await refused(v2('invite', undefined, { id }, { Authorization: 'Bearer ' + creator + ', Bearer ' + creator }), 401)
  await refused(v2('invite', undefined, { id }, { Authorization: creator }), 401)
  const pilot = { 'X-Pair-Pilot': access, 'Content-Type': 'application/json' }
  await refused(request('/api/invite', {
    method: 'POST', headers: { ...pilot, Authorization: 'Bearer ' + creator }, body: JSON.stringify({ id }),
  }), 404)

  const { token } = await ok(invite(id), 201)
  // The same grant makes another room, but never the same one twice.
  await refused(invite(id), 409)
  await ok(v2('invite', mintCreator(env, 'someone-else', now + DAY), { id: key() }), 201)
  // Nor can a room be reached any other way than under /v2.
  const raw = token.split('.')[0]
  for (const bearer of [raw, token]) {
    await refused(request('/api/' + id, { headers: { ...pilot, Authorization: 'Bearer ' + bearer } }), 404)
  }
  await refused(request('/api/' + id + '/join', {
    method: 'POST', headers: pilot, body: JSON.stringify(candidate('Guest')),
  }), 404)
  assert.equal((await ok(v2(id, token))).phase, 'open')
})

test('a grant or token for another room, role or purpose is refused before the room is read', async () => {
  const { env, v2, invite, creator } = client()
  const a = key(), b = key()
  const first = await ok(invite(a), 201)
  const second = await ok(invite(b), 201)
  const peer = candidate('Guest')

  // Wrong room: each is valid, for the other invitation.
  await refused(v2(a + '/join', second.grant, peer), 401)
  await refused(v2(b, first.token), 401)
  await refused(v2(b + '/end', first.token, {}), 401)
  // Wrong purpose: no credential opens more than its own door.
  for (const bearer of [undefined, creator, first.token, first.token.split('.')[0], forge(first.grant)]) {
    await refused(v2(a + '/join', bearer, peer), 401)
  }
  for (const bearer of [undefined, creator, first.grant, first.token.split('.')[0], forge(first.token)]) {
    await refused(v2(a, bearer), 401)
    await refused(v2(a + '/end', bearer, {}), 401)
  }
  const { token: guest } = await ok(v2(a + '/join', first.grant, peer))
  await refused(v2(b, guest), 401)

  // Wrong role: a guest cannot accept itself, nor relabel its token.
  const decision = { key: peer.key, proof: key() }
  await refused(v2(a + '/accept', guest, decision), 403)
  const [raw, mac] = guest.split('.')
  const [starterRaw, starterMac] = first.token.split('.')
  for (const bearer of [raw + '.' + starterMac, starterRaw + '.' + mac, wrapToken(env, b, 'starter', raw)]) {
    await refused(v2(a + '/accept', bearer, decision), 401)
  }
  // Even a guest token signed as the starter's, which takes the operator's
  // credential, is still the guest's to the room. The room has the last word.
  await refused(v2(a + '/accept', wrapToken(env, a, 'starter', raw), decision), 403)
  await refused(v2(a + '/accept', wrapToken(env, a, 'starter', key()), decision), 401)
  await refused(v2(a, wrapToken(env, a, 'guest', key())), 401)
  // For a room that was never created, a forged token still gets 401 and a
  // signed one 404: the signature is judged before anything is looked up.
  const absent = key()
  await refused(v2(absent, forge(first.token)), 401)
  await refused(v2(absent, wrapToken(env, absent, 'starter', key())), 404)
  await refused(v2(absent + '/join', forge(first.grant), peer), 401)
  await refused(v2(absent + '/join', mintJoin(env, absent, Date.now() + 600000), peer), 404)

  assert.equal((await ok(v2(a + '/accept', first.token, decision))).phase, 'connected')
  assert.equal((await ok(v2(b, second.token))).phase, 'open')
})

test('a join grant ends with its invitation and cannot be replayed', async () => {
  const { env, v2, invite } = client()
  const id = key()
  const { token, grant, expires } = await ok(invite(id), 201)
  const [, mac] = grant.split('.')
  const now = Date.now()
  for (const bearer of [
    mintJoin(env, id, now - 1), mintJoin(env, id, now - DAY), (expires + 60000) + '.' + mac,
    (expires - 1) + '.' + mac, expires + '.' + mac + '.', String(expires), mac,
  ]) await refused(v2(id + '/join', bearer, candidate('Guest')), 401)

  const peer = candidate('Guest')
  const [winner, loser] = await Promise.all([peer, candidate('Second')].map(g => v2(id + '/join', grant, g)))
  const taken = [winner, loser].filter(res => res.ok)
  assert.equal(taken.length, 1)
  const { token: guest } = await taken[0].json()
  await refused(winner.ok ? loser : winner, 409)
  await refused(v2(id + '/join', grant, peer), 409)
  await refused(v2(id + '/join', grant, candidate('Third')), 409)
  assert.equal((await ok(v2(id, guest))).phase, 'pending')

  await ok(v2(id + '/end', token, {}))
  await refused(v2(id + '/join', grant, candidate('Late')), 404)
  await refused(v2(id + '/end', token, {}), 404)
  await refused(v2(id, guest), 404)
  await refused(invite(id), 409)
})

test('malformed, oversized and browser requests are refused without taking the slot', async () => {
  const { request, v2, invite, creator, access } = client()
  const id = key()
  const { token, grant } = await ok(invite(id), 201)
  const peer = candidate('Guest')
  const body = JSON.stringify(peer)
  const headers = { 'Content-Type': 'application/json', Authorization: 'Bearer ' + grant }
  const init = { method: 'POST', headers, body }
  const path = '/v2/' + id + '/join'

  await refused(request(path, init, 'https://other.example'), 404)
  await refused(request(path, init, 'http://pair.example'), 404)
  await refused(request(path + '?grant=' + grant, init), 404)
  for (const extra of [
    { Origin: 'https://pair.example' }, { Origin: 'https://other.example' }, { Origin: 'null' },
    { 'Sec-Fetch-Site': 'same-origin' }, { 'Sec-Fetch-Site': 'cross-site' },
  ]) {
    await refused(request(path, { ...init, headers: { ...headers, ...extra } }), 403)
    await refused(request('/v2/' + id, { headers: { Authorization: 'Bearer ' + token, ...extra } }), 403)
  }
  for (const method of ['GET', 'PUT', 'DELETE', 'OPTIONS']) {
    await refused(request(path, { method, headers }), 405)
  }
  await refused(request('/v2/' + id, { method: 'POST', headers: { ...headers, Authorization: 'Bearer ' + token }, body: '{}' }), 405)
  await refused(request('/v2/invite', { headers: { Authorization: 'Bearer ' + creator } }), 405)
  await refused(request(path, { ...init, headers: { ...headers, 'Content-Type': 'text/plain' } }), 415)
  await refused(request(path, { ...init, body: body.padEnd(8193) }), 413)
  for (const bad of [
    '{', '', 'null', '[]', new Uint8Array([0xff]), JSON.stringify({ ...peer, extra: true }),
    JSON.stringify({ ...peer, name: '' }), JSON.stringify({ ...peer, key: 'short' }),
    JSON.stringify({ ...peer, key: id }), JSON.stringify({ name: peer.name, key: peer.key }),
  ]) await refused(request(path, { ...init, body: bad }), 400)
  for (const bad of [{}, { id: 'short' }, { id: 7 }, { id: 'x'.repeat(43) }, { id: key(), extra: true }, null, [key()]]) {
    await refused(v2('invite', creator, bad), 400)
  }

  // There is no lookup, no listing and nothing under a longer path.
  for (const missing of [
    '/v2', '/v2/', '/v2/lookup/' + id, '/v2/' + id + '/lookup', '/v2/' + id + '/', '/v2/' + id + '/join/',
    '/v2/' + id + '/invite', '/v2/invite/' + id, '/v2/' + 'x'.repeat(43), '/v2/' + id.slice(1), '/V2/' + id,
    '/v2/v2:' + id, '/v3/' + id,
  ]) {
    for (const bearer of [token, grant, creator]) {
      await refused(request(missing, { headers: { Authorization: 'Bearer ' + bearer, 'X-Pair-Pilot': access } }), 404)
    }
  }

  assert.equal((await ok(v2(id, token))).phase, 'open')
  assert.equal((await ok(v2(id + '/join', grant, peer))).phase, 'pending')
})

test('alone, the relay knows nobody by name and says nothing of names', async () => {
  const { v2, invite } = client()
  const id = key()
  // Nobody could ever join a room for signed-in guests, and no token creates one.
  await refused(v2('invite', 'signed-in-ana', { id }), 401)
  await refused(v2('invite', client().creator, { id, verified: true }), 400)
  const { token, grant } = await ok(invite(id), 201)
  // A token shown by a guest is neither checked nor kept.
  const joined = await ok(v2(id + '/join', grant, candidate('Guest'), { 'Pair-Identity': 'signed-in-ben' }))
  assert.deepEqual(Object.keys(joined), ['token', 'phase', 'expires', 'sessionTtlMs', 'maxMessages'])
  const status = await ok(v2(id, token))
  assert.equal('users' in status || 'verifiedOnly' in status, false)
  // With no host to say otherwise, a client that reads its limits gets the relay's own.
  const roomy = await ok(v2('invite', client().creator, { id: key(), limits: true }), 201)
  assert.deepEqual([roomy.sessionTtlMs, roomy.maxMessages], [3600000, 100])
  assert.ok(roomy.expires > Date.now() + 1790000 && roomy.expires <= Date.now() + 1800000)
})

test('a link that outlives its room no longer joins', async t => {
  const { mf, origin, credential, close } = await fixture({}, { entry: new URL('./expiry.fixture.mjs', import.meta.url) })
  t.after(close)
  const env = { STARTER_CREDENTIAL: credential, PILOT_ORIGIN: origin }
  const call = (path, bearer, body) => mf.dispatchFetch(origin + path, {
    method: body ? 'POST' : 'GET', body: body && JSON.stringify(body),
    headers: { Authorization: 'Bearer ' + bearer, 'Content-Type': 'application/json' },
  })
  const id = key()
  const creator = mintCreator(env, 'test-starter', Date.now() + DAY)
  const { token, grant, expires } = await ok(call('/v2/invite', creator, { id }), 201)
  // The room object is the one named for /v2, and its alarm is set.
  const probe = async method => (await mf.dispatchFetch(origin + '/probe/v2:' + id, { method })).json()
  assert.deepEqual(await probe('GET'), {
    fields: ['expires', 'guest', 'guestAuth', 'guestProof', 'limits', 'messages', 'phase', 'starter', 'starterProof'],
    phase: 'open', expires, alarm: expires,
  })
  await probe('POST')
  await delay(80)
  // Both are still correctly signed and unexpired by their own text.
  assert.equal(verifyJoin(env, id, grant), true)
  await refused(call('/v2/' + id + '/join', grant, candidate('Late')), 404)
  await refused(call('/v2/' + id, token), 404)
  await refused(call('/v2/invite', creator, { id }), 409)
})
