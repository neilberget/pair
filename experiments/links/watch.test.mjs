import assert from 'node:assert/strict'
import { execFile } from 'node:child_process'
import { randomBytes, randomUUID } from 'node:crypto'
import { once } from 'node:events'
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import test from 'node:test'
import { setTimeout as delay } from 'node:timers/promises'
import { fileURLToPath } from 'node:url'
import { promisify } from 'node:util'
import { createPreview } from './serve.mjs'

const client = fileURLToPath(new URL('./client.mjs', import.meta.url))
const watcher = fileURLToPath(new URL('./watch.mjs', import.meta.url))
const notice = 'Pair preview · Join request'

async function fixture(t) {
  const home = mkdtempSync(join(tmpdir(), 'pair-watch-'))
  const starter = join(home, 'starter')
  const guest = join(home, 'guest')
  const state = join(starter, '.pair-link-preview')
  mkdirSync(state, { mode: 0o700, recursive: true })
  mkdirSync(guest, { mode: 0o700 })
  const credential = randomBytes(32).toString('base64url')
  const service = createPreview(credential)
  t.after(() => {
    service.close()
    service.closeAllConnections()
    rmSync(home, { recursive: true, force: true })
  })
  service.listen(0, '127.0.0.1')
  await once(service, 'listening')
  const origin = 'http://127.0.0.1:' + service.address().port
  writeFileSync(join(state, 'starter.json'), JSON.stringify({ origin, credential }), { mode: 0o600 })

  // The only command on PATH is a fixture. Never inherit a real session.
  const thread = randomUUID()
  const record = join(home, 'record')
  writeFileSync(join(home, 'codex'), `#!/bin/sh
printf '%s\\n' "$HOME" "$@" >> "$RECORD"
: > "$RECORD.done"
echo 'queue output must stay private'
exit "$RESULT"
`, { mode: 0o700 })
  function run(args, env = {}) {
    return promisify(execFile)(process.execPath, args, {
      cwd: home, timeout: 6000, env: { HOME: home, PATH: home, RECORD: record, RESULT: '0',
        CODEX_THREAD_ID: thread, PAIR_PREVIEW_HOME: starter, ...env },
    })
  }
  const host = (...args) => run([client, ...args], { HOME: starter })
  const invite = async () => (await host('invite')).stdout.trim()
  const request = url => run([client, 'join', url, '--name', 'Do not print', '--confirm'], { HOME: guest })
  return { run, home, starter, guest, thread, record, host, invite, request }
}

test('help describes a notice without registering a watcher', async () => {
  const { stdout } = await promisify(execFile)(process.execPath, [watcher, '--help'], { env: {} })
  assert.ok(stdout.includes('PAIR_PREVIEW_HOME'))
  assert.ok(stdout.includes(notice))
})

test('monitors emit only the fixed line and exit once, even with overlapping watches', async t => {
  const { run, invite, request, host, record } = await fixture(t)
  for (const agent of ['claude', 'antigravity']) {
    const url = await invite()
    await request(url)
    const listen = () => run([watcher, agent, url], { CODEX_THREAD_ID: '' })
    const events = await Promise.all([listen(), listen()])
    assert.equal(events.map(event => event.stdout).join(''), notice + '\n')
    for (const event of events) assert.equal(event.stderr, '')
    assert.equal(JSON.parse((await host('status', url)).stdout).phase, 'pending')
  }
  assert.equal(existsSync(record), false)
})

test('Codex launcher exits before a guest joins and the worker queues only to its own thread', async t => {
  const { run, home, invite, request, record, thread, host } = await fixture(t)
  const url = await invite()
  const launch = await run([watcher, 'codex', url])
  assert.equal(launch.stdout + launch.stderr, '')
  assert.equal(existsSync(record), false)
  await request(url)
  const deadline = Date.now() + 4500
  while (!existsSync(record + '.done') && Date.now() < deadline) await delay(25)
  assert.equal(readFileSync(record, 'utf8'), [home, 'queue', '--thread=' + thread,
    '--message=' + notice, ''].join('\n'))
  assert.equal(JSON.parse((await host('status', url)).stdout).phase, 'pending')
})

test('invalid targets, non-local links and unknown starter state fail before registration', async t => {
  const { run, invite, request, record, guest, host } = await fixture(t)
  const url = await invite()
  await request(url)
  for (const [args, env] of [
    [['codex', url, '--thread=' + randomUUID()]],
    [['codex', url], { CODEX_THREAD_ID: '' }],
    [['codex', url], { CODEX_THREAD_ID: 'invalid\n--message=foo' }],
    [['codex', url], { PATH: guest }],
    [['codex', url], { PAIR_PREVIEW_HOME: guest }],
    [['codex', url], { PAIR_PREVIEW_HOME: '.' }],
    [['codex', url.replace('127.0.0.1', 'localhost')]],
    [['unknown', url]],
  ]) {
    await assert.rejects(run([watcher, ...args], env), { code: 1, stdout: '' })
  }
  await host('end', url)
  await assert.rejects(run([watcher, 'codex', url]), { code: 1, stdout: '' })
  assert.equal((await run([watcher, 'antigravity', url])).stdout, '')
  assert.equal(existsSync(record), false)
})

test('an unconfirmed queue attempt is never retried, including by a new monitor', async t => {
  const { run, invite, request, record, starter } = await fixture(t)
  const url = await invite()
  await request(url)
  const source = `import { watch } from '${new URL('./watch.mjs', import.meta.url).href}'
    await watch('codex', process.env.LINK)`
  await assert.rejects(run(['--input-type=module', '--eval', source], {
    HOME: starter, RESULT: '4', LINK: url,
  }), { code: 1, stdout: '', stderr: /Codex delivery unconfirmed/ })
  assert.equal((await run([watcher, 'claude', url])).stdout, '')
  assert.ok(readFileSync(record, 'utf8').includes('--message=' + notice))
})
