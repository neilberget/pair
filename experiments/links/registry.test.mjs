import assert from 'node:assert/strict'
import { randomBytes } from 'node:crypto'
import { once } from 'node:events'
import { readFileSync } from 'node:fs'
import { createServer, request } from 'node:http'
import test from 'node:test'
import { createBroker } from './broker.mjs'
import { createRegistry, key } from '../../gateway/registry.mjs'

const fresh = () => randomBytes(32).toString('base64url')
const bearer = token => 'Bearer ' + token

function fixture(options = {}) {
  const credential = fresh()
  const id = fresh()
  const guest = { name: 'Maya', key: fresh() }
  const proof = fresh()
  const clock = { at: 1000 }
  const links = options.links ?? new Map()
  const make = store => createRegistry({
    credential, now: () => clock.at, ttlMs: 100, sessionMs: 200, links: store,
  })
  const registry = make(links)
  const invite = (identity = id) => registry.transact(null, 'invite', { id: identity }, bearer(credential))
  const join = () => registry.transact(id, 'join', { ...guest, proof })
  return { credential, id, guest, proof, clock, links, make, registry, invite, join }
}

test('the registry imports only what a Worker also has', () => {
  const source = readFileSync(new URL('../../gateway/registry.mjs', import.meta.url), 'utf8')
  const imports = [...source.matchAll(/\bfrom\s+'([^']+)'|\bimport\s*\(\s*([^)]*)\)|\brequire\s*\(/g)]
  assert.deepEqual(imports.map(found => found[1]).sort(), ['node:buffer', 'node:crypto'])
})

test('key accepts only canonical 32-byte base64url text', () => {
  const good = fresh()
  assert.equal(key(good), true)
  for (const bad of [undefined, null, 7, [good], '', good.slice(1), good + 'A', 'x'.repeat(43),
    good.slice(0, 42) + '=', good.slice(0, 42) + '+']) {
    assert.equal(key(bad), false)
  }
})

test('a whole exchange returns a status and a payload, with no transport', () => {
  const { id, guest, proof, registry, invite, join } = fixture()
  const opened = invite()
  assert.equal(opened.status, 201)
  assert.deepEqual(Object.keys(opened.payload), ['token', 'phase', 'expires', 'sessionTtlMs', 'maxMessages'])
  const starter = bearer(opened.payload.token)
  assert.deepEqual(registry.inspect(id), { phase: 'open', expires: 1100 })
  assert.deepEqual(registry.findOpen('code', found => found === id ? 'code' : ''), { id, expires: 1100 })
  assert.equal(registry.findOpen('other', () => 'code'), null)

  const claimed = join()
  assert.equal(claimed.status, 200)
  const visitor = bearer(claimed.payload.token)
  assert.equal(registry.inspect(id), null)
  assert.equal(registry.findOpen('code', () => 'code'), null)
  assert.deepEqual(registry.transact(id, 'accept', { key: guest.key, proof }, visitor),
    { status: 403, payload: { error: 'Only the starter can accept' } })
  assert.deepEqual(registry.transact(id, 'accept', { key: guest.key, proof }, starter),
    { status: 200, payload: { phase: 'connected', expires: 1200 } })

  const box = fresh()
  assert.deepEqual(registry.transact(id, 'send', { index: 0, box }, visitor), { status: 200, payload: { index: 0 } })
  assert.equal(registry.transact(id, 'send', { index: 0, box }, starter).status, 409)
  assert.deepEqual(registry.transact(id, 'status', undefined, starter), { status: 200, payload: {
    phase: 'connected', expires: 1200, guest, guestProof: proof, starterProof: proof,
    messages: [{ side: 'guest', box }], read: {}, sessionTtlMs: 200, maxMessages: 40,
  } })
  // A side says how far its agent has been shown the conversation. The tag
  // is opaque here, and the mark never moves back or past what is stored.
  const [first, later] = [fresh(), fresh()]
  const read = (count, tag, who) => registry.transact(id, 'read', { count, proof: tag }, who)
  for (const count of [0, -1, 1.5, '1', null]) assert.equal(read(count, first, starter).status, 400)
  assert.equal(read(1, 'short', starter).status, 400)
  assert.equal(registry.transact(id, 'read', { count: 1 }, starter).status, 400)
  assert.equal(read(2, first, starter).status, 409)
  assert.equal(read(1, first, 'Bearer other').status, 401)
  assert.deepEqual(read(1, first, starter), { status: 200, payload: { count: 1 } })
  assert.deepEqual(read(1, later, starter), { status: 200, payload: { count: 1 } })
  assert.deepEqual(registry.transact(id, 'send', { index: 1, box }, starter), { status: 200, payload: { index: 1 } })
  assert.deepEqual(read(2, later, visitor), { status: 200, payload: { count: 2 } })
  assert.deepEqual(read(1, first, visitor), { status: 200, payload: { count: 2 } })
  assert.deepEqual(registry.transact(id, 'status', undefined, visitor).payload.read,
    { starter: { count: 1, proof: first }, guest: { count: 2, proof: later } })
  assert.deepEqual(registry.transact(id, 'end', {}, visitor), { status: 200, payload: { phase: 'ended' } })
  assert.equal(registry.transact(id, 'status', undefined, starter).status, 404)
})

test('authorization is the whole header, absent only when undefined or null', () => {
  const { credential, id, guest, proof, registry, invite } = fixture()
  for (const header of [undefined, null, '', credential, bearer(credential) + ' ', 'bearer ' + credential,
    bearer(credential) + ', ' + bearer(credential), 7, [bearer(credential)]]) {
    assert.deepEqual(registry.transact(null, 'invite', { id }, header),
      { status: 401, payload: { error: 'Invalid credential' } })
  }
  const { token } = invite().payload
  for (const header of [undefined, null, '', token, bearer(credential), 7, [bearer(token)]]) {
    assert.equal(registry.transact(id, 'status', undefined, header).status, 401)
  }
  const claim = { ...guest, proof }
  for (const header of ['', bearer(token), bearer(fresh()), 7]) {
    assert.equal(registry.transact(id, 'join', claim, header).status, 401)
  }
  assert.equal(registry.inspect(id).phase, 'open')
  assert.equal(registry.transact(id, 'join', claim, null).status, 200)
})

test('anything that is not a known action on a known link is refused', () => {
  const { id, registry, invite } = fixture()
  const starter = bearer(invite().payload.token)
  for (const action of [undefined, null, '', 'status ', 'Send', 'delete', 'constructor']) {
    assert.deepEqual(registry.transact(id, action, { index: 0, box: fresh() }, starter),
      { status: 404, payload: { error: 'Unknown endpoint' } })
  }
  for (const missing of [null, undefined, fresh(), 'constructor', {}]) {
    assert.deepEqual(registry.transact(missing, 'status', undefined, starter),
      { status: 404, payload: { error: 'Invitation unavailable' } })
  }
  assert.throws(() => createRegistry({ credential: ' ' }), /Missing starter credential/)
})

test('stored links are plain JSON and keep working after a round trip', () => {
  const first = fixture()
  const { id, guest, proof, clock } = first
  const starter = bearer(first.invite().payload.token)
  const visitor = bearer(first.join().payload.token)
  const other = fresh()
  first.invite(other)
  first.registry.transact(other, 'end', {}, bearer(first.registry.transact(other, 'join', { ...guest, proof }).payload.token))

  const text = JSON.stringify([...first.links])
  assert.deepEqual(JSON.parse(text), [...first.links])
  const stored = first.links.get(id)
  assert.match(stored.starter, /^[0-9a-f]{64}$/)
  assert.match(stored.guestAuth, /^[0-9a-f]{64}$/)
  assert.notEqual(stored.starter, stored.guestAuth)
  for (const secret of [starter, visitor, first.credential]) assert.equal(text.includes(secret.slice(-43)), false)
  assert.deepEqual(first.links.get(other), { phase: 'ended', expires: 1300 })

  const restored = new Map(JSON.parse(text))
  const second = first.make(restored)
  assert.equal(second.transact(id, 'status', undefined, visitor).payload.phase, 'pending')
  assert.equal(second.transact(id, 'accept', { key: guest.key, proof }, visitor).status, 403)
  assert.equal(second.transact(id, 'accept', { key: guest.key, proof }, starter).status, 200)
  assert.equal(second.transact(id, 'send', { index: 0, box: fresh() }, visitor).status, 200)
  assert.equal(second.transact(null, 'invite', { id: other }, bearer(first.credential)).status, 409)
  assert.equal(first.links.get(id).phase, 'pending') // The first store was not touched.

  // A damaged record denies, and never throws.
  restored.set(id, { ...restored.get(id), starter: 'abc', guestAuth: 7 })
  for (const side of [starter, visitor]) assert.equal(second.transact(id, 'status', undefined, side).status, 401)
  restored.set(id, { phase: 'connected' })
  assert.equal(second.transact(id, 'status', undefined, starter).status, 404)
  assert.deepEqual(restored.get(id), { phase: 'ended', expires: clock.at + 300 })
})

test('sweep retires and then forgets links with no request, and says when to run next', () => {
  const { id, clock, links, registry, invite, join } = fixture()
  assert.equal(registry.sweep(), null)
  invite()
  join()
  const later = fresh()
  clock.at += 40
  invite(later)
  assert.equal(registry.sweep(), 1100)
  assert.equal(links.get(id).phase, 'pending')

  clock.at = 1100
  assert.equal(registry.sweep(), 1140)
  assert.deepEqual(links.get(id), { phase: 'ended', expires: 1400 })
  assert.equal(links.get(later).phase, 'open')

  clock.at = 1140
  assert.equal(registry.sweep(), 1400)
  assert.deepEqual(links.get(later), { phase: 'ended', expires: 1440 })
  clock.at = 1399
  assert.equal(registry.sweep(), 1400)
  assert.equal(links.size, 2)
  clock.at = 1400
  assert.equal(registry.sweep(), 1440)
  assert.deepEqual([...links.keys()], [later])
  clock.at = 1440
  assert.equal(registry.sweep(), null)
  assert.equal(links.size, 0)
  assert.equal(invite().status, 201)
})

test('the operator can close a link in any phase, once, and its ID stays retired', () => {
  const { id, clock, links, registry, invite, join } = fixture()
  assert.equal(registry.close(id), false)
  const { token } = invite().payload
  join()
  clock.at += 10
  assert.equal(registry.close(id), true)
  assert.deepEqual(links.get(id), { phase: 'ended', expires: clock.at + 300 })
  assert.equal(registry.transact(id, 'status', undefined, bearer(token)).status, 404)
  assert.equal(invite().status, 409)
  assert.equal(registry.close(id), false)
  assert.equal(registry.close(fresh()), false)
  // A link past its time is retired by the clock, not by this.
  const late = fresh()
  invite(late)
  clock.at += 100
  assert.equal(registry.close(late), false)
  assert.equal(links.get(late).phase, 'ended')
})

test('every change reaches a store that records writes and hands out copies', () => {
  const data = new Map()
  const writes = []
  const copy = value => structuredClone(value)
  const links = {
    get: id => copy(data.get(id)),
    has: id => data.has(id),
    set(id, link) {
      writes.push(link.phase)
      data.set(id, copy(link))
    },
    delete(id) {
      writes.push('deleted')
      return data.delete(id)
    },
    get size() { return data.size },
    * [Symbol.iterator]() {
      for (const [id, link] of data) yield [id, copy(link)]
    },
  }
  const { id, guest, proof, clock, registry, invite, join } = fixture({ links })
  const starter = bearer(invite().payload.token)
  const visitor = bearer(join().payload.token)
  registry.transact(id, 'accept', { key: guest.key, proof }, starter)
  registry.transact(id, 'send', { index: 0, box: fresh() }, starter)
  registry.transact(id, 'send', { index: 1, box: fresh() }, visitor)
  assert.deepEqual(writes, ['open', 'pending', 'connected', 'connected', 'connected'])
  assert.equal(registry.transact(id, 'status', undefined, visitor).payload.messages.length, 2)

  // Requests that change nothing write nothing.
  registry.transact(id, 'send', { index: 5, box: fresh() }, starter)
  registry.transact(id, 'status', undefined, bearer(fresh()))
  registry.inspect(id)
  registry.findOpen('code', () => 'code')
  registry.sweep()
  assert.equal(writes.length, 5)

  clock.at += 200
  registry.sweep()
  clock.at += 300
  registry.sweep()
  assert.deepEqual(writes.slice(5), ['ended', 'deleted'])
  assert.equal(data.size, 0)
})

test('the loopback broker counts a repeated Authorization header as present and invalid', async t => {
  const credential = fresh()
  const id = fresh()
  const server = createServer(createBroker({ credential })).listen(0, '127.0.0.1')
  await once(server, 'listening')
  t.after(() => server.close())

  async function call(path, authorization, body) {
    const headers = { 'content-type': 'application/json' }
    if (authorization !== undefined) headers.authorization = authorization
    const req = request({
      host: '127.0.0.1', port: server.address().port, path: '/api/' + path,
      method: body === undefined ? 'GET' : 'POST', headers, agent: false,
    })
    req.end(body === undefined ? undefined : JSON.stringify(body))
    const [res] = await once(req, 'response')
    assert.equal(res.headers['cache-control'], 'no-store')
    assert.equal(res.headers['x-content-type-options'], 'nosniff')
    let text = ''
    for await (const chunk of res.setEncoding('utf8')) text += chunk
    return { status: res.statusCode, ...JSON.parse(text) }
  }

  const owner = bearer(credential)
  assert.equal((await call('invite', [owner, owner], { id })).status, 401)
  const { status, token } = await call('invite', owner, { id })
  assert.equal(status, 201)
  const starter = bearer(token)
  assert.equal((await call(id, [starter, starter])).status, 401)
  assert.equal((await call(id, starter)).phase, 'open')
  const claim = { name: 'Maya', key: fresh(), proof: fresh() }
  for (const header of ['', [starter, starter], ['', '']]) {
    assert.equal((await call(id + '/join', header, claim)).status, 401)
  }
  assert.equal((await call(id + '/join', undefined, claim)).status, 200)
  assert.equal((await call(id, starter)).phase, 'pending')
})
