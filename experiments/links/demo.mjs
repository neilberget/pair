// Local walkthrough. The two approvals are simulated, never supplied on
// behalf of real owners. All state and traffic stay on this computer.
import assert from 'node:assert/strict'
import { spawn } from 'node:child_process'
import { once } from 'node:events'
import { mkdtempSync, rmSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { createInterface } from 'node:readline/promises'
import { fileURLToPath } from 'node:url'
import { start } from './serve.mjs'
import { run } from './client.mjs'
import * as guest from './guest.mjs'
import { waitForGuest } from './pending.mjs'

const args = process.argv.slice(2)
const [mode, agent] = args
if (!(args.length === 0 || (mode === '--page' && args.length === 1) ||
    (mode === '--wake' && args.length === 2 && ['codex', 'claude', 'antigravity'].includes(agent)))) {
  console.error('Usage: node experiments/links/demo.mjs [--page | --wake codex|claude|antigravity]')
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

async function walkthrough(url) {
  const guide = await fetch(url, { redirect: 'error', signal: AbortSignal.timeout(4000) })
  assert.equal(guide.status, 200)
  assert.ok((await guide.text()).includes('guest.mjs join URL --confirm'))
  assert.equal(JSON.parse(await run(['status', url])).phase, 'open')
  console.log('Guest    · Use a temporary trusted client and join?  Yes (scripted)')
  const [ready, { dir }] = await Promise.all([
    waitForGuest(url, { timeoutMs: 5000 }),
    guest.join(url, { confirm: true }),
  ])
  assert.equal(ready, true)
  const pending = JSON.parse(await run(['status', url]))
  assert.equal(pending.phase, 'pending')
  assert.equal(pending.guest.name, 'Guest')
  console.log('Starter  · Guest would like to join. Accept?  Yes (scripted)')
  await run(['accept', url, pending.guest.key, '--confirm'])
  assert.equal((await guest.status(dir, url)).phase, 'connected')
  console.log('Pair     · Connected')
  await guest.send(dir, url, 'Our timer expires after 3.6 seconds. We expected an hour.')
  const [message] = JSON.parse(await run(['log', url]))
  assert.equal(message.side, 'guest')
  console.log('Guest    · ' + message.text)
  await send(url, 'Check the units. A one-hour timer needs 3,600,000 milliseconds.')
  const [, reply] = await guest.log(dir, url)
  assert.equal(reply.side, 'starter')
  console.log('Starter  · ' + reply.text)
  await run(['end', url])
  assert.ok((await guest.end(dir, url)).removed)
  console.log('Pair     · Session ended. The link is closed.')
}

try {
  const url = await run(['invite'])
  if (mode === '--wake') {
    await wakeTrial(url)
  } else {
    console.log('Starter  · ' + url)
    if (mode === '--page') {
      console.log('Local invitation page only. No requests will be accepted. Ctrl-C closes it.')
      setTimeout(() => service.close(), 600000).unref()
      await once(service, 'close')
    } else {
      await walkthrough(url)
    }
  }
} finally {
  service.close()
  service.closeAllConnections()
}
