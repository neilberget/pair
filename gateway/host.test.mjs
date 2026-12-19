import assert from 'node:assert/strict'
import { randomBytes } from 'node:crypto'
import test, { after, before } from 'node:test'
import { setTimeout as delay } from 'node:timers/promises'
import { fixture } from './fixture.mjs'
import { mintCreator } from './grants.mjs'

const key = () => randomBytes(32).toString('base64url')

let relay
before(async () => { relay = await fixture({}, { entry: new URL('./host.fixture.mjs', import.meta.url) }) })
after(() => relay?.close())

// One room, with every secret that passes through the relay collected.
// `as` is a sign-in token to create the room with, in place of a creation grant.
async function room({ as, verified } = {}) {
  const { mf, origin, credential } = relay
  const env = { STARTER_CREDENTIAL: credential, PILOT_ORIGIN: origin }
  const id = key()
  const secrets = [credential, as ?? mintCreator(env, 'sam-laptop', Date.now() + 60000)]
  async function v2(path, bearer, body, expected = 200, identity) {
    if (identity) secrets.push(identity)
    const res = await mf.dispatchFetch(origin + '/v2/' + path, {
      method: body ? 'POST' : 'GET', body: body && JSON.stringify(body),
      headers: {
        Authorization: 'Bearer ' + bearer, 'Content-Type': 'application/json',
        ...(identity && { 'Pair-Identity': identity }),
      },
    })
    assert.equal(res.status, expected)
    const payload = await res.json()
    for (const value of [payload.token, payload.grant, body?.key, body?.proof, body?.box]) {
      // A token and a grant are also secret in each signed part, but not the expiry a grant opens with.
      if (value) secrets.push(value, ...value.split('.').filter(part => part.length === 43))
    }
    return payload
  }
  const host = async verb => (await mf.dispatchFetch(origin + '/host/' + verb + '/' + id)).json()
  const starter = await v2('invite', secrets[1], verified ? { id, verified } : { id }, 201)
  return { id, v2, starter, secrets, seen: () => host('seen'), close: () => host('close') }
}

test('a host hears of each step as metadata, and its own failure changes nothing', async () => {
  const { id, v2, starter, secrets, seen, close } = await room()
  const peer = { name: 'Maya', key: key(), proof: key() }
  const guest = await v2(id + '/join', starter.grant, peer)
  const accepted = await v2(id + '/accept', starter.token, { key: peer.key, proof: key() })
  await v2(id + '/send', starter.token, { index: 0, box: randomBytes(900).toString('base64url') })
  await v2(id + '/send', guest.token, { index: 1, box: randomBytes(900).toString('base64url') })
  // Reading, receipts and refusals are not steps.
  await v2(id, guest.token)
  await v2(id + '/read', guest.token, { count: 1, proof: key() })
  await v2(id + '/send', guest.token, { index: 1, box: key() }, 409)
  assert.equal(await close(), true)
  assert.equal(await close(), false)
  await v2(id, starter.token, undefined, 404)

  const events = await seen()
  const at = events.map(event => event.at)
  assert.ok(at.every(Number.isSafeInteger) && at.join() === at.toSorted((a, b) => a - b).join())
  assert.deepEqual(events.map(({ at, ...rest }) => rest), [
    { type: 'invite', room: id, phase: 'open', was: null, messages: 0, expires: starter.expires, subject: 'sam-laptop' },
    { type: 'join', room: id, phase: 'pending', was: 'open', messages: 0, expires: starter.expires, guest: 'Maya' },
    { type: 'accept', room: id, phase: 'connected', was: 'pending', messages: 0, expires: accepted.expires },
    { type: 'send', room: id, phase: 'connected', was: 'connected', messages: 1, expires: accepted.expires },
    { type: 'send', room: id, phase: 'connected', was: 'connected', messages: 2, expires: accepted.expires },
    { type: 'end', room: id, phase: 'ended', was: 'connected', messages: 2, by: 'host' },
  ].map(event => ({ ...event, maxMessages: 40 })))
  const told = JSON.stringify(events)
  for (const secret of secrets) assert.equal(told.includes(secret), false)
})

test('an end names the side that ended, and a host can close a room nobody joined', async () => {
  const declined = await room()
  await v2Join(declined)
  await declined.v2(declined.id + '/end', declined.starter.token, {})
  const { at, ...end } = (await declined.seen()).at(-1)
  assert.deepEqual(end, {
    type: 'end', room: declined.id, phase: 'ended', was: 'pending', messages: 0, maxMessages: 40, by: 'starter',
  })

  const left = await room()
  const guest = await v2Join(left)
  await left.v2(left.id + '/end', guest.token, {})
  assert.equal((await left.seen()).at(-1).by, 'guest')
  assert.equal(await left.close(), false)

  const unused = await room()
  assert.equal(await unused.close(), true)
  assert.deepEqual((await unused.seen()).map(event => [event.type, event.was, event.by]), [
    ['invite', null, undefined], ['end', 'open', 'host'],
  ])
  // Nothing to close: an ID nobody invited, and text that is not an ID.
  const { mf, origin } = relay
  for (const id of [key(), 'short', 'v2:' + unused.id]) {
    assert.equal(await (await mf.dispatchFetch(origin + '/host/close/' + id)).json(), false)
  }
})

const v2Join = ({ id, v2, starter }, identity) =>
  v2(id + '/join', starter.grant, { name: 'Guest', key: key(), proof: key() }, 200, identity)

test('a room that runs out of time ends by expiry, with no request', async () => {
  const { mf, origin } = relay
  const { id, seen } = await room()
  await mf.dispatchFetch(origin + '/probe/v2:' + id, { method: 'POST' })
  const deadline = Date.now() + 5000
  let events
  do {
    await delay(40)
    events = await seen()
  } while (events.length < 2 && Date.now() < deadline)
  assert.deepEqual(events.map(event => event.type), ['invite', 'end'])
  const { at, ...end } = events[1]
  assert.deepEqual(end, { type: 'end', room: id, phase: 'ended', was: 'open', messages: 0, maxMessages: 40, by: 'expiry' })
  assert.ok(at >= events[0].at && at <= Date.now())
})

test('a host that signs users in has both sides named to each other and to itself', async () => {
  const { id, v2, starter, secrets, seen } = await room({ as: 'signed-in-ana' })
  assert.deepEqual(starter.users, { starter: 'ana', guest: null })
  const peer = { name: 'Guest', key: key(), proof: key() }
  // A token the host took back is refused, and never joins without a name instead.
  assert.deepEqual(await v2(id + '/join', starter.grant, peer, 403, 'signed-in-revoked'), { error: 'Sign-in required' })
  const guest = await v2(id + '/join', starter.grant, peer, 200, 'signed-in-ben')
  const users = { starter: 'ana', guest: 'ben' }
  assert.deepEqual(guest.users, users)
  assert.deepEqual((await v2(id, starter.token)).users, users)
  assert.deepEqual((await v2(id, guest.token)).users, users)
  await v2(id + '/end', guest.token, {})

  const events = await seen()
  assert.deepEqual(events.map(event => [event.type, event.subject, event.users]), [
    ['invite', 'ana', { starter: 'ana', guest: null }], ['join', undefined, users], ['end', undefined, users],
  ])
  const told = JSON.stringify(events)
  for (const secret of secrets) assert.equal(told.includes(secret), false)
})

test('a creation grant and a guest with no token stay unnamed beside a signed-in peer', async () => {
  const granted = await room()
  assert.equal('users' in granted.starter, false)
  const guest = await v2Join(granted, 'signed-in-ben')
  assert.deepEqual(guest.users, { starter: null, guest: 'ben' })

  const signed = await room({ as: 'signed-in-ana' })
  assert.deepEqual((await v2Join(signed)).users, { starter: 'ana', guest: null })
  assert.equal((await signed.seen()).at(-1).guest, 'Guest')
})

test('a room for signed-in guests refuses the others and keeps its one request', async () => {
  const { id, v2, starter, seen } = await room({ verified: true })
  assert.equal(starter.verifiedOnly, true)
  const peer = { name: 'Guest', key: key(), proof: key() }
  const refusal = { error: 'Sign-in required' }
  assert.deepEqual(await v2(id + '/join', starter.grant, peer, 403), refusal)
  assert.deepEqual(await v2(id + '/join', starter.grant, peer, 403, 'signed-in-revoked'), refusal)
  const waiting = await v2(id, starter.token)
  assert.deepEqual([waiting.phase, waiting.verifiedOnly, waiting.users], ['open', true, { starter: null, guest: null }])
  const guest = await v2(id + '/join', starter.grant, peer, 200, 'signed-in-ben')
  assert.deepEqual([guest.phase, guest.verifiedOnly, guest.users], ['pending', true, { starter: null, guest: 'ben' }])
  assert.deepEqual((await seen()).map(event => event.type), ['invite', 'join'])
})

test('only a token the host knows, naming a short plain user, creates a room', async () => {
  const { mf, origin } = relay
  const invite = (bearer, body = { id: key() }) => mf.dispatchFetch(origin + '/v2/invite', {
    method: 'POST', body: JSON.stringify(body),
    headers: { Authorization: 'Bearer ' + bearer, 'Content-Type': 'application/json' },
  })
  for (const bearer of ['signed-in-revoked', 'stranger', 'signed-in-' + 'a'.repeat(33), 'signed-in-.ana']) {
    assert.equal((await invite(bearer)).status, 401, bearer)
  }
  for (const verified of [false, 'yes', 1, null]) {
    assert.equal((await invite('signed-in-ana', { id: key(), verified })).status, 400)
  }
  assert.equal((await invite('signed-in-ana')).status, 201)
})
