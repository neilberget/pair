import assert from 'node:assert/strict'
import { execFile } from 'node:child_process'
import { randomBytes } from 'node:crypto'
import { once } from 'node:events'
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import test from 'node:test'
import { fileURLToPath } from 'node:url'
import { promisify } from 'node:util'
import { run, stateDir } from './client.mjs'
import { createPreview } from './serve.mjs'

const client = fileURLToPath(new URL('./client.mjs', import.meta.url))

async function fixture(t) {
  const previous = process.env.HOME
  const root = mkdtempSync(join(tmpdir(), 'pair-wait-'))
  const credential = randomBytes(32).toString('base64url')
  let now = Date.now()
  const service = createPreview(credential, { now: () => now })
  t.after(() => {
    service.close()
    service.closeAllConnections()
    if (previous === undefined) delete process.env.HOME
    else process.env.HOME = previous
    rmSync(root, { recursive: true, force: true })
  })
  const user = role => {
    const cwd = join(root, role)
    mkdirSync(cwd, { mode: 0o700 })
    return cwd
  }
  const starter = user('starter')
  const other = user('guest')
  process.env.HOME = starter
  service.listen(0, '127.0.0.1')
  await once(service, 'listening')
  const origin = 'http://127.0.0.1:' + service.address().port
  writeFileSync(join(stateDir(), 'starter.json'), JSON.stringify({ origin, credential }), { mode: 0o600 })

  // Run the actual guest in a separate process with no inherited agent state.
  async function cli(cwd, args, input = '') {
    const result = promisify(execFile)(process.execPath, [client, ...args],
      { cwd, env: { HOME: cwd }, timeout: 15000 })
    result.child.stdin.end(input)
    const { stderr, stdout } = await result
    assert.equal(stderr, '')
    return stdout
  }
  const guest = (args, input) => cli(other, args, input)
  const request = url => guest(['join', url, '--name', 'Guest', '--confirm'])
  const status = async url => JSON.parse(await run(['status', url]))
  const accept = async url => run(['accept', url, (await status(url)).guest.key, '--confirm'])
  return { service, request, guest, status, accept, expire: () => { now += 600000 },
    send: (url, text) => cli(starter, ['send', url], text) }
}

test('wait requires a known session, a join request and a bounded decimal timeout', async t => {
  const { guest, status, service } = await fixture(t)
  const url = await run(['invite'])
  await assert.rejects(guest(['wait', url]), { code: 1, stdout: '' })
  await assert.rejects(run(['wait', url]), /join request/)
  let requests = 0
  service.on('request', () => requests++)
  for (const args of [['0'], ['60001'], ['-1'], [''], ['1.5'], ['1e2'], ['10', '20']]) {
    await assert.rejects(run(['wait', url, ...args]), /wait URL/)
  }
  assert.equal(requests, 0)
  assert.equal((await status(url)).phase, 'open')
})

test('guest waits through approval and the first question, starter needs a real reply', async t => {
  const { service, request, guest, status, accept, send } = await fixture(t)
  const url = await run(['invite'])
  await request(url)
  const pending = await status(url)
  assert.equal(await guest(['wait', url, '500']), 'pending\n')
  assert.deepEqual(await status(url), pending)

  // Observe the first GET before approving. A one-shot status check would miss this exchange.
  const first = once(service, 'request', { signal: AbortSignal.timeout(10000) })
  const [output] = await Promise.all([guest(['wait', url]), first.then(async ([req]) => {
    assert.equal(req.method, 'GET')
    await accept(url)
    assert.equal(await run(['wait', url, '500']), 'connected')
    await send(url, 'What is six times seven?')
  })])
  assert.equal(output, 'ready\n')
  assert.equal(await run(['wait', url, '500']), 'connected')
  assert.equal((await status(url)).count, 1)

  await guest(['send', url], '42')
  const log = await run(['log', url])
  assert.equal(await run(['wait', url, '60000']), 'ready')
  assert.equal(await guest(['wait', url]), 'ready\n')
  assert.equal(await run(['log', url]), log)
  assert.equal((await status(url)).count, 2)
})

test('withdrawal during a wait and expiry of a pending link both report closed', async t => {
  const { service, request, guest, expire } = await fixture(t)
  const url = await run(['invite'])
  await request(url)
  const first = once(service, 'request', { signal: AbortSignal.timeout(10000) })
  const [output] = await Promise.all([guest(['wait', url]), first.then(() => run(['end', url]))])
  assert.equal(output, 'closed\n')
  const next = await run(['invite'])
  await request(next)
  expire()
  assert.equal(await guest(['wait', next]), 'closed\n')
})

test('cancelled waits do not affect consent, and corrupt incoming text cannot signal ready', async t => {
  const { service, request, guest, accept, status } = await fixture(t)
  const url = await run(['invite'])
  await request(url)
  const controller = new AbortController()
  service.once('request', () => controller.abort())
  await assert.rejects(run(['wait', url], { signal: controller.signal }), { name: 'AbortError' })
  assert.equal((await status(url)).phase, 'pending')
  await accept(url)
  await guest(['send', url], 'Private test question')

  // Damage one encrypted response while leaving the actual broker log intact.
  service.prependOnceListener('request', (_, res) => {
    const end = res.end.bind(res)
    res.end = text => {
      const reply = JSON.parse(text)
      const box = Buffer.from(reply.messages[0].box, 'base64url')
      box[box.length - 1] ^= 1
      reply.messages[0].box = box.toString('base64url')
      return end(JSON.stringify(reply))
    }
  })
  await assert.rejects(run(['wait', url]))
  assert.equal(await run(['wait', url]), 'ready')
})
