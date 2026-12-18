// A single synthetic exchange, with independent keys for the two endpoints.
// No agent, user-provided message, downloaded code or invitation input.
// It speaks the operator's /api, which only the local wrapper in worker.mjs
// serves, so it runs from smoke.test.mjs and against nothing deployed.
import { channel, freshKey, inviteCode } from '../links/client.mjs'
import { key } from '../../gateway/registry.mjs'

function check(ok, reason) {
  if (!ok) throw new Error(reason)
}

export async function smoke({ origin, access, credential, request = fetch }) {
  const starter = freshKey(), receiver = freshKey()
  const id = starter.x, code = inviteCode(id)
  const url = origin + '/join/' + code
  const guest = { name: 'Guest', key: receiver.x }
  const make = (side, local) => channel(url, side, local, guest, id, origin)
  const a = make('starter', starter), b = make('guest', receiver)
  const call = (path, init) => request(origin + path, {
    ...init, redirect: 'error', signal: AbortSignal.timeout(10000),
  })
  async function api(path, token, body, expected = 200) {
    const headers = { 'X-Pair-Pilot': access, 'Content-Type': 'application/json' }
    if (token) headers.Authorization = 'Bearer ' + token
    const res = await call('/api/' + path, {
      headers, method: body ? 'POST' : 'GET', body: body ? JSON.stringify(body) : undefined,
    })
    check(res.status === expected, 'Unexpected relay status ' + res.status + ', expected ' + expected)
    return res.json()
  }

  const denied = await call('/api/lookup/' + code)
  check(denied.status === 403, 'Missing pilot access check')
  await denied.text()
  const invitation = await api('invite', credential, { id }, 201)
  const owner = invitation.token
  check(key(owner), 'Invalid starter token')
  try {
    const preview = await call('/join/' + code)
    check(preview.ok && !(await preview.text()).includes(code), 'Unexpected preview')
    check((await api('lookup/' + code)).id === id, 'Incorrect starter')
    const { token } = await api(id + '/join', null, { ...guest, proof: b.prove() })
    check(key(token), 'Invalid guest token')
    const pending = await api(id, owner)
    check(pending.phase === 'pending' && pending.guest.key === guest.key &&
      pending.guest.name === guest.name && pending.messages.length === 0, 'Unexpected request')
    a.verify('guest', pending.guestProof)
    await api('lookup/' + code, null, null, 404)
    await api(id + '/send', token, { index: 0, box: b.seal(0, 'blocked') }, 409)
    await api(id + '/accept', owner, { key: guest.key, proof: a.prove() })
    const ready = await api(id, token)
    check(ready.phase === 'connected' && ready.messages.length === 0, 'Missing consent')
    b.verify('starter', ready.starterProof)

    const question = 'How many seconds are in four minutes?'
    await api(id + '/send', owner, { index: 0, box: a.seal(0, question) })
    const incoming = (await api(id, token)).messages
    check(incoming.length === 1 && incoming[0].side === 'starter' &&
      b.open(incoming[0], 0).text === question, 'Wrong question')
    await api(id + '/send', token, { index: 1, box: b.seal(1, '240') })
    const transcript = (await api(id, owner)).messages
    check(transcript.length === 2 && transcript[1].side === 'guest' &&
      a.open(transcript[1], 1).text === '240', 'Wrong answer')
  } finally {
    await api(id + '/end', owner, {})
  }
  await api(id, owner, null, 404)
  await api('invite', credential, { id }, 409)
}
