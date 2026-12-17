import assert from 'node:assert/strict'
import { execFile, spawn } from 'node:child_process'
import { once } from 'node:events'
import { mkdtempSync, readdirSync, rmSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import test from 'node:test'
import { fileURLToPath } from 'node:url'
import { promisify } from 'node:util'

const script = name => fileURLToPath(new URL(name, import.meta.url))
const node = promisify(execFile)

function fixture(t) {
  const cwd = mkdtempSync(join(tmpdir(), 'pair-walkthrough-'))
  t.after(() => rmSync(cwd, { recursive: true, force: true }))
  // The full walkthrough starts several independent Node processes.
  return { cwd, env: { HOME: cwd, TMPDIR: cwd, PATH: cwd }, timeout: 30000 }
}

test('the scripted walkthrough exchanges both messages and removes both homes', async t => {
  const options = fixture(t)
  const { stdout } = await node(process.execPath, [script('demo.mjs')], options)
  assert.match(stdout, /Connected.*3\.6 seconds.*3,600,000 milliseconds.*Session ended/s)
  assert.deepEqual(readdirSync(options.cwd), [])
})

test('the wake rehearsal waits for input, notifies once and closes without accepting', async t => {
  const options = fixture(t)
  const demo = spawn(process.execPath, [script('demo.mjs'), '--wake', 'claude'], options)
  const closed = once(demo, 'close')
  t.after(() => demo.kill())
  const lines = demo.stdout.setEncoding('utf8')[Symbol.asyncIterator]()
  let output = ''
  async function until(prompt) {
    while (!output.includes(prompt)) {
      const { done, value } = await lines.next()
      assert.ok(!done, 'Demo ended before ' + prompt)
      output += value
    }
  }

  await until('simulate a guest')
  // Check the printed command, but execute only known scripts with isolated paths.
  const [dir] = readdirSync(options.cwd)
  assert.match(dir, /^pair-demo-[a-zA-Z0-9]{6}$/)
  const root = join(options.cwd, dir)
  const command = output.split('\n').find(line => line.startsWith('PAIR_PREVIEW_HOME='))
  const url = command.split(' ').at(-1)
  assert.match(url, /^http:\/\/127\.0\.0\.1:\d+\/join\/[A-Za-z0-9_-]{43}$/)
  assert.equal(command, "PAIR_PREVIEW_HOME='" + root.replaceAll("'", "'\\''") +
    "' node experiments/links/watch.mjs claude " + url)
  const status = async () => JSON.parse((await node(process.execPath, [script('client.mjs'), 'status', url],
    { ...options, env: { ...options.env, HOME: root } })).stdout)
  const watcher = node(process.execPath, [script('watch.mjs'), 'claude', url],
    { ...options, env: { ...options.env, PAIR_PREVIEW_HOME: root } })
  t.after(() => watcher.child.kill())
  assert.equal((await status()).phase, 'open')
  assert.equal(watcher.child.exitCode, null)
  demo.stdin.write('\n')
  await until('close without accepting')
  assert.equal((await watcher).stdout, 'Pair preview · Join request\n')
  const pending = await status()
  assert.equal(pending.phase, 'pending')
  assert.equal(pending.count, 0)
  demo.stdin.write('\n')
  await until('Trial ended without acceptance.')
  assert.deepEqual(await closed, [0, null])
  assert.deepEqual(readdirSync(options.cwd), [])
})
