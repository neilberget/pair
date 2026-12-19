import assert from 'node:assert/strict'
import { randomBytes } from 'node:crypto'
import { once } from 'node:events'
import { createServer } from 'node:http'
import test from 'node:test'
import { createBroker } from './broker.mjs'

const key = () => randomBytes(32).toString('base64url')

async function fixture(t) {
  const credential = key()
  const id = key()
  const guest = { name: 'Maya', key: key() }
  const guestProof = key()
  const starterProof = key()
  let clock = 1000
  const broker = createBroker({ credential, now: () => clock, ttlMs: 100, sessionMs: 200 })
  const server = createServer(broker).listen(0, '127.0.0.1')
  await once(server, 'listening')
  t.after(() => server.close())
  const base = 'http://127.0.0.1:' + server.address().port + '/api/'

  async function call(action, token, body, status = 200) {
    const path = action === 'invite' ? action : id + (action ? '/' + action : '')
    const headers = { 'content-type': 'application/json' }
    if (token) headers.authorization = 'Bearer ' + token
    const res = await fetch(base + path, {
      method: body === undefined ? 'GET' : 'POST',
      headers, body: JSON.stringify(body),
    })
    assert.equal(res.headers.get('cache-control'), 'no-store')
    assert.equal(res.headers.get('access-control-allow-origin'), null)
    const result = await res.json()
    if (!res.ok) assert.deepEqual(Object.keys(result), ['error'])
    if (!status) return { status: res.status, ...result } // Race, either caller might win.
    assert.equal(res.status, status, action || 'status')
    return result
  }
  const invite = (identity = id, status = 201) => call('invite', credential, { id: identity }, status)
  const join = (status = 200) => call('join', null, { ...guest, proof: guestProof }, status)
  const accept = (token, status = 200) => call('accept', token, { key: guest.key, proof: starterProof }, status)
  return { base, call, credential, id, guest, guestProof, starterProof, invite, join, accept,
    inspect: () => broker.inspect(id), advance: ms => { clock += ms; } }
}

test('only the issuer can create a link, and preview is read-only', async t => {
  const { call, id, credential, invite, inspect } = await fixture(t)
  await call('invite', null, { id }, 401)
  await call('invite', key(), { id }, 401)
  assert.equal(inspect(), null)
  const { token } = await invite()
  await invite(id, 409)
  for (let i = 0; i < 3; ++i) assert.deepEqual(inspect(), { phase: 'open', expires: 1100 })
  await call('', null, undefined, 401)
  await call('', credential, undefined, 401)
  await call('invite', token, { id: key() }, 401)
  assert.deepEqual(await call('', token), {
    phase: 'open', expires: 1100, guest: null, guestProof: null, starterProof: null, messages: [], read: {},
    sessionTtlMs: 200, maxMessages: 40,
  })
})

test('one guest claims a link and only the starter can accept that exact guest', async t => {
  const { call, guest, guestProof, starterProof, invite, join, accept, inspect, advance } = await fixture(t)
  const { token } = await invite()
  const attempts = await Promise.all([join(null), join(null)])
  assert.deepEqual(attempts.map(a => a.status).sort(), [200, 409])
  const claimed = attempts.find(a => a.status === 200)
  assert.equal(inspect(), null)
  assert.deepEqual(await call('', token), {
    phase: 'pending', expires: 1100, guest, guestProof, starterProof: null, messages: [], read: {},
    sessionTtlMs: 200, maxMessages: 40,
  })
  await accept(claimed.token, 403)
  await call('accept', token, { key: guest.key }, 400)
  await call('accept', token, { key: guest.key, proof: 'x' }, 400)
  await call('accept', token, { key: key(), proof: starterProof }, 409)
  for (const side of [token, claimed.token]) {
    await call('send', side, { index: 0, box: key() }, 409)
  }
  advance(50)
  assert.deepEqual(await accept(token), { phase: 'connected', expires: 1250 })
  await accept(token, 409)
  await join(409)
  assert.deepEqual(await call('', claimed.token), {
    phase: 'connected', expires: 1250, guest, guestProof, starterProof, messages: [], read: {},
    sessionTtlMs: 200, maxMessages: 40,
  })
})

test('simultaneous submissions cannot overwrite messages or exceed the joint budget', async t => {
  const { call, invite, join, accept } = await fixture(t)
  const { token } = await invite()
  const { token: guest } = await join()
  await accept(token)
  const send = (side, index, status) => call('send', side, { index, box: key() }, status)
  await send(key(), 0, 401)
  await send(token, 1, 409)
  for (const box of ['a'.repeat(31), 'a'.repeat(6001), 'x'.repeat(43)]) {
    await call('send', token, { index: 0, box }, 400)
  }
  const box = key()
  assert.deepEqual(await call('send', token, { index: 0, box }), { index: 0 })
  await send(guest, 0, 409)
  for (let i = 1; i < 39; i++) await send(i % 2 ? guest : token, i)
  const race = await Promise.all([send(guest, 39, null), send(token, 39, null)])
  assert.deepEqual(race.map(a => a.status).sort(), [200, 409])
  await send(token, 40, 409)
  const { messages } = await call('', guest)
  assert.equal(messages.length, 40)
  assert.deepEqual(messages[0], { side: 'starter', box })
  assert.equal(messages[1].side, 'guest')
  assert.deepEqual((await call('', token)).messages, messages)
})

test('expiry applies when open, pending and connected without renewal by reads or claims', async t => {
  for (const phase of ['open', 'pending', 'connected']) {
    const { call, id, invite, join, accept, inspect, advance } = await fixture(t)
    const { token } = await invite()
    advance(99)
    if (phase !== 'open') await join()
    if (phase === 'connected') {
      await accept(token)
      advance(199)
    }
    assert.equal((await call('', token)).phase, phase)
    advance(1)
    assert.equal(inspect(), null)
    await call('', token, undefined, 404)
    await join(404)
    await invite(id, 409)
  }
})

test('either side can close, invalidating both tokens and the URL', async t => {
  for (const starter of [true, false]) {
    const { call, id, invite, join, accept, inspect } = await fixture(t)
    const { token } = await invite()
    const { token: guest } = await join()
    if (!starter) await accept(token)
    assert.deepEqual(await call('end', starter ? token : guest, {}), { phase: 'ended' })
    assert.equal(inspect(), null)
    for (const side of [token, guest]) await call('', side, undefined, 404)
    await join(404)
    await invite(id, 409)
  }
})

test('bound the room table and release retired slots after the reuse guard', async t => {
  const { invite, inspect, advance } = await fixture(t)
  for (let i = 0; i < 128; i++) await invite(key())
  await invite(key(), 503)
  advance(100)
  inspect()
  await invite(key(), 503)
  advance(300)
  await invite()
})

test('reject malformed or oversized requests before consuming an invitation', async t => {
  const { base, call, id, invite, guest, join } = await fixture(t)
  await invite()
  for (const [body, contentType, status] of [
    ['{}', 'text/plain', 415], ['{', 'application/json', 400],
    [new Uint8Array([0xff]), 'application/json', 400],
    ['a'.repeat(8193), 'application/json', 413],
  ]) {
    const response = await fetch(base + id + '/join', {
      method: 'POST', headers: { 'content-type': contentType }, body,
    })
    assert.equal(response.status, status)
    assert.deepEqual(Object.keys(await response.json()), ['error'])
  }
  const claim = { ...guest, proof: key() }
  for (const body of [null, [], guest, { ...claim, proof: 'x' }, { ...claim, extra: 'value' },
    { ...claim, key: id }, { ...claim, name: 'Eve\r\n' }, { ...claim, key: 'x'.repeat(43) }]) {
    await call('join', null, body, 400)
  }
  await call('join', key(), claim, 401)
  await join()
})
