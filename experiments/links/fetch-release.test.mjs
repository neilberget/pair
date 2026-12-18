import assert from 'node:assert/strict'
import { execFile } from 'node:child_process'
import { createHash } from 'node:crypto'
import { once } from 'node:events'
import { copyFileSync, lstatSync, mkdtempSync, readdirSync, readFileSync, realpathSync, rmSync, writeFileSync } from 'node:fs'
import { createServer } from 'node:http'
import { tmpdir } from 'node:os'
import { dirname, join } from 'node:path'
import test from 'node:test'
import { promisify } from 'node:util'
import { fetchRelease } from './fetch-release.mjs'
import { publish } from './publisher.mjs'

function home(t) {
  const dir = realpathSync(mkdtempSync(join(tmpdir(), 'pair-fetch-test-')))
  t.after(() => rmSync(dir, { recursive: true, force: true }))
  return dir
}

async function publisher(t) {
  const { service, url, sha256 } = await publish()
  t.after(() => { service.close(); service.closeAllConnections() })
  return { service, url, sha256, confirm: true, parent: home(t) }
}

test('a clean home with only the verifier gets two private files from the pinned publisher', async t => {
  const { parent, url, sha256 } = await publisher(t)
  copyFileSync(new URL('./fetch-release.mjs', import.meta.url), join(parent, 'verify.mjs'))
  let proxied = false
  const proxy = createServer((req, res) => { proxied = true; res.writeHead(502).end() })
  proxy.listen(0, '127.0.0.1')
  await once(proxy, 'listening')
  t.after(() => { proxy.close(); proxy.closeAllConnections() })
  const source = "import { fetchRelease } from './verify.mjs'; console.log(await fetchRelease(JSON.parse(process.env.PIN)))"
  const { stdout } = await promisify(execFile)(process.execPath, ['--input-type=module', '-e', source], {
    cwd: parent, env: {
      HOME: parent, TMPDIR: parent, PIN: JSON.stringify({ url, sha256, confirm: true }),
      NODE_USE_ENV_PROXY: '1', HTTP_PROXY: 'http://127.0.0.1:' + proxy.address().port,
    },
    timeout: 10000,
  })
  assert.equal(proxied, false)
  const dir = stdout.trim()
  assert.equal(dirname(dir), parent)
  assert.equal(lstatSync(dir).mode & 0o777, 0o700)
  assert.deepEqual(readdirSync(dir).sort(), ['client.mjs', 'guest.mjs'])
  for (const name of readdirSync(dir)) {
    const file = join(dir, name)
    const stat = lstatSync(file)
    assert.ok(stat.isFile() && stat.nlink === 1)
    assert.equal(stat.mode & 0o777, 0o600)
    assert.deepEqual(readFileSync(file), readFileSync(new URL(name, import.meta.url)))
  }
})

test('no request or file before approval and validation of an independent release pin', async t => {
  const options = await publisher(t)
  const { service, url, sha256, parent } = options
  let requests = 0
  service.on('request', () => requests++)
  for (const confirm of [false, undefined, 'yes', 1]) {
    await assert.rejects(fetchRelease({ ...options, confirm }), /Ask the guest/)
  }
  for (const bad of [undefined, [url], url + '\n', url + '#f', url + '?q', url.replace('http:', 'https:'),
    url.replace('127.0.0.1', 'localhost'), url.replace('127.0.0.1', 'a:b@127.0.0.1'),
    url.replace(/:\d+\//, ':1023/'), url.replace(/:\d+\//, ':65536/'), url.replace(/:(\d+)\//, ':0$1/'),
    url.replace('pair-preview.tar', 'join/abc123')]) {
    await assert.rejects(fetchRelease({ ...options, url: bad }), /independent/)
  }
  for (const bad of [undefined, [sha256], sha256.slice(1), 'A'.repeat(64), 'g'.repeat(64), sha256 + '\n']) {
    await assert.rejects(fetchRelease({ ...options, sha256: bad }), /independent/)
  }
  assert.equal(requests, 0)
  assert.deepEqual(readdirSync(parent), [])
})

test('reject a redirect, excess bytes, changed bytes and unexpected pinned archive entries', async t => {
  const options = await publisher(t)
  const { service, url, parent } = options
  const original = Buffer.from(await (await fetch(url, { redirect: 'error' })).arrayBuffer())
  let redirected = false
  service.on('request', () => { redirected = true })
  let bytes
  const other = createServer((req, res) => {
    if (!bytes) return res.writeHead(302, { Location: url }).end()
    res.end(bytes)
  })
  other.listen(0, '127.0.0.1')
  await once(other, 'listening')
  t.after(() => { other.close(); other.closeAllConnections() })
  options.url = 'http://127.0.0.1:' + other.address().port + '/pair-preview.tar'
  await assert.rejects(fetchRelease(options), /unavailable/)
  assert.equal(redirected, false)
  bytes = Buffer.alloc(128 * 1024 + 1)
  await assert.rejects(fetchRelease(options), /Oversized/)
  bytes = Buffer.from(original)
  bytes[512] ^= 1
  await assert.rejects(fetchRelease(options), /digest mismatch/)

  // Keep each modified header's checksum valid to exercise the entry checks.
  function header(change) {
    const copy = Buffer.from(original)
    change(copy)
    copy.fill(32, 148, 156)
    const sum = copy.subarray(0, 512).reduce((n, byte) => n + byte, 0)
    copy.write(sum.toString(8).padStart(6, '0') + '\0 ', 148)
    return copy
  }
  for (bytes of [
    header(b => b.write('../evil.js', 0)), header(b => b.write('2', 156)),
    header(b => b.write('1', 156)), header(b => b.write('outside', 345)),
    header(b => b.write('77777777777', 124)),
    original.subarray(0, 1024), Buffer.concat([original, original]),
  ]) {
    const sha256 = createHash('sha256').update(bytes).digest('hex')
    await assert.rejects(fetchRelease({ ...options, sha256 }), /archive/)
  }
  assert.deepEqual(readdirSync(parent), [])
})

test('a standalone verifier keeps consent and the release source outside the invitation', async t => {
  const { service, url, sha256, parent } = await publisher(t)
  const verifier = join(parent, 'fetch-release.mjs')
  copyFileSync(new URL('./fetch-release.mjs', import.meta.url), verifier)
  const record = join(parent, 'release.json')
  const invitations = createServer((req, res) => res.writeHead(404).end()).listen(0, '127.0.0.1')
  await once(invitations, 'listening')
  t.after(() => invitations.close())
  const inviteOrigin = 'http://127.0.0.1:' + invitations.address().port
  const invitation = inviteOrigin + '/join/' + 'A'.repeat(43)
  let hits = 0
  let invitationHits = 0
  service.on('request', () => hits++)
  invitations.on('request', () => invitationHits++)
  const execute = (...args) => promisify(execFile)(process.execPath, [verifier, record, ...args],
    { cwd: parent, env: { HOME: parent, TMPDIR: parent }, timeout: 15000 })
  writeFileSync(record, JSON.stringify({ url, sha256, confirm: true, parent: '/not-used' }))
  await assert.rejects(execute(invitation), /After approval/)
  await assert.rejects(execute(invitation + '?next=elsewhere', '--confirm'), /Expected a local/)
  await assert.rejects(execute(invitation.replace(inviteOrigin, new URL(url).origin), '--confirm'), /cannot supply/)
  assert.equal(hits, 0)
  const dir = (await execute(invitation, '--confirm')).stdout.trim()
  assert.equal(hits, 1)
  assert.equal(invitationHits, 0)
  assert.equal(dirname(dir), parent)
  assert.deepEqual(readdirSync(dir).sort(), ['client.mjs', 'guest.mjs'])
})
