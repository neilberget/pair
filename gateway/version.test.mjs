import assert from 'node:assert/strict'
import { randomBytes } from 'node:crypto'
import test from 'node:test'
import { fixture } from './fixture.mjs'
import { mintCreator } from './grants.mjs'
import { compareVersions, meetsVersion, parseVersion, requireVersion } from './version.mjs'

const key = () => randomBytes(32).toString('base64url')

function v2Fetch(relay, path, bearer, body, headers = {}) {
  return relay.mf.dispatchFetch(relay.origin + '/v2/' + path, {
    method: body ? 'POST' : 'GET',
    body: body && JSON.stringify(body),
    headers: {
      ...(bearer && { Authorization: 'Bearer ' + bearer }),
      ...(body && { 'Content-Type': 'application/json' }),
      ...headers,
    },
  })
}

test('parseVersion accepts strict ASCII SemVer and rejects malformed strings', () => {
  assert.deepEqual(parseVersion('0.0.0'), { major: 0, minor: 0, patch: 0, prerelease: [] })
  assert.deepEqual(parseVersion('0.8.0'), { major: 0, minor: 8, patch: 0, prerelease: [] })
  assert.deepEqual(parseVersion('10.20.30'), { major: 10, minor: 20, patch: 30, prerelease: [] })
  assert.deepEqual(parseVersion('0.6.0-pilot.5'), { major: 0, minor: 6, patch: 0, prerelease: ['pilot', 5] })
  assert.deepEqual(parseVersion('0.6.0-0'), { major: 0, minor: 6, patch: 0, prerelease: [0] })
  assert.deepEqual(parseVersion('1.0.0-0a.rc-1'), { major: 1, minor: 0, patch: 0, prerelease: ['0a', 'rc-1'] })

  for (const bad of [
    '', null, undefined, 123, {}, 'v0.8.0', '0.8', '0.8.0.0',
    '01.0.0', '0.01.0', '0.0.01', '0.8.0-', '0.8.0-.', '0.8.0-a..b', '0.8.0-a.', '0.8.0-.a',
    '0.8.0-01', '0.8.0-pilot.01', '0.8.0-00', '0.8.0+build.1', ' 0.8.0', '0.8.0 ', '0.8.0\n',
    '0.8.0-a_b', '0.8.0-é', '99999999999999999.0.0', '0.8.0-' + 'a'.repeat(60),
  ]) {
    assert.equal(parseVersion(bad), null, String(bad))
  }
})

test('compareVersions and meetsVersion follow SemVer 2.0.0 precedence', () => {
  const ordered = [
    '0.6.0-0',
    '0.6.0-1',
    '0.6.0-10',
    '0.6.0-alpha',
    '0.6.0-pilot.5',
    '0.6.0-pilot.6',
    '0.6.0-pilot.10',
    '0.6.0',
    '0.7.0',
    '0.10.0',
    '1.0.0-alpha',
    '1.0.0-alpha.1',
    '1.0.0-alpha.beta',
    '1.0.0-beta',
    '1.0.0-beta.2',
    '1.0.0-beta.11',
    '1.0.0-rc.1',
    '1.0.0',
    '2.0.0',
  ]
  for (let i = 0; i < ordered.length; i++) {
    assert.equal(compareVersions(ordered[i], ordered[i]), 0)
    assert.equal(meetsVersion(ordered[i], ordered[i]), true)
    for (let j = i + 1; j < ordered.length; j++) {
      assert.equal(compareVersions(ordered[i], ordered[j]), -1, `${ordered[i]} < ${ordered[j]}`)
      assert.equal(compareVersions(ordered[j], ordered[i]), 1, `${ordered[j]} > ${ordered[i]}`)
      assert.equal(meetsVersion(ordered[i], ordered[j]), false)
      assert.equal(meetsVersion(ordered[j], ordered[i]), true)
    }
  }
  assert.throws(() => compareVersions('bad', '0.8.0'), TypeError)
  assert.throws(() => compareVersions('0.8.0', 'bad'), TypeError)
  assert.throws(() => meetsVersion('0.8.0', 'bad'), TypeError)
  assert.equal(meetsVersion(null, '0.8.0'), false)
  assert.equal(meetsVersion('v0.8.0', '0.8.0'), false)
})

test('requireVersion handles unset, valid, old, malformed client and malformed config', async () => {
  const req = version => new Request('https://pair.example/codes/BCDFGHJK', {
    headers: version !== undefined ? { 'Pair-Version': version } : {},
  })
  assert.equal(requireVersion(req(), undefined), null)
  assert.equal(requireVersion(req(), null), null)
  assert.equal(requireVersion(req(), ''), null)

  for (const bad of ['v0.8.0', '0.8', ' ', '0.8.0+meta', 123]) {
    const res = requireVersion(req('0.8.0'), bad)
    assert.equal(res.status, 503)
    assert.deepEqual(await res.json(), { error: 'Unavailable' })
  }

  for (const badClient of [undefined, '', 'v0.8.0', '0.7.9', '0.8.0-rc.1', '0.8.0, 0.9.0']) {
    const res = requireVersion(req(badClient), '0.8.0')
    assert.equal(res.status, 426)
    assert.equal(res.headers.get('pair-min-version'), '0.8.0')
    assert.equal(res.headers.get('cache-control'), 'no-store')
    assert.deepEqual(await res.json(), { error: 'Upgrade required', minVersion: '0.8.0' })
  }

  assert.equal(requireVersion(req('0.8.0'), '0.8.0'), null)
  assert.equal(requireVersion(req('0.10.0'), '0.8.0'), null)
})

test('unset or empty MIN_PAIR_VERSION keeps older clients working without Pair-Version', async () => {
  for (const overrides of [{}, { MIN_PAIR_VERSION: '' }]) {
    const relay = await fixture(overrides)
    try {
      const env = { STARTER_CREDENTIAL: relay.credential, PILOT_ORIGIN: relay.origin }
      const creator = mintCreator(env, 'compat', Date.now() + 60000)
      const id = key()
      const invite = await v2Fetch(relay, 'invite', creator, { id })
      assert.equal(invite.status, 201)
      const { grant } = await invite.json()
      const join = await v2Fetch(relay, id + '/join', grant, { name: 'Guest', key: key(), proof: key() })
      assert.equal(join.status, 200)
    } finally {
      await relay.close()
    }
  }
})

test('env.MIN_PAIR_VERSION rejects old clients without consuming the join slot', async () => {
  const relay = await fixture({ MIN_PAIR_VERSION: '0.8.0' })
  try {
    const env = { STARTER_CREDENTIAL: relay.credential, PILOT_ORIGIN: relay.origin }
    const creator = mintCreator(env, 'sam', Date.now() + 60000)
    const id = key()

    // Origin/Sec-Fetch-Site and route/method checks still run before version enforcement.
    assert.equal((await v2Fetch(relay, 'invite', creator, { id }, { Origin: 'https://evil.example' })).status, 403)
    assert.equal((await v2Fetch(relay, 'invite', creator, { id }, { 'Sec-Fetch-Site': 'cross-site' })).status, 403)
    assert.equal((await v2Fetch(relay, 'not-a-valid-route', creator, { id })).status, 404)
    assert.equal((await v2Fetch(relay, 'invite', creator, undefined)).status, 405)

    // Missing, malformed or older Pair-Version on invite -> 426 with Pair-Min-Version header.
    for (const version of [undefined, 'v0.8.0', '0.7.9', '0.8.0-pilot.9']) {
      const res = await v2Fetch(relay, 'invite', creator, { id }, version ? { 'Pair-Version': version } : {})
      assert.equal(res.status, 426, String(version))
      assert.equal(res.headers.get('pair-min-version'), '0.8.0')
      assert.equal(res.headers.get('cache-control'), 'no-store')
      assert.deepEqual(await res.json(), { error: 'Upgrade required', minVersion: '0.8.0' })
    }

    // Equal version succeeds, and the room ID was not consumed by the failed invites.
    const invite = await v2Fetch(relay, 'invite', creator, { id, files: true }, { 'Pair-Version': '0.8.0' })
    assert.equal(invite.status, 201)
    const starter = await invite.json()

    // Newer version also succeeds for another invite.
    const newer = await v2Fetch(relay, 'invite', creator, { id: key() }, { 'Pair-Version': '0.10.0' })
    assert.equal(newer.status, 201)

    // Missing, malformed or older Pair-Version on join -> 426, and join slot stays free.
    const peer = { name: 'Maya', key: key(), proof: key(), files: true }
    for (const version of [undefined, '01.0.0', '0.7.0', '0.8.0-rc.1']) {
      const res = await v2Fetch(relay, id + '/join', starter.grant, peer, version ? { 'Pair-Version': version } : {})
      assert.equal(res.status, 426, String(version))
      assert.equal(res.headers.get('pair-min-version'), '0.8.0')
      assert.deepEqual(await res.json(), { error: 'Upgrade required', minVersion: '0.8.0' })
    }

    // A client meeting MIN_PAIR_VERSION can still claim the unconsumed join slot.
    const joined = await v2Fetch(relay, id + '/join', starter.grant, peer, { 'Pair-Version': '0.8.0' })
    assert.equal(joined.status, 200)
    const guest = await joined.json()

    // In-flight operations work even without Pair-Version or with an older one.
    assert.equal((await v2Fetch(relay, id, starter.token)).status, 200)
    assert.equal((await v2Fetch(relay, id + '/accept', starter.token, { key: peer.key, proof: key() }, { 'Pair-Version': '0.6.0' })).status, 200)
    assert.equal((await v2Fetch(relay, id + '/send', starter.token, { index: 0, box: key() })).status, 200)
    assert.equal((await v2Fetch(relay, id + '/read', guest.token, { count: 1, proof: key() })).status, 200)
    const fileId = key()
    const upload = await relay.mf.dispatchFetch(relay.origin + `/v2/${id}/files/${fileId}`, {
      method: 'POST',
      body: randomBytes(64),
      headers: { Authorization: 'Bearer ' + starter.token, 'Content-Type': 'application/octet-stream' },
    })
    assert.equal(upload.status, 201)
    const download = await relay.mf.dispatchFetch(relay.origin + `/v2/${id}/files/${fileId}`, {
      method: 'GET',
      headers: { Authorization: 'Bearer ' + guest.token },
    })
    assert.equal(download.status, 200)
    assert.equal((await v2Fetch(relay, id + '/end', guest.token, {})).status, 200)
  } finally {
    await relay.close()
  }
})

test('hooks.minVersion overrides env.MIN_PAIR_VERSION and mid-session raises spare open rooms', async () => {
  const relay = await fixture(
    { MIN_PAIR_VERSION: '0.8.0' },
    { entry: new URL('./version.fixture.mjs', import.meta.url) },
  )
  const setHook = body => relay.mf.dispatchFetch(relay.origin + '/test/min-version', {
    method: 'POST', body: JSON.stringify(body), headers: { 'Content-Type': 'application/json' },
  })
  try {
    const env = { STARTER_CREDENTIAL: relay.credential, PILOT_ORIGIN: relay.origin }
    const creator = mintCreator(env, 'host-test', Date.now() + 60000)

    // Open a room while env.MIN_PAIR_VERSION is 0.8.0.
    const id = key()
    const starter = await (await v2Fetch(relay, 'invite', creator, { id }, { 'Pair-Version': '0.8.0' })).json()
    const peer = { name: 'Guest', key: key(), proof: key() }
    const guest = await (await v2Fetch(relay, id + '/join', starter.grant, peer, { 'Pair-Version': '0.8.0' })).json()

    // Raise hooks.minVersion to 0.9.0 (overrides env.MIN_PAIR_VERSION = 0.8.0).
    await setHook({ minVersion: '0.9.0' })
    const blocked = await v2Fetch(relay, 'invite', creator, { id: key() }, { 'Pair-Version': '0.8.0' })
    assert.equal(blocked.status, 426)
    assert.equal(blocked.headers.get('pair-min-version'), '0.9.0')
    assert.deepEqual(await blocked.json(), { error: 'Upgrade required', minVersion: '0.9.0' })
    assert.equal((await v2Fetch(relay, 'invite', creator, { id: key() }, { 'Pair-Version': '0.9.0' })).status, 201)

    // Already-open room finishes cleanly despite the raised minimum.
    assert.equal((await v2Fetch(relay, id + '/accept', starter.token, { key: peer.key, proof: key() }, { 'Pair-Version': '0.8.0' })).status, 200)
    assert.equal((await v2Fetch(relay, id + '/send', starter.token, { index: 0, box: key() }, { 'Pair-Version': '0.8.0' })).status, 200)
    assert.equal((await v2Fetch(relay, id, guest.token, undefined, { 'Pair-Version': '0.8.0' })).status, 200)
    assert.equal((await v2Fetch(relay, id + '/end', starter.token, {}, { 'Pair-Version': '0.8.0' })).status, 200)

    // hooks.minVersion: '' explicitly disables env.MIN_PAIR_VERSION.
    await setHook({ minVersion: '' })
    assert.equal((await v2Fetch(relay, 'invite', creator, { id: key() })).status, 201)

    // Malformed hooks.minVersion fails closed with 503.
    await setHook({ minVersion: 'v0.9.0' })
    const bad = await v2Fetch(relay, 'invite', creator, { id: key() }, { 'Pair-Version': '0.9.0' })
    assert.equal(bad.status, 503)
    assert.deepEqual(await bad.json(), { error: 'Unavailable' })
  } finally {
    await relay.close()
  }
})

test('malformed env.MIN_PAIR_VERSION fails closed with 503 on invite and join', async () => {
  const relay = await fixture({ MIN_PAIR_VERSION: 'not-a-semver' })
  try {
    const env = { STARTER_CREDENTIAL: relay.credential, PILOT_ORIGIN: relay.origin }
    const creator = mintCreator(env, 'sam', Date.now() + 60000)
    const id = key()

    const invite = await v2Fetch(relay, 'invite', creator, { id }, { 'Pair-Version': '0.8.0' })
    assert.equal(invite.status, 503)
    assert.deepEqual(await invite.json(), { error: 'Unavailable' })

    const join = await v2Fetch(relay, id + '/join', 'invalid', { name: 'Guest', key: key(), proof: key() }, { 'Pair-Version': '0.8.0' })
    assert.equal(join.status, 503)
    assert.deepEqual(await join.json(), { error: 'Unavailable' })
  } finally {
    await relay.close()
  }
})
