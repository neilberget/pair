// Exercise the public CLI and HTTP surface as three disposable local users.
// The guest brings a trusted checkout. The invitation never supplies code.
import assert from 'node:assert/strict'
import { spawn, spawnSync } from 'node:child_process'
import { createHash } from 'node:crypto'
import { once } from 'node:events'
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { dirname, join } from 'node:path'
import { createInterface } from 'node:readline'
import test from 'node:test'
import { fileURLToPath } from 'node:url'

const source = fileURLToPath(new URL('client.mjs', import.meta.url))
const server = fileURLToPath(new URL('serve.mjs', import.meta.url))

function user(t) {
  const home = mkdtempSync(join(tmpdir(), 'pair-link-'))
  t.after(() => rmSync(home, { recursive: true, force: true }))
  return { cwd: home, env: { HOME: home, PATH: dirname(process.execPath) } }
}

async function serve(t, options) {
  const child = spawn(process.execPath, [server], { ...options, stdio: ['ignore', 'pipe', 'inherit'] })
  const exited = once(child, 'exit')
  t.after(async () => {
    child.kill('SIGTERM')
    await exited
  })
  const lines = createInterface({ input: child.stdout })
  const [origin] = await once(lines, 'line', { signal: AbortSignal.timeout(5000) })
  assert.match(origin, /^http:\/\/127\.0\.0\.1:\d+$/)
  return origin
}

function client(options, file) {
  function run(args, input = '', success = true) {
    const result = spawnSync(process.execPath, [file, ...args], {
      ...options, input, encoding: 'utf8', timeout: 5000,
    })
    assert.ifError(result.error)
    assert.equal(result.signal, null)
    assert.equal(result.status === 0, success, `${args[0]} exited with ${result.status}`)
    return result.stdout.trim()
  }
  return {
    run,
    refuse: (args, input) => run(args, input, false),
    status: url => JSON.parse(run(['status', url])),
    log: url => JSON.parse(run(['log', url])),
  }
}

async function get(url, accept) {
  const response = await fetch(url, {
    headers: accept ? { accept } : {}, redirect: 'error', signal: AbortSignal.timeout(5000),
  })
  assert.equal(response.status, 200)
  return response
}

test('one share link takes a clean guest through consent, a reply and hangup', async t => {
  const starter = user(t)
  const guest = user(t)
  const other = user(t)
  const origin = await serve(t, starter)
  const host = client(starter, source)
  const url = host.run(['invite'])
  assert.equal(new URL(url).origin, origin)
  assert.match(new URL(url).pathname, /^\/join\/[A-Za-z0-9_-]{43}$/)
  assert.equal(new URL(url).search + new URL(url).hash, '')

  // A browser, a chat preview and a plain fetch must not reserve the guest slot.
  const page = await get(url, 'text/html')
  assert.match(page.headers.get('content-type'), /^text\/html/)
  assert.equal(page.headers.get('referrer-policy'), 'no-referrer')
  assert.equal(page.headers.get('cache-control'), 'no-store')
  assert.match(page.headers.get('content-security-policy'), /frame-ancestors 'none'/)
  assert.ok((await page.text()).includes(url))
  const preview = await fetch(url, { method: 'HEAD' })
  assert.equal(preview.status, 200)
  assert.equal(await preview.text(), '')
  assert.equal((await fetch(url, { headers: { origin: 'https://other.invalid' } })).status, 403)
  const guide = await get(url)
  assert.match(guide.headers.get('content-type'), /^text\/plain/)
  const instructions = await guide.text()
  assert.equal(await (await get(url + '.txt', 'text/html')).text(), instructions)
  assert.ok(instructions.includes(url))
  assert.match(instructions, /independently trusted Pair checkout/)
  assert.match(instructions, /guest\.mjs join URL --confirm --wait/)
  assert.match(instructions, /Stop on a decline/)
  assert.match(instructions, /SHA-256 match BEFORE unpacking/)
  assert.match(instructions, /node guest\.mjs wait DIR URL/)
  assert.ok(!instructions.includes('/client.mjs'))
  assert.ok(!instructions.includes(origin + '/pair-preview.tar'))
  assert.equal((await fetch(origin + '/pair-preview.tar')).status, 404)
  assert.equal((await fetch(origin + '/client.mjs')).status, 404)
  assert.equal(host.status(url).phase, 'open')
  assert.equal(host.status(url).side, 'starter')

  // Verify the local build still matches the original invitation before
  // taking the slot. No executable comes from the link's origin.
  const bytes = readFileSync(source)
  const { id: publicKey } = await (await get(origin + '/api/lookup/' + url.split('/').at(-1))).json()
  const digest = createHash('sha256').update(bytes).digest('hex')
  const code = hash => createHash('sha256').update(publicKey + '.' + hash).digest('base64url')
  assert.equal(url, origin + '/join/' + code(digest))
  assert.notEqual(url, origin + '/join/' + code(createHash('sha256').update(bytes).update('!').digest('hex')))
  const installed = join(guest.cwd, 'client.mjs')
  writeFileSync(installed, bytes, { flag: 'wx', mode: 0o600 })
  const partner = client(guest, installed)
  const stranger = client(other, source)
  partner.refuse(['invite'])
  const request = ['join', url, '--name', 'Maya']
  partner.refuse(request)
  const modified = join(other.cwd, 'modified.mjs')
  writeFileSync(modified, Buffer.concat([bytes, Buffer.from('\n// different release\n')]))
  client(other, modified).refuse([...request, '--confirm'])
  host.refuse([...request, '--confirm'])
  assert.equal(host.status(url).phase, 'open')
  assert.match(partner.run([...request, '--confirm']), /pending/i)
  assert.equal((await fetch(url)).status, 410)
  assert.equal((await fetch(url + '.txt')).status, 410)
  const claimed = host.status(url)
  assert.equal(claimed.phase, 'pending')
  assert.equal(partner.status(url).side, 'guest')
  assert.equal(claimed.guest.name, 'Maya')
  const { key } = claimed.guest
  assert.match(key, /^[A-Za-z0-9_-]{43}$/)
  stranger.refuse([...request, '--confirm'])
  stranger.refuse(['status', url])
  partner.refuse(['accept', url, key, '--confirm'])
  host.refuse(['accept', url, key])
  const wrong = Buffer.from(key, 'base64url')
  wrong[0] ^= 1
  host.refuse(['accept', url, wrong.toString('base64url'), '--confirm'])
  for (const side of [host, partner]) {
    side.refuse(['send', url], 'premature')
    assert.equal(side.status(url).phase, 'pending')
  }

  assert.match(host.run(['accept', url, key, '--confirm']), /connected/i)
  assert.equal(partner.status(url).phase, 'connected')
  assert.equal(host.status(url).count, 0)
  const question = 'What is 4 × 9?\nOne number, please.'
  host.run(['send', url], question)
  const transcript = [{ side: 'starter', text: question }]
  assert.deepEqual(partner.log(url), transcript)
  partner.run(['send', url], '36')
  transcript.push({ side: 'guest', text: '36' })
  assert.deepEqual(host.log(url), transcript)
  assert.deepEqual(partner.log(url), transcript)
  assert.match(partner.run(['end', url]), /ended/i)
  host.refuse(['status', url])
  host.refuse(['send', url], 'too late')
  stranger.refuse([...request, '--confirm'])
})

test('a returning guest can use the same client and a declined request stays closed', async t => {
  const starter = user(t)
  const guest = user(t)
  await serve(t, starter)
  const host = client(starter, source)
  const installed = join(guest.cwd, 'client.mjs')
  writeFileSync(installed, readFileSync(source), { flag: 'wx', mode: 0o600 })
  const partner = client(guest, installed)
  const first = host.run(['invite'])
  const attempt = url => ['join', url, '--name', 'Guest', '--confirm']
  partner.run(attempt(first))
  const previous = host.status(first).guest.key
  host.run(['end', first])
  partner.refuse(['send', first], 'after refusal')
  assert.equal((await fetch(first)).status, 410)
  const next = host.run(['invite'])
  assert.notEqual(first, next)
  partner.run(attempt(next))
  const pending = host.status(next).guest
  const current = pending.key
  assert.notEqual(current, previous)
  host.refuse(['accept', next, previous, '--confirm'])
  // Reproduce an interrupted accept after pinning locally but before
  // receiving a response. Only the original decision may be retried.
  const code = next.split('/').at(-1)
  const pin = join(starter.cwd, '.pair-link-preview', code + '.json.accepted')
  writeFileSync(pin, JSON.stringify({ ...pending, name: 'Elsewhere' }), { flag: 'wx', mode: 0o600 })
  host.refuse(['accept', next, current, '--confirm'])
  assert.equal(host.status(next).phase, 'pending')
  writeFileSync(pin, JSON.stringify(pending))
  host.run(['accept', next, current, '--confirm'])
  assert.deepEqual(partner.log(next), [])
  host.run(['end', next])
})
