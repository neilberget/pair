// Local walkthrough with two disposable homes. The prompts and answers
// are scripted. The HTTP requests and two copies of the client are real.
import assert from 'node:assert/strict'
import { spawn } from 'node:child_process'
import { createHash } from 'node:crypto'
import { once } from 'node:events'
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { fileURLToPath } from 'node:url'
import { start } from './serve.mjs'
import { run } from './client.mjs'

const root = mkdtempSync(join(tmpdir(), 'pair-demo-'))
process.once('exit', () => rmSync(root, { recursive: true, force: true }))
process.once('SIGINT', () => process.exit(130))
process.once('SIGTERM', () => process.exit(143))
const guestHome = join(root, 'guest')
mkdirSync(guestHome, { mode: 0o700 })
process.env.HOME = root
const { service } = await start()
const file = join(guestHome, 'client.mjs')

async function command(home, script, args, input = '') {
  const child = spawn(process.execPath, [script, ...args], {
    env: { HOME: home }, cwd: home, stdio: ['pipe', 'pipe', 'inherit'],
  })
  let text = ''
  child.stdout.on('data', part => { text += part })
  child.stdin.end(input)
  const [code] = await once(child, 'close')
  assert.equal(code, 0)
  return text.trim()
}

async function walkthrough(url) {
  const guest = (args, input) => command(guestHome, file, args, input)
  const { origin, pathname } = new URL(url)
  const fetchLocal = async path => {
    const response = await fetch(origin + path, { redirect: 'error', signal: AbortSignal.timeout(4000) })
    assert.equal(response.status, 200)
    return response
  }
  const guide = await (await fetchLocal(pathname)).text()
  const key = guide.match(/Starter public key\s+([A-Za-z0-9_-]{43})/)[1]
  console.log('Guest    · Install the temporary client and join?  Yes (scripted)')
  const bytes = Buffer.from(await (await fetchLocal('/client.mjs')).arrayBuffer())
  const hash = createHash('sha256').update(bytes).digest('hex')
  const code = createHash('sha256').update(key + '.' + hash).digest('base64url')
  assert.equal(pathname, '/join/' + code)
  assert.ok(bytes.equals(readFileSync(new URL('./client.mjs', import.meta.url))))
  writeFileSync(file, bytes, { flag: 'wx', mode: 0o600 })
  await guest(['join', url, '--name', 'Guest', '--confirm'])
  const pending = JSON.parse(await run(['status', url]))
  assert.equal(pending.phase, 'pending')
  assert.equal(pending.guest.name, 'Guest')
  console.log('Starter  · Guest would like to join. Accept?  Yes (scripted)')
  await run(['accept', url, pending.guest.key, '--confirm'])
  assert.equal(JSON.parse(await guest(['status', url])).phase, 'connected')
  console.log('Pair     · Connected')
  await guest(['send', url], 'Our timer expires after 3.6 seconds. We expected an hour.')
  const [message] = JSON.parse(await run(['log', url]))
  assert.equal(message.side, 'guest')
  console.log('Guest    · ' + message.text)
  await command(root, fileURLToPath(new URL('./client.mjs', import.meta.url)), ['send', url],
    'Check the units. A one-hour timer needs 3,600,000 milliseconds.')
  const [, reply] = JSON.parse(await guest(['log', url]))
  assert.equal(reply.side, 'starter')
  console.log('Starter  · ' + reply.text)
  await run(['end', url])
  console.log('Pair     · Session ended. The link is closed.')
}

try {
  const url = await run(['invite'])
  console.log('Starter  · ' + url)
  if (process.argv.includes('--page')) {
    console.log('Local invitation page only. No requests will be accepted. Ctrl-C closes it.')
    setTimeout(() => service.close(), 600000).unref()
    await once(service, 'close')
  } else {
    await walkthrough(url)
  }
} finally {
  service.close()
  service.closeAllConnections()
}
