import assert from 'node:assert/strict'
import test from 'node:test'
import { channel, freshKey, inviteCode, parseLink } from '../links/client.mjs'
import { smoke } from './smoke.mjs'
import { fixture } from './fixture.mjs'

test('a synthetic encrypted request and reply through workerd', async t => {
  const pilot = await fixture()
  t.after(pilot.close)
  await smoke({
    ...pilot,
    request(url, init) {
      assert.equal(new URL(url).origin, pilot.origin)
      assert.equal(init.redirect, 'error')
      for (const secret of [pilot.access, pilot.credential]) assert.ok(!url.includes(secret))
      assert.ok(!init.body?.includes('four minutes'))
      return pilot.mf.dispatchFetch(url, init)
    },
  })
})

test('the operator must supply a matching origin and the loopback CLI stays local', () => {
  const a = freshKey(), b = freshKey()
  const guest = { name: 'Guest', key: b.x }
  const origin = 'https://pair.example'
  const url = origin + '/join/' + inviteCode(a.x)
  const make = (link, pin) => channel(link, 'starter', a, guest, a.x, pin)
  assert.throws(() => parseLink(url))
  assert.throws(() => make(url))
  assert.throws(() => make(url, 'https://other.example'))
  assert.throws(() => make(url + '?extra', origin))
  assert.throws(() => make(url.replace('https:', 'http:'), 'http://pair.example'))
  const target = 'https://other.example'
  const other = channel(url.replace(origin, target), 'guest', b, guest, a.x, target)
  const starter = make(url, origin)
  assert.throws(() => other.verify('starter', starter.prove()))
  assert.throws(() => other.open({ side: 'starter', box: starter.seal(0, 'test') }, 0))
})
