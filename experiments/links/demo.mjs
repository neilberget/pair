// Local walkthrough. The two approvals are simulated, never supplied on
// behalf of real owners. All state and traffic stay on this computer.
import assert from 'node:assert/strict'
import { execFile, spawn } from 'node:child_process'
import { once } from 'node:events'
import { mkdirSync, mkdtempSync, readdirSync, rmSync, writeFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { createInterface } from 'node:readline/promises'
import { fileURLToPath } from 'node:url'
import { setTimeout as delay } from 'node:timers/promises'
import { promisify } from 'node:util'
import { publish } from './publisher.mjs'
import { fetchRelease } from './fetch-release.mjs'
import { start } from './serve.mjs'
import { run } from './client.mjs'
import * as guest from './guest.mjs'
import { waitForGuest } from './pending.mjs'

const args = process.argv.slice(2)
const [mode, agent] = args
if (!(args.length === 0 || (['--page', '--guest'].includes(mode) && args.length === 1) ||
    (mode === '--wake' && args.length === 2 && ['codex', 'claude', 'antigravity'].includes(agent)))) {
  console.error('Usage: node experiments/links/demo.mjs [--page | --guest | --wake codex|claude|antigravity]')
  process.exit(1)
}
const root = mkdtempSync(join(tmpdir(), 'pair-demo-'))
process.once('exit', () => rmSync(root, { recursive: true, force: true }))
process.once('SIGINT', () => process.exit(130))
process.once('SIGTERM', () => process.exit(143))
process.env.HOME = root
process.env.TMPDIR = root
const { service } = await start()

async function send(url, input) {
  const child = spawn(process.execPath, [fileURLToPath(new URL('./client.mjs', import.meta.url)), 'send', url], {
    env: { HOME: root }, cwd: root, stdio: ['pipe', 'ignore', 'inherit'],
  })
  child.stdin.end(input)
  const [code] = await once(child, 'close')
  assert.equal(code, 0)
}

// A real agent runs the printed command in its own harness. The driver
// independently controls when the synthetic request arrives. No approval,
// conversation or guest text is sent to the agent being measured.
async function wakeTrial(url) {
  const terminal = createInterface({ input: process.stdin, output: process.stdout })
  terminal.once('SIGINT', () => process.exit(130))
  terminal.once('close', () => process.exit(1))
  const quote = value => "'" + value.replaceAll("'", "'\\''") + "'"
  const timer = setTimeout(() => process.exit(1), 600_000).unref()
  try {
    console.log('Use a disposable starter agent in this checkout. Run the following in its own session.')
    console.log('PAIR_PREVIEW_HOME=' + quote(root) + ' node experiments/links/watch.mjs ' + agent + ' ' + url)
    await terminal.question('Once that agent is idle, press Enter here to simulate a guest. ')
    const before = Date.now()
    const { dir } = await guest.join(url, { confirm: true })
    const pending = JSON.parse(await run(['status', url]))
    assert.equal(pending.phase, 'pending')
    console.log('Pending at ' + new Date().toISOString() + ' · local join took ' + (Date.now() - before) + ' ms')
    await terminal.question('Observe the agent for one join notice. Press Enter here to close without accepting. ')
    await run(['end', url])
    assert.ok((await guest.end(dir, url)).removed)
    console.log('Trial ended without acceptance.')
  } finally {
    clearTimeout(timer)
    terminal.removeAllListeners('close')
    terminal.close()
  }
}

// The controller plays the starter for a single synthetic timer question.
// Never pass free-form input from a guest to a tool or print it in a terminal.
const question = 'Our JS timer expires after 3.6 seconds. We expected an hour. ' +
  'The API returned 3600 seconds. What number of milliseconds goes into the timer?'
const answer = 'A one-hour timer needs 3,600,000 milliseconds.'

async function starter(url, external) {
  const pending = await waitForGuest(url, { timeoutMs: external ? 600000 : 15000 })
  assert.equal(pending, true, 'No guest request arrived')
  const request = JSON.parse(await run(['status', url]))
  assert.equal(request.phase, 'pending')
  assert.equal(request.guest.name, 'Guest')
  console.log('Starter  · Guest would like to join. Accept?  Yes (scripted)')
  await delay(750)
  await run(['accept', url, request.guest.key, '--confirm'])
  console.log('Pair     · Connected')
  await delay(750)
  await send(url, question)
  console.log('Starter  · ' + question)
  const start = Date.now()
  const result = await run(['wait', url, '60000'])
  assert.equal(result, 'ready', 'No verified guest reply in 60 seconds')
  const [, reply] = JSON.parse(await run(['log', url]))
  assert.equal(reply?.side, 'guest')
  if (external) {
    const correct = /(?:^|[^0-9])3600000(?:[^0-9]|$)/.test(reply.text.replaceAll(',', ''))
    console.log('Guest    · Encrypted reply received in ' + (Date.now() - start) +
      ' ms. Expected timer value ' + (correct ? 'present.' : 'missing.'))
  } else {
    assert.ok(reply.text === answer)
    console.log('Guest    · ' + answer)
  }
  await run(['end', url])
  console.log('Pair     · Session ended. The link is closed.')
}

async function freshGuest(url, home, pin) {
  assert.deepEqual(readdirSync(home), [])
  console.log('Guest    · Get a verified temporary client and join?  Yes (scripted)')
  const dir = await fetchRelease({ ...pin, confirm: true, parent: home })
  console.log('Guest    · Verified the two-file release against the independent test record.')
  const invoke = async (args, input = '') => {
    const child = promisify(execFile)(process.execPath, ['guest.mjs', ...args], {
      cwd: dir, env: { HOME: home, TMPDIR: home }, timeout: 40000,
    })
    child.child.stdin.end(input)
    return (await child).stdout.trim()
  }
  const joined = await invoke(['join', url, '--confirm', '--wait'])
  assert.match(joined, /ready/i)
  const states = readdirSync(home).filter(name => name.startsWith('pair-guest-'))
  assert.equal(states.length, 1)
  const state = join(home, states[0])
  assert.ok(joined.includes(state))
  const [first] = JSON.parse(await invoke(['log', state, url]))
  assert.equal(first.side, 'starter')
  assert.ok(first.text === question)
  await invoke(['send', state, url], answer)
  return async () => {
    await invoke(['end', state, url])
    rmSync(dir, { recursive: true, force: true })
    assert.deepEqual(readdirSync(home), [])
  }
}

async function walkthrough(url, external) {
  const guide = await fetch(url, { redirect: 'error', signal: AbortSignal.timeout(4000) })
  assert.equal(guide.status, 200)
  const text = await guide.text()
  assert.ok(text.includes('guest.mjs join URL --confirm --wait'))
  assert.equal(JSON.parse(await run(['status', url])).phase, 'open')
  const home = join(root, 'guest')
  mkdirSync(home, { mode: 0o700 })
  const publisher = await publish()
  try {
    // Only the test supervisor provides the release record to the guest.
    const pin = { url: publisher.url, sha256: publisher.sha256 }
    assert.notEqual(new URL(pin.url).origin, new URL(url).origin)
    assert.ok(!text.includes(pin.url) && !text.includes(pin.sha256))
    if (external) {
      const record = join(home, 'release.json')
      writeFileSync(record, JSON.stringify(pin), { mode: 0o600, flag: 'wx' })
      console.log('Supervised test only. The starter accepts one synthetic Guest and asks about a timer.')
      console.log('Test supervisor · Independent release record for the guest: ' + record)
      console.log('Share link · ' + url)
      await starter(url, true)
    } else {
      const [, cleanup] = await Promise.all([starter(url, false), freshGuest(url, home, pin)])
      await cleanup()
    }
  } finally {
    publisher.service.close()
    publisher.service.closeAllConnections()
  }
}

try {
  const url = await run(['invite'])
  if (mode === '--wake') {
    await wakeTrial(url)
  } else {
    if (mode !== '--guest') console.log('Starter  · ' + url)
    if (mode === '--page') {
      console.log('Local invitation page only. No requests will be accepted. Ctrl-C closes it.')
      setTimeout(() => service.close(), 600000).unref()
      await once(service, 'close')
    } else {
      await walkthrough(url, mode === '--guest')
    }
  }
} finally {
  service.close()
  service.closeAllConnections()
}
