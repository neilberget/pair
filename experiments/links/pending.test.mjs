import assert from 'node:assert/strict'
import { execFile } from 'node:child_process'
import { once } from 'node:events'
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from 'node:fs'
import { createServer } from 'node:http'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import test from 'node:test'
import { fileURLToPath } from 'node:url'
import { promisify } from 'node:util'
import { channel, freshKey, inviteCode, run, stateDir } from './client.mjs'
import { waitForGuest } from './pending.mjs'
import { start } from './serve.mjs'

function home(t) {
  const previous = process.env.HOME
  const root = mkdtempSync(join(tmpdir(), 'pair-pending-'))
  process.env.HOME = root
  t.after(() => {
    if (previous === undefined) delete process.env.HOME
    else process.env.HOME = previous
    rmSync(root, { recursive: true, force: true })
  })
  return root
}

test('only the local starter detects the request, before or after the guest arrives', async t => {
  const starter = home(t)
  const guest = join(starter, 'guest')
  mkdirSync(guest, { mode: 0o700 })
  const { service } = await start()
  t.after(() => service.close())
  const url = await run(['invite'])
  const notices = []
  const ready = Promise.withResolvers()
  const onReady = (...args) => {
    notices.push(args)
    ready.resolve()
  }
  const waiting = waitForGuest(url, { onReady, timeoutMs: 5000 })
  await Promise.race([ready.promise, waiting])
  assert.deepEqual(notices, [[]])
  const client = fileURLToPath(new URL('./client.mjs', import.meta.url))
  await promisify(execFile)(process.execPath, [client, 'join', url, '--name', 'Guest', '--confirm'],
    { env: { HOME: guest }, cwd: guest, timeout: 4000 })
  assert.equal(await waiting, true)
  assert.deepEqual(notices, [[]])
  assert.equal(await waitForGuest(url, { onReady }), true)
  assert.deepEqual(notices, [[], []])

  process.env.HOME = guest
  assert.equal(await waitForGuest(url, { onReady }), false)
  process.env.HOME = starter
  const status = JSON.parse(await run(['status', url]))
  assert.equal(status.phase, 'pending')
  await run(['accept', url, status.guest.key, '--confirm'])
  assert.equal(await waitForGuest(url, { onReady }), false)
  process.env.HOME = guest
  await run(['end', url])
  process.env.HOME = starter
  assert.equal(await waitForGuest(url, { onReady }), false)
  assert.deepEqual(notices, [[], []])
})

// An uncooperative service can stall or change its answers. Use the real
// client with a synthetic local state so proof checks still apply.
async function fixture(t, respond) {
  home(t)
  const secret = freshKey()
  const id = secret.x
  const server = createServer((req, res) => respond(res, pending)).listen(0, '127.0.0.1')
  await once(server, 'listening')
  t.after(() => { server.close(); server.closeAllConnections() })
  const code = inviteCode(id)
  const url = 'http://127.0.0.1:' + server.address().port + '/join/' + code
  const local = { side: 'starter', url, id, secret, token: freshKey().x }
  writeFileSync(join(stateDir(), code + '.json'), JSON.stringify(local), { mode: 0o600 })
  const other = freshKey()
  const guest = { key: other.x, name: 'Guest' }
  const guestProof = channel(url, 'guest', other, guest, id).prove()
  const pending = { phase: 'pending', expires: Date.now() + 600000, guest, guestProof, messages: [] }
  return url
}

test('an invalid proof cannot announce readiness or wake a starter', async t => {
  const url = await fixture(t, (res, status) => {
    res.end(JSON.stringify({ ...status, guestProof: freshKey().x }))
  })
  await assert.rejects(waitForGuest(url, { onReady: assert.fail }), {
    message: 'Cannot verify the local Pair invitation',
  })
})

test('a verified but expired request cannot wake a starter', async t => {
  const url = await fixture(t, (res, status) => {
    res.end(JSON.stringify({ ...status, expires: Date.now() - 1 }))
  })
  assert.equal(await waitForGuest(url, { onReady: assert.fail }), false)
})

test('a transient disconnect can recover but a broken service has limited retries', async t => {
  let attempts = 0
  const url = await fixture(t, (res, status) => {
    if (++attempts === 2) return res.end(JSON.stringify(status))
    res.destroy()
  })
  assert.equal(await waitForGuest(url), true)
  await assert.rejects(waitForGuest(url, { timeoutMs: 6000 }), /Cannot verify/)
  assert.equal(attempts, 5)
})

test('cancellation and the deadline interrupt stalled requests without overlaps', { timeout: 3500 }, async t => {
  const controller = new AbortController()
  let attempts = 0
  const url = await fixture(t, () => {
    if (++attempts === 1) controller.abort()
    // Leave the socket open. Only the client can close it.
  })
  const options = { signal: controller.signal, onReady: assert.fail }
  assert.equal(await waitForGuest(url, options), false)
  assert.equal(await waitForGuest(url, options), false)
  assert.equal(attempts, 1)
  assert.equal(await waitForGuest(url, { timeoutMs: 1300, onReady: assert.fail }), false)
  assert.equal(attempts, 2)
})
