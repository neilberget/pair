import assert from 'node:assert/strict'
import test from 'node:test'
import { setTimeout as delay } from 'node:timers/promises'
import { randomBytes } from 'node:crypto'
import { fixture } from './fixture.mjs'
import { mintCreator } from './grants.mjs'

test('the idle alarm retires the room, rearms, then removes the replay guard', async t => {
  const { mf, origin, credential, close } = await fixture({}, { entry: new URL('./expiry.fixture.mjs', import.meta.url) })
  t.after(close)
  const id = randomBytes(32).toString('base64url')
  const env = { STARTER_CREDENTIAL: credential, PILOT_ORIGIN: origin }
  const created = await mf.dispatchFetch(origin + '/v2/invite', {
    method: 'POST',
    headers: { Authorization: 'Bearer ' + mintCreator(env, 'test-starter', Date.now() + 60000), 'Content-Type': 'application/json' },
    body: JSON.stringify({ id }),
  })
  assert.equal(created.status, 201)
  const { expires } = await created.json()
  const probe = async (method = 'GET') =>
    (await mf.dispatchFetch(origin + '/probe/v2:' + id, { method })).json()
  // Probe reads raw state without performing a normal request's expiry check.
  async function expire(phase) {
    await probe('POST')
    const deadline = Date.now() + 5000
    while (Date.now() < deadline) {
      const snapshot = await probe()
      if (snapshot.phase !== phase) return snapshot
      await delay(40)
    }
    assert.fail('Background alarm did not clear ' + phase)
  }
  assert.equal((await probe()).alarm, expires)
  const retired = await expire('open')
  assert.equal(retired.phase, 'ended')
  assert.deepEqual(retired.fields, ['expires', 'phase'])
  assert.equal(retired.alarm, retired.expires)
  const empty = await expire('ended')
  assert.deepEqual(empty, { fields: [], alarm: null })
})
