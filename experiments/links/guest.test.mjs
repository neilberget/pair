// The guest path from a trusted checkout. The service and starter are the
// real ones on loopback, each in a disposable home. No agent is started and
// nothing outside the test's own temporary folder is read or written.
import assert from 'node:assert/strict'
import { spawn } from 'node:child_process'
import { once } from 'node:events'
import { chmodSync, copyFileSync, existsSync, lstatSync, mkdirSync, mkdtempSync, readFileSync,
  readdirSync, realpathSync, rmSync, symlinkSync, writeFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { basename, dirname, join } from 'node:path'
import test from 'node:test'
import { fileURLToPath } from 'node:url'
import * as guest from './guest.mjs'
import { inviteCode } from './client.mjs'
import { start } from './serve.mjs'

const source = fileURLToPath(new URL('client.mjs', import.meta.url))
const script = fileURLToPath(new URL('guest.mjs', import.meta.url))
const STATE = '.pair-link-preview'

async function command(file, args, home, tmp, input) {
  const child = spawn(process.execPath, [file, ...args], {
    cwd: home, env: { HOME: home, TMPDIR: tmp, PATH: dirname(process.execPath) },
    stdio: [input === undefined ? 'ignore' : 'pipe', 'pipe', 'pipe'],
  })
  let out = ''
  let err = ''
  child.stdout.on('data', part => { out += part })
  child.stderr.on('data', part => { err += part })
  if (input !== undefined) child.stdin.end(input)
  const [code] = await once(child, 'close')
  return { code, out: out.trim(), err: err.trim() }
}

// starter: the home of the service and the inviting client. user: the
// guest's ordinary home, which must stay empty. tmp: where guest folders go.
async function world(t) {
  const root = realpathSync(mkdtempSync(join(tmpdir(), 'pair-guest-test-')))
  const [starter, user, tmp] = ['starter', 'user', 'tmp'].map(name => {
    mkdirSync(join(root, name), { mode: 0o700 })
    return join(root, name)
  })
  const saved = { HOME: process.env.HOME, TMPDIR: process.env.TMPDIR }
  Object.assign(process.env, { HOME: starter, TMPDIR: tmp })
  const { origin, service } = await start()
  const seen = []
  service.on('request', req => seen.push(req.method + ' ' + req.url))
  t.after(() => {
    service.close()
    service.closeAllConnections()
    for (const [name, value] of Object.entries(saved)) {
      if (value === undefined) delete process.env[name]
      else process.env[name] = value
    }
    rmSync(root, { recursive: true, force: true })
  })
  const host = async (args, input, file = source) => {
    const result = await command(file, args, starter, tmp, input)
    assert.equal(result.code, 0, result.err)
    return result.out
  }
  return {
    root, user, tmp, origin, seen, host,
    cli: (args, input) => command(script, args, user, tmp, input),
    hostStatus: async (url, file) => JSON.parse(await host(['status', url], undefined, file)),
    accept: async url => {
      const { guest: { key } } = JSON.parse(await host(['status', url]))
      await host(['accept', url, key, '--confirm'])
    },
  }
}

test('a guest joins from the trusted checkout, talks and leaves nothing behind', async t => {
  const w = await world(t)
  const url = await w.host(['invite'])

  const refused = await w.cli(['join', url])
  assert.equal(refused.code, 1)
  assert.match(refused.err, /Ask the user before joining/)
  assert.deepEqual(readdirSync(w.tmp), [])
  assert.deepEqual(w.seen, ['POST /api/invite'])

  const joined = await w.cli(['join', url, '--confirm'])
  assert.equal(joined.code, 0, joined.err)
  const lines = joined.out.split('\n')
  assert.equal(lines.length, 2)
  assert.match(lines[0], /^pending/)
  const dir = /^Guest folder for status, log, send and end: (\/.+)$/.exec(lines[1])[1]
  assert.equal(dirname(dir), w.tmp)
  assert.match(basename(dir), /^pair-guest-[A-Za-z0-9]{6}$/)
  assert.equal(lstatSync(dir).mode & 0o777, 0o700)
  // The folder holds keys only. Nothing in it can be run.
  assert.deepEqual(readdirSync(dir), [STATE])
  assert.equal(readdirSync(join(dir, STATE)).length, 1)
  // The invitation page, its guide and any hosted file were never requested.
  assert.ok(w.seen.every(line => / \/api\//.test(line)), w.seen.join('\n'))

  const pending = await w.hostStatus(url)
  assert.equal(pending.phase, 'pending')
  assert.equal(pending.guest.name, 'Guest')
  assert.equal(JSON.parse((await w.cli(['status', dir, url])).out).phase, 'pending')
  await w.accept(url)
  const status = JSON.parse((await w.cli(['status', dir, url])).out)
  assert.equal(status.phase, 'connected')
  assert.equal(status.side, 'guest')

  const question = 'What is 4 × 9?\nOne number, please.'
  const sent = await w.cli(['send', dir, url], question)
  assert.deepEqual([sent.code, sent.out], [0, 'sent'])
  await w.host(['send', url], '36')
  const transcript = [{ side: 'guest', text: question }, { side: 'starter', text: '36' }]
  assert.deepEqual(JSON.parse((await w.cli(['log', dir, url])).out), transcript)
  assert.deepEqual(JSON.parse(await w.host(['log', url])), transcript)

  for (const args of [['status', dir], ['log', dir, url, 'extra'], ['invite'], ['accept', dir, url]]) {
    assert.equal((await w.cli(args)).code, 1)
  }
  const ended = await w.cli(['end', dir, url])
  assert.deepEqual([ended.code, ended.out], [0, 'ended · folder removed'])
  assert.deepEqual(readdirSync(w.tmp), [])
  assert.deepEqual(readdirSync(w.user), [])
  assert.equal((await command(source, ['status', url], join(w.root, 'starter'), w.tmp)).code, 1)
  assert.equal((await w.cli(['end', dir, url])).code, 1)
  assert.ok(w.seen.every(line => / \/api\//.test(line)))
})

test('a kept folder serves the next link and end removes only its own session', async t => {
  const w = await world(t)
  const first = await w.host(['invite'])
  const { dir, text } = await guest.join(first, { confirm: true, name: 'Maya' })
  assert.match(text, /^pending/)
  assert.equal((await w.hostStatus(first)).guest.name, 'Maya')

  // The starter declines by ending. The guest can still leave cleanly.
  await w.host(['end', first])
  await assert.rejects(guest.status(dir, first), /unavailable/i)
  const declined = await guest.end(dir, first, { keep: true })
  assert.equal(declined.hungUp, false)
  assert.match(declined.reason, /unavailable/i)
  assert.equal(declined.removed, false)
  assert.deepEqual(readdirSync(join(dir, STATE)), [])
  assert.deepEqual(await guest.end(dir, first, { keep: true }),
    { dir, hungUp: false, reason: 'no session for this link in this folder', removed: false })

  const second = await w.host(['invite'])
  const third = await w.host(['invite'])
  assert.equal((await guest.join(second, { confirm: true, reuse: dir })).dir, dir)
  await guest.join(third, { confirm: true, reuse: dir })
  assert.deepEqual(readdirSync(w.tmp), [basename(dir)])
  // A join that fails in a reused folder must not cost the live session its keys.
  await assert.rejects(guest.join(second, { confirm: true, reuse: dir }))
  await w.accept(second)
  assert.equal(await guest.send(dir, second, 'ping'), 'sent')
  assert.deepEqual(await guest.log(dir, second), [{ side: 'guest', text: 'ping' }])

  const one = await guest.end(dir, second)
  assert.deepEqual(one, { dir, hungUp: true, reason: undefined, removed: false })
  assert.equal((await w.cli(['end', dir, second, '--keep'])).out,
    'no session for this link in this folder · folder kept: ' + dir)
  assert.equal((await guest.status(dir, third)).phase, 'pending')
  assert.deepEqual(await guest.end(dir, third), { dir, hungUp: true, reason: undefined, removed: true })
  assert.deepEqual(readdirSync(w.tmp), [])
  await assert.rejects(guest.end(dir, third), /No guest folder/)
  await assert.rejects(guest.join(await w.host(['invite']), { confirm: true, reuse: dir }), /No guest folder/)
})

test('a failed join leaves no folder and does not take the guest slot', async t => {
  const w = await world(t)
  const url = await w.host(['invite'])
  const code = url.split('/').at(-1)
  for (const bad of [undefined, 'https://127.0.0.1:8080/join/' + code, 'http://localhost:8080/join/' + code,
    'http://127.0.0.1:8080@example.com/join/' + code, url + '.txt', url + '?next=1', url + '/../x']) {
    await assert.rejects(guest.join(bad, { confirm: true }), /local Pair preview link/)
  }
  await assert.rejects(guest.join(url), /Ask the user/)
  await assert.rejects(guest.join(url, { confirm: 'yes' }), /Ask the user/)
  await assert.rejects(guest.join(url, { confirm: true, name: '../Guest' }), /display name/)
  await assert.rejects(guest.join(url, { confirm: true, reuse: w.user }), /Not a private guest folder/)
  assert.equal((await w.cli(['join', url, '--confirm', '--force'])).code, 1)
  assert.deepEqual(w.seen, ['POST /api/invite'])

  const unknown = w.origin + '/join/' + 'A'.repeat(43)
  await assert.rejects(guest.join(unknown, { confirm: true }), /unavailable/i)

  // An invitation from another build of the client commits to other bytes.
  // The service does not resolve it for this build and the slot stays open.
  const build = join(w.root, 'other.mjs')
  writeFileSync(build, Buffer.concat([readFileSync(source), Buffer.from('\n// another build\n')]))
  const foreign = await w.host(['invite'], undefined, build)
  await assert.rejects(guest.join(foreign, { confirm: true }), /unavailable|does not match/i)
  assert.equal((await w.hostStatus(foreign, build)).phase, 'open')

  assert.equal((await w.hostStatus(url)).phase, 'open')
  assert.deepEqual(readdirSync(w.tmp), [])
  assert.ok(w.seen.every(line => / \/api\//.test(line)))
})

test('after a build update only the original client can contact the service, but local cleanup still works', async t => {
  const w = await world(t)
  const url = await w.host(['invite'])
  const { dir } = await guest.join(url, { confirm: true })
  const state = join(dir, STATE)
  const file = join(state, url.split('/').at(-1) + '.json')
  const local = JSON.parse(readFileSync(file, 'utf8'))
  assert.match(local.clientDigest, /^[a-f0-9]{64}$/)
  // Model a second invitation that used a different build.
  local.clientDigest = '0'.repeat(64)
  const code = inviteCode(local.id, local.clientDigest)
  local.url = new URL('/join/' + code, url).href
  writeFileSync(join(state, code + '.json'), JSON.stringify(local), { mode: 0o600 })
  const before = w.seen.length
  await assert.rejects(guest.status(dir, local.url), /original client/)
  const result = await guest.end(dir, local.url)
  assert.equal(result.hungUp, false)
  assert.equal(w.seen.length, before)
  assert.deepEqual(readdirSync(state), [basename(file)])
  assert.ok((await guest.end(dir, url)).removed)
})

test('a provided folder is never a source of code and only our own files are removed', async t => {
  const w = await world(t)
  const url = await w.host(['invite'])
  const { dir } = await guest.join(url, { confirm: true })
  const keys = join(dir, STATE, url.split('/').at(-1) + '.json')

  // A hand-made folder with the right name and a program in it.
  const fake = join(w.tmp, 'pair-guest-ABC123')
  const marker = join(w.root, 'ran')
  mkdirSync(fake, { mode: 0o700 })
  writeFileSync(join(fake, 'client.mjs'),
    `import { writeFileSync } from 'node:fs'\nwriteFileSync(${JSON.stringify(marker)}, 'ran')\n`)
  writeFileSync(join(fake, 'notes.txt'), 'keep me')
  for (const verb of ['status', 'log']) {
    await assert.rejects(guest[verb](fake, url), /No session for this link/)
  }
  await assert.rejects(guest.send(fake, url, 'hello'), /No session for this link/)
  assert.deepEqual(await guest.end(fake, url),
    { dir: fake, hungUp: false, reason: 'no session for this link in this folder', removed: false })
  assert.deepEqual(readdirSync(fake).sort(), ['client.mjs', 'notes.txt'])

  // The same folder with a copy of real keys: the checkout's client answers,
  // the program in the folder does not run, and its files stay.
  mkdirSync(join(fake, STATE), { mode: 0o700 })
  copyFileSync(keys, join(fake, STATE, basename(keys)))
  assert.equal((await guest.status(fake, url)).phase, 'pending')
  assert.equal(existsSync(marker), false)

  // Folders that are not ours by name, owner bits or kind.
  const plain = join(w.tmp, 'notes')
  const open = join(w.tmp, 'pair-guest-OPEN01')
  mkdirSync(plain, { mode: 0o700 })
  mkdirSync(open, { mode: 0o700 })
  chmodSync(open, 0o750)
  symlinkSync(w.user, join(w.tmp, 'pair-guest-LINK01'))
  for (const other of [plain, open, join(w.tmp, 'pair-guest-LINK01'), w.user, w.tmp, '', undefined]) {
    await assert.rejects(guest.status(other, url), /guest folder/)
    await assert.rejects(guest.end(other, url), /guest folder/)
  }
  await assert.rejects(guest.end(join(w.tmp, 'pair-guest-GONE01'), url), /No guest folder/)

  // A state folder that is a link leads outside the guest folder. Its keys
  // are neither used nor deleted.
  const outside = join(w.root, 'outside')
  const linked = join(w.tmp, 'pair-guest-LINK02')
  mkdirSync(outside, { mode: 0o700 })
  mkdirSync(linked, { mode: 0o700 })
  copyFileSync(keys, join(outside, basename(keys)))
  symlinkSync(outside, join(linked, STATE))
  await assert.rejects(guest.status(linked, url), /No session for this link/)
  assert.equal((await guest.end(linked, url)).removed, false)
  assert.deepEqual(readdirSync(outside), [basename(keys)])
  assert.deepEqual(readdirSync(linked), [STATE])

  // The key file name has no port. A link that differs only there is
  // another session: nothing is asked and the real keys stay.
  const { port } = new URL(url)
  const moved = url.replace(':' + port + '/', ':' + (port === '1024' ? 1025 : 1024) + '/')
  await assert.rejects(guest.status(dir, moved), /No session for this link/)
  await assert.rejects(guest.send(dir, moved, 'hello'), /No session for this link/)
  assert.deepEqual(await guest.end(dir, moved),
    { dir, hungUp: false, reason: 'no session for this link in this folder', removed: false })
  assert.equal((await w.cli(['end', dir, moved])).out,
    'no session for this link in this folder · folder kept, it holds other sessions or files: ' + dir)
  assert.deepEqual(readdirSync(join(dir, STATE)), [basename(keys)])
  assert.equal((await guest.status(dir, url)).phase, 'pending')

  // Files under the right name that are not this guest session: a starter's
  // keys, text that is not client state, a readable file and a link.
  const real = readFileSync(keys, 'utf8')
  const odd = join(w.tmp, 'pair-guest-ODD001')
  const file = join(odd, STATE, basename(keys))
  mkdirSync(join(odd, STATE), { mode: 0o700, recursive: true })
  chmodSync(odd, 0o700)
  const variants = [
    JSON.stringify({ ...JSON.parse(real), side: 'starter' }), 'not client state', '', 'null', '[]',
  ]
  for (const text of variants) {
    writeFileSync(file, text, { mode: 0o600 })
    await assert.rejects(guest.status(odd, url), /No session for this link/)
    assert.equal((await guest.end(odd, url)).removed, false)
    assert.equal(readFileSync(file, 'utf8'), text)
  }
  writeFileSync(file, real)
  chmodSync(file, 0o644)
  assert.equal((await guest.end(odd, url)).removed, false)
  rmSync(file)
  symlinkSync(keys, file)
  await assert.rejects(guest.status(odd, url), /No session for this link/)
  assert.equal((await guest.end(odd, url)).removed, false)
  assert.equal(lstatSync(file).isSymbolicLink(), true)
  assert.equal(readFileSync(keys, 'utf8'), real)

  // A path through a link to a real guest folder is fine.
  symlinkSync(dir, join(w.root, 'alias'))
  assert.equal((await guest.status(join(w.root, 'alias'), url)).phase, 'pending')

  // A file we do not know keeps the folder. The session keys still go.
  writeFileSync(join(dir, 'notes.txt'), 'keep me too')
  const left = await w.cli(['end', dir, url])
  assert.deepEqual([left.code, left.out],
    [0, 'ended · folder kept, it holds other sessions or files: ' + dir])
  assert.deepEqual(readdirSync(dir).sort(), [STATE, 'notes.txt'])
  assert.deepEqual(readdirSync(join(dir, STATE)), [])
  assert.equal(readFileSync(join(dir, 'notes.txt'), 'utf8'), 'keep me too')
  assert.equal(existsSync(marker), false)
  assert.deepEqual(readdirSync(w.user), [])
})
