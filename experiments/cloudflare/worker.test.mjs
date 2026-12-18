import assert from 'node:assert/strict'
import { randomBytes } from 'node:crypto'
import { mkdtemp, rm } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import test from 'node:test'
import { inviteCode } from '../links/client.mjs'
import { fixture } from './fixture.mjs'

const key = () => randomBytes(32).toString('base64url')
const candidate = name => ({ name, key: key(), proof: key() })

// Exercise the entire HTTP boundary, including the Worker to object hop.
// Only Miniflare receives these requests, even when testing a different host.
async function pilot(t, bindings, options) {
  const { mf, origin, access, credential, close } = await fixture(bindings, options)
  if (t) t.after(close)
  const request = (path, init = {}, host = origin) =>
    mf.dispatchFetch(host + path, { ...init, redirect: 'manual' })
  const headers = { 'X-Pair-Pilot': access, 'Content-Type': 'application/json' }

  async function api(path, token, body) {
    const res = await request('/api/' + path, {
      method: body === undefined ? 'GET' : 'POST',
      headers: token ? { ...headers, Authorization: 'Bearer ' + token } : headers,
      body: JSON.stringify(body),
    })
    assert.match(res.headers.get('cache-control') ?? '', /no-store/)
    assert.equal(res.headers.get('access-control-allow-origin'), null)
    return res
  }
  const invite = id => api('invite', credential, { id })
  return { request, headers, credential, access, api, invite, close }
}

async function ok(response) {
  const res = await response
  assert.ok(res.ok, 'Expected success, received ' + res.status)
  return res.json()
}

async function refused(response) {
  const res = await response
  assert.ok(res.status >= 400 && res.status < 500, 'Expected client error, received ' + res.status)
  assert.equal(res.headers.get('access-control-allow-origin'), null)
  await res.text()
}

test('incomplete or malformed pilot configuration cannot issue a link', async () => {
  const reused = key()
  for (const bindings of [
    { PILOT_ACCESS: 'short' }, { STARTER_CREDENTIAL: '' }, { CLIENT_DIGEST: 'broken' },
    { PILOT_ACCESS: reused, STARTER_CREDENTIAL: reused },
  ]) {
    const { invite, close } = await pilot(null, bindings)
    try {
      const res = await invite(key())
      assert.equal(res.status, 503)
      await res.text()
    } finally {
      await close()
    }
  }
})

test('pilot access, creation rights and participant tokens are separate', async t => {
  const { api, request, credential, access, invite } = await pilot(t)
  const id = key()
  const code = inviteCode(id)
  const headers = { Authorization: 'Bearer ' + credential, 'Content-Type': 'application/json' }
  for (const extra of [
    {}, { 'X-Pair-Pilot': key() }, { 'X-Pair-Pilot': credential }, { 'X-Pair-Pilot': access + ', ' + access },
  ]) {
    await refused(request('/api/invite', {
      method: 'POST', headers: { ...headers, ...extra }, body: JSON.stringify({ id }),
    }))
  }
  for (const token of [undefined, key(), access]) await refused(api('invite', token, { id }))
  const { token } = await ok(invite(id))
  await refused(api('invite', token, { id: key() }))
  await refused(request('/api/lookup/' + code))
  await refused(request('/api/' + id, { headers: { Authorization: 'Bearer ' + token } }))
  await refused(request('/api/' + id + '/join', {
    method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify(candidate('Guest')),
  }))
  for (const wrong of [undefined, credential, access, key()]) await refused(api(id, wrong))
  assert.equal((await ok(api(id, token))).phase, 'open')
})

test('public previews are identical before creation, while open, pending and after close', async t => {
  const { api, request, invite, access, credential } = await pilot(t)
  const id = key()
  const code = inviteCode(id)
  const path = '/join/' + code
  async function preview(url) {
    const res = await request(url)
    assert.equal(res.status, 200)
    assert.match(res.headers.get('cache-control') ?? '', /no-store/)
    assert.equal(res.headers.get('referrer-policy'), 'no-referrer')
    return res.text()
  }
  const text = await preview(path)
  assert.ok(text.length > 0)
  assert.equal(await preview('/join/' + key()), text)
  const { token, expires } = await ok(invite(id))
  for (const value of [id, code, access, credential, token, String(expires)]) {
    assert.equal(text.includes(value), false)
  }
  assert.equal(await preview(path), text)
  const head = await request(path, { method: 'HEAD' })
  assert.equal(head.status, 200)
  assert.equal(await head.text(), '')
  await refused(request(path, { method: 'POST' }))
  await refused(request(path + '?lookup=1'))
  await refused(request('/join/' + 'x'.repeat(43))) // Non-canonical base64url.
  await refused(request('/client.mjs'))
  await refused(api('lookup/' + inviteCode(id, '0'.repeat(64))))
  assert.deepEqual(await ok(api('lookup/' + code)), { id, expires })
  assert.deepEqual(await ok(api('lookup/' + code)), { id, expires })
  await ok(api(id + '/join', null, candidate('Sam')))
  await refused(api('lookup/' + code))
  assert.equal(await preview(path), text)
  await ok(api(id + '/end', token, {}))
  await refused(api('lookup/' + code))
  assert.equal(await preview(path), text)
})

test('reject foreign origins, browser requests and invalid bodies before consuming the slot', async t => {
  const { request, headers, invite, api } = await pilot(t)
  const id = key()
  await ok(invite(id))
  const path = '/api/' + id + '/join'
  const guest = candidate('Guest')
  const body = JSON.stringify(guest)
  const init = { method: 'POST', headers, body }
  await refused(request(path, init, 'https://other.example'))
  await refused(request(path, init, 'http://pair.example'))
  for (const extra of [
    { Origin: 'https://other.example' }, { Origin: 'https://pair.example' }, { 'Sec-Fetch-Site': 'cross-site' },
    { 'Content-Type': 'text/plain' }, { Authorization: 'Bearer ' + key() },
  ]) await refused(request(path, { ...init, headers: { ...headers, ...extra } }))
  for (const method of ['GET', 'OPTIONS', 'DELETE']) await refused(request(path, { method, headers }))
  for (const bad of [
    '{', new Uint8Array([0xff]), JSON.stringify({ ...guest, extra: true }),
    body.padEnd(8193), // Valid JSON apart from its byte length.
  ]) await refused(request(path, { ...init, body: bad }))
  assert.equal((await ok(api(id + '/join', null, guest))).phase, 'pending')
})

test('exactly one competing join wins and only the starter can accept the winner', async t => {
  const { api, invite } = await pilot(t)
  const id = key()
  const { token } = await ok(invite(id))
  const guests = [candidate('First'), candidate('Second')]
  const attempts = await Promise.all(guests.map(g => api(id + '/join', null, g)))
  assert.equal(attempts.filter(r => r.ok).length, 1)
  const winner = attempts.findIndex(r => r.ok)
  const { token: guest } = await ok(attempts[winner])
  await refused(attempts[1 - winner])
  const { name, key: accepted, proof } = guests[winner]
  const pending = await ok(api(id, token))
  assert.deepEqual(pending.guest, { name, key: accepted })
  assert.equal(pending.guestProof, proof)
  const decision = { key: accepted, proof: key() }
  await refused(api(id + '/accept', guest, decision))
  await refused(api(id + '/accept', token, { ...decision, key: guests[1 - winner].key }))
  for (const side of [token, guest]) await refused(api(id + '/send', side, { index: 0, box: key() }))
  assert.equal((await ok(api(id + '/accept', token, decision))).phase, 'connected')
  await refused(api(id + '/accept', token, decision))
  await refused(api(id + '/join', null, guests[winner]))
  assert.equal((await ok(api(id, guest))).starterProof, decision.proof)
})

test('a full-sized log survives storage and the final message index can be claimed only once', async t => {
  const { invite, api } = await pilot(t)
  const id = key()
  const { token } = await ok(invite(id))
  const peer = candidate('Guest')
  const { token: guest } = await ok(api(id + '/join', null, peer))
  await ok(api(id + '/accept', token, { key: peer.key, proof: key() }))
  const boxes = Array.from({ length: 41 }, () => randomBytes(4500).toString('base64url'))
  const send = (side, index, box) => api(id + '/send', side, { index, box })
  for (let i = 0; i < 39; i++) await ok(send(token, i, boxes[i]))
  const attempts = await Promise.all([send(token, 39, boxes[39]), send(guest, 39, boxes[40])])
  assert.equal(attempts.filter(r => r.ok).length, 1)
  const winner = attempts.findIndex(r => r.ok)
  await ok(attempts[winner])
  await refused(attempts[1 - winner])
  await refused(send(token, 40, key()))
  const { messages } = await ok(api(id, guest))
  assert.equal(messages.length, 40)
  assert.deepEqual(messages.slice(0, 39).map(m => m.box), boxes.slice(0, 39))
  assert.deepEqual(messages[39], { box: boxes[39 + winner], side: winner ? 'guest' : 'starter' })
})

test('restarting preserves pending claims, independent rooms and retirement', async () => {
  const persist = await mkdtemp(join(tmpdir(), 'pair-worker-'))
  const bindings = { STARTER_CREDENTIAL: key(), PILOT_ACCESS: key() }
  const id = key()
  const other = key()
  const peer = candidate('Guest')
  const restart = () => pilot(null, bindings, { persist })
  let p
  try {
    p = await restart()
    const { token } = await ok(p.invite(id))
    const { token: second } = await ok(p.invite(other))
    const { token: guest } = await ok(p.api(id + '/join', null, peer))
    await p.close()
    p = await restart()
    await refused(p.api(id + '/join', null, candidate('Late')))
    await refused(p.api(id, second))
    await refused(p.api(other + '/end', guest, {}))
    assert.equal((await ok(p.api(id, token))).guestProof, peer.proof)
    await ok(p.api(id + '/end', guest, {}))
    await p.close()
    p = await restart()
    for (const side of [guest, token]) await refused(p.api(id, side))
    await refused(p.invite(id))
    await refused(p.api(id + '/join', null, peer))
    assert.equal((await ok(p.api(other, second))).phase, 'open')
  } finally {
    await p?.close()
    await rm(persist, { recursive: true, force: true })
  }
})
