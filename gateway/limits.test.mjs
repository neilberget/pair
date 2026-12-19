import assert from 'node:assert/strict'
import { randomBytes } from 'node:crypto'
import test, { after, before } from 'node:test'
import { fixture } from './fixture.mjs'
import { mintCreator } from './grants.mjs'
import { createRegistry } from './registry.mjs'

const key = () => randomBytes(32).toString('base64url')
const MINUTE = 60000

let relay
before(async () => { relay = await fixture({}, { entry: new URL('./host.fixture.mjs', import.meta.url) }) })
after(() => relay?.close())

async function v2(path, bearer, body, expected = 200) {
  const res = await relay.mf.dispatchFetch(relay.origin + '/v2/' + path, {
    method: body ? 'POST' : 'GET', body: body && JSON.stringify(body),
    headers: { Authorization: 'Bearer ' + bearer, 'Content-Type': 'application/json' },
  })
  assert.equal(res.status, expected, path)
  return res.json()
}

// A room made by a signed-in starter, up to its acceptance. `reads` says
// which sides tell the relay that they read their limits from its answers.
async function room(name, reads = {}) {
  const id = key()
  const began = Date.now()
  const starter = await v2('invite', 'signed-in-' + name, { id, ...(reads.starter && { limits: true }) }, 201)
  const peer = { name: 'Guest', key: key(), proof: key() }
  const join = () => v2(id + '/join', starter.grant, { ...peer, ...(reads.guest && { limits: true }) })
  const accept = () => v2(id + '/accept', starter.token, { key: peer.key, proof: key() })
  const send = (index, expected) => v2(id + '/send', starter.token, { index, box: key() }, expected)
  const seen = async () => (await relay.mf.dispatchFetch(relay.origin + '/host/seen/' + id)).json()
  // Whether a time the relay gave lies `span` after a moment between then and now.
  const lasts = (expires, span, from = began) => expires >= from + span && expires <= Date.now() + span
  return { id, starter, join, accept, send, seen, lasts }
}

test('a client that says nothing of limits gets what every older client assumes', async () => {
  const { id, starter, join, accept, send, seen, lasts } = await room('ana')
  assert.ok(lasts(starter.expires, 10 * MINUTE))
  assert.equal(starter.grant.split('.')[0], String(starter.expires))
  assert.deepEqual([starter.sessionTtlMs, starter.maxMessages], [15 * MINUTE, 40])
  const guest = await join()
  assert.deepEqual([guest.sessionTtlMs, guest.maxMessages], [15 * MINUTE, 40])
  const accepted = Date.now()
  assert.ok(lasts((await accept()).expires, 15 * MINUTE, accepted))
  for (let index = 0; index < 40; index++) await send(index)
  assert.deepEqual(await send(40, 409), { error: 'Message limit reached' })
  const status = await v2(id, guest.token)
  assert.deepEqual([status.messages.length, status.sessionTtlMs, status.maxMessages], [40, 15 * MINUTE, 40])
  assert.ok((await seen()).every(event => event.maxMessages === 40))
})

test('two clients that read their limits get the longer link and session and more messages', async () => {
  const { id, starter, join, accept, send, seen, lasts } = await room('ana', { starter: true, guest: true })
  assert.ok(lasts(starter.expires, 30 * MINUTE))
  assert.equal(starter.grant.split('.')[0], String(starter.expires))
  assert.deepEqual([starter.sessionTtlMs, starter.maxMessages], [60 * MINUTE, 100])
  const guest = await join()
  assert.deepEqual([guest.expires, guest.sessionTtlMs, guest.maxMessages], [starter.expires, 60 * MINUTE, 100])
  const accepted = Date.now()
  assert.ok(lasts((await accept()).expires, 60 * MINUTE, accepted))
  for (let index = 0; index < 100; index++) await send(index)
  assert.deepEqual(await send(100, 409), { error: 'Message limit reached' })
  assert.equal((await v2(id, starter.token)).maxMessages, 100)
  const events = await seen()
  assert.deepEqual([events.length, events.at(-1).messages], [103, 100])
  assert.ok(events.every(event => event.maxMessages === 100))
})

test('one older client keeps a room to what its own user was told', async () => {
  // An older guest was told fifteen minutes and 40 messages before agreeing.
  const older = await room('ana', { starter: true })
  assert.equal(older.starter.maxMessages, 100)
  const guest = await older.join()
  assert.deepEqual([guest.sessionTtlMs, guest.maxMessages], [15 * MINUTE, 40])
  const status = await v2(older.id, older.starter.token)
  assert.deepEqual([status.sessionTtlMs, status.maxMessages], [15 * MINUTE, 40])
  const accepted = Date.now()
  assert.ok(older.lasts((await older.accept()).expires, 15 * MINUTE, accepted))
  assert.deepEqual((await older.seen()).map(event => [event.type, event.maxMessages]), [
    ['invite', 100], ['join', 40], ['accept', 40],
  ])

  // An older starter refuses a link of over eleven minutes, stops at 40 and
  // clears local records it takes for finished after half an hour.
  const newer = await room('ana', { guest: true })
  assert.ok(newer.lasts(newer.starter.expires, 10 * MINUTE))
  assert.deepEqual([newer.starter.sessionTtlMs, newer.starter.maxMessages], [15 * MINUTE, 40])
  const joined = await newer.join()
  assert.deepEqual([joined.sessionTtlMs, joined.maxMessages], [15 * MINUTE, 40])
  const later = Date.now()
  assert.ok(newer.lasts((await newer.accept()).expires, 15 * MINUTE, later))
})

test("a host sets a room's limits, and the relay keeps them within its own", async () => {
  const reads = { starter: true, guest: true }
  const tuned = await room('tuned', reads)
  assert.ok(tuned.lasts(tuned.starter.expires, 20 * MINUTE))
  assert.deepEqual([tuned.starter.sessionTtlMs, tuned.starter.maxMessages], [120 * MINUTE, 3])
  await tuned.join()
  const accepted = Date.now()
  assert.ok(tuned.lasts((await tuned.accept()).expires, 120 * MINUTE, accepted))
  for (let index = 0; index < 3; index++) await tuned.send(index)
  await tuned.send(3, 409)

  // Less than older clients assume is theirs as well.
  const brief = await room('brief')
  assert.ok(brief.lasts(brief.starter.expires, 2 * MINUTE))
  assert.deepEqual([(await brief.join()).sessionTtlMs, brief.starter.maxMessages], [5 * MINUTE, 2])

  const most = (await room('greedy', reads)).starter
  assert.ok(most.expires <= Date.now() + 120 * MINUTE && most.expires > Date.now() + 119 * MINUTE)
  assert.deepEqual([most.sessionTtlMs, most.maxMessages], [240 * MINUTE, 200])
  assert.equal(JSON.stringify(most).includes('never kept'), false)
  const least = (await room('meagre', reads)).starter
  assert.ok(least.expires <= Date.now() + MINUTE)
  assert.deepEqual([least.sessionTtlMs, least.maxMessages], [MINUTE, 1])
  // What is not a whole number is no limit at all, and the relay's own stands.
  const usual = await room('odd', reads)
  assert.ok(usual.lasts(usual.starter.expires, 30 * MINUTE))
  assert.deepEqual([usual.starter.sessionTtlMs, usual.starter.maxMessages], [60 * MINUTE, 100])

  // A creation grant's subject is asked about as a signed-in name is.
  const env = { STARTER_CREDENTIAL: relay.credential, PILOT_ORIGIN: relay.origin }
  const granted = await v2('invite', mintCreator(env, 'tuned', Date.now() + MINUTE), { id: key(), limits: true }, 201)
  assert.deepEqual([granted.sessionTtlMs, granted.maxMessages], [120 * MINUTE, 3])
})

test('a host that cannot say what a room may have gets no room', async () => {
  const id = key()
  assert.deepEqual(await v2('invite', 'signed-in-broken', { id }, 503), { error: 'Unavailable' })
  // The ID was not used up.
  await v2('invite', 'signed-in-ana', { id }, 201)
})

test('limits is a flag a client sets, never a number it asks for', async () => {
  for (const limits of [false, 1, 'true', null, { maxMessages: 200 }]) {
    await v2('invite', 'signed-in-ana', { id: key(), limits }, 400)
  }
  await v2('invite', 'signed-in-ana', { id: key(), maxMessages: 200 }, 400)
  const { id, starter } = await room('ana', { starter: true })
  const peer = { name: 'Guest', key: key(), proof: key() }
  for (const limits of [false, 1, { sessionTtlMs: 1 }]) {
    await v2(id + '/join', starter.grant, { ...peer, limits }, 400)
  }
  // None of those took the link's one request.
  assert.equal((await v2(id + '/join', starter.grant, { ...peer, limits: true })).maxMessages, 100)
})

test('a room stored before rooms kept their limits runs as it was made', () => {
  const links = new Map()
  const credential = key()
  let at = 1000
  const registry = createRegistry({ credential, now: () => at, links })
  const id = key()
  const peer = { name: 'Guest', key: key(), proof: key() }
  const starter = 'Bearer ' + registry.transact(null, 'invite', { id, limits: true }, 'Bearer ' + credential).payload.token
  // As an earlier relay left it: the same room with no limits of its own.
  const { limits, ...stored } = links.get(id)
  links.set(id, stored)
  const join = registry.transact(id, 'join', { ...peer, limits: true }).payload
  assert.deepEqual([join.sessionTtlMs, join.maxMessages], [15 * MINUTE, 40])
  at += 500
  const accepted = registry.transact(id, 'accept', { key: peer.key, proof: key() }, starter).payload
  assert.equal(accepted.expires, at + 15 * MINUTE)
  // A room already connected then has no limits at all, and still stops at 40.
  const { limits: kept, ...connected } = links.get(id)
  links.set(id, { ...connected, messages: Array(40).fill({ side: 'guest', box: key() }) })
  assert.equal(registry.transact(id, 'status', undefined, starter).payload.maxMessages, 40)
  assert.equal(registry.transact(id, 'send', { index: 40, box: key() }, starter).status, 409)
})
