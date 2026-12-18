// A single synthetic exchange, with independent keys for the two endpoints.
// No agent, user-provided message, downloaded code or invitation input.
import { readFileSync, openSync, fstatSync, closeSync, constants } from 'node:fs'
import { pathToFileURL } from 'node:url'
import { channel, clientDigest, freshKey, inviteCode } from '../links/client.mjs'
import { key } from '../links/registry.mjs'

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

function readOperatorFile(path) {
  const fd = openSync(path, constants.O_RDONLY | constants.O_NOFOLLOW | constants.O_NONBLOCK)
  try {
    const stat = fstatSync(fd)
    check(stat.isFile() && stat.uid === process.getuid() && !(stat.mode & 0o077) && stat.size < 4096,
      'Use a private operator file')
    const cfg = JSON.parse(readFileSync(fd, 'utf8'))
    check(key(cfg.STARTER_CREDENTIAL) && key(cfg.PILOT_ACCESS) &&
      cfg.STARTER_CREDENTIAL !== cfg.PILOT_ACCESS && cfg.CLIENT_DIGEST === clientDigest,
    'Credentials or client build mismatch')
    check(typeof cfg.PILOT_ORIGIN === 'string' &&
      /^https:\/\/pair-pilot\.[a-z0-9-]+\.workers\.dev$/.test(cfg.PILOT_ORIGIN), 'Invalid pilot origin')
    return { origin: cfg.PILOT_ORIGIN, credential: cfg.STARTER_CREDENTIAL, access: cfg.PILOT_ACCESS }
  } finally {
    closeSync(fd)
  }
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  try {
    check(process.argv.length === 4 && process.argv[2] === '--operator-file', 'Expected --operator-file FILE')
    await smoke(readOperatorFile(process.argv[3]))
    console.log('PASS · access checked, invitation used once, both proofs verified, encrypted question and answer, ended and replay refused')
  } catch (error) {
    // Do not echo a URL, token, config contents or a server error body.
    console.error(error.message.startsWith('Unexpected relay status ') ? error.message : 'Pilot smoke test failed')
    process.exitCode = 1
  }
}
