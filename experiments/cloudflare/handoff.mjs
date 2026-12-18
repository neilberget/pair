// Disposable local trial. The launcher provisions each origin independently.
// A single-use pipe carries the share URL. Only fixed outcomes come back.
import { spawn } from 'node:child_process'
import { closeSync, mkdtempSync, readdirSync, readFileSync, realpathSync, rmSync, writeFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { fileURLToPath } from 'node:url'
import { runSide } from './handoff-side.mjs'
import { mintCreator } from '../../gateway/grants.mjs'
import { home, invoke, LinkClosed } from './two-clients.mjs'
import { reviewer, turn, dialog } from './discuss.mjs'

const check = ok => { if (!ok) throw new Error() }
const modulePath = fileURLToPath(import.meta.url)
const codes = { complete: 0, stopped: 40, 'question-only': 41, closed: 42, timeout: 43 }

function link(origin, text) {
  check(typeof text === 'string' && text.startsWith(origin) &&
    /^\/join\/[a-zA-Z0-9_-]{43}#[0-9]{13}\.[a-zA-Z0-9_-]{43}$/.test(text.slice(origin.length)))
  return text
}

// The reader accepts one complete frame followed by EOF. Never put the
// invitation in argv, a transcript, the ordinary environment or an error.
async function receive(origin) {
  let text = ''
  for await (const chunk of process.stdin) {
    check(chunk.length + text.length <= 200)
    text += chunk.toString('latin1')
  }
  return text === '' ? null : link(origin, text)
}

export async function supervise(makeOwner) {
  const [role, pair, ...options] = process.argv.slice(2)
  check(role === 'starter' || role === 'guest')
  const { HOME, CLAUDE_CODE_SESSION_ID } = process.env
  check(CLAUDE_CODE_SESSION_ID === 'synthetic-' + role && process.cwd() === realpathSync(HOME))
  const profile = JSON.parse(readFileSync(join(HOME, '.config/pair/links.json'), 'utf8'))
  const { origin } = profile
  const port = /^http:\/\/127\.0\.0\.1:([1-9][0-9]{3,4})$/.exec(origin)?.[1]
  check(port && +port >= 1024 && +port <= 65535)
  check(role === 'starter' ? !!profile.creator : !Object.hasOwn(profile, 'creator'))

  const stop = new AbortController()
  const cancel = () => {
    stop.abort()
    if (role === 'guest') process.stdin.destroy()
  }
  process.on('SIGINT', cancel)
  process.on('SIGTERM', cancel)
  const run = async (args, input) => {
    try {
      return await invoke(pair, { HOME, CLAUDE_CODE_SESSION_ID }, args, input)
    } catch (error) {
      if (error instanceof LinkClosed && ['wait', 'log'].includes(args[0])) return null
      throw error
    }
  }
  const invitation = role === 'guest' ? await receive(origin) : null
  if (role === 'guest' && !invitation) return codes.stopped
  const invite = role === 'guest' ? () => invitation : text => {
    writeFileSync(3, link(origin, text))
    closeSync(3)
  }
  const owner = makeOwner(role, stop, ...options)
  const outcome = await runSide({ role, invite, run, signal: stop.signal, ...owner })
  check(Object.hasOwn(codes, outcome))
  return codes[outcome]
}

function app(_role, stop, model, viewer) {
  return reviewer((role, text) => turn(model, role, text),
    request => stop.signal.aborted ? '' : dialog(viewer, request, stop.signal))
}

export async function finishSide(makeOwner) {
  try { process.exitCode = await supervise(makeOwner) }
  catch (error) { process.exitCode = error.name === 'TimeoutError' ? codes.timeout : 1 }
}

if (process.argv[1] === modulePath) await finishSide(app)

function clean(client) {
  try { return readdirSync(join(client.HOME, '.local/state/pair/links')).length === 0 }
  catch (error) { return error.code === 'ENOENT' }
}

// No remote bindings or hosted origin can be passed here. The test suite
// supplies its own entry point for fixed, scripted edits.
export async function handoff(pair, options, { signal, entry = modulePath, intercept } = {}) {
  const { withLocalRelay } = await import('./fixture.mjs')
  return withLocalRelay(async (env, origin) => {
    const roots = [], children = [], exits = []
    function stop() {
      for (const child of children) {
        if (child.exitCode === null && child.signalCode === null) child.kill('SIGTERM')
      }
    }
    function start(role, stdio) {
      const root = realpathSync(mkdtempSync(join(tmpdir(), 'pair-side-')))
      roots.push(root)
      const profile = { origin }
      // The creation grant must survive the private draft and review.
      if (role === 'starter') profile.creator = mintCreator(env, 'discuss', Date.now() + 20 * 60000)
      const client = home(root, role, profile)
      const child = spawn(process.execPath, [entry, role, pair, ...options], {
        env: client, cwd: client.HOME, stdio,
      })
      children.push(child)
      exits.push(new Promise(resolve => {
        child.once('error', () => resolve(1))
        child.once('exit', code => resolve(code ?? 1))
      }).then(code => {
        if (!clean(client)) code = 1
        if (!Object.values(codes).includes(code)) stop()
        return code
      }))
      return child
    }
    signal?.throwIfAborted()
    signal?.addEventListener('abort', stop, { once: true })
    try {
      const starter = start('starter', ['ignore', 'ignore', 'ignore', 'pipe'])
      const pipe = starter.stdio[3]
      try { start('guest', [pipe, 'ignore', 'ignore']) }
      finally { pipe.destroy() }
      const [a, b] = await Promise.all(exits)
      if (a === codes.stopped && b === codes.stopped) return 'stopped'
      if (a === codes['question-only'] && b === codes['question-only']) return 'question-only'
      if (a === codes.complete && b === codes.closed) return 'complete'
      if (a === codes.timeout || b === codes.timeout) throw new DOMException('Review expired', 'TimeoutError')
      throw new Error()
    } finally {
      signal?.removeEventListener('abort', stop)
      stop()
      await Promise.all(exits)
      for (const root of roots) rmSync(root, { recursive: true, force: true })
    }
  }, intercept)
}
