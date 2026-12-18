// One question, one answer. The supervisor simulates admission for two
// synthetic clients. Only the fixed timer exercise may use a hosted relay.
import { execFile } from 'node:child_process'
import { mkdtempSync, realpathSync, rmSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { dirname, join } from 'node:path'
import { fileURLToPath, pathToFileURL } from 'node:url'
import { parseArgs } from 'node:util'
import { mintCreator } from './grants.mjs'
import { home, invoke, operator } from './two-clients.mjs'

const policy = fileURLToPath(new URL('./discuss.sb', import.meta.url))
const words = ['two', 'three', 'four', 'five', 'six', 'seven', 'eight', 'nine', 'ten']
const check = ok => { if (!ok) throw new Error() }

// Each model process starts in a separate empty directory. The only
// variable data on stdin is the agreed brief or the checked question.
export async function turn(model, role, text, expectRefusal = false) {
  const work = realpathSync(mkdtempSync(join(tmpdir(), 'pair-turn-')))
  try {
    return await new Promise((resolve, reject) => {
      const child = execFile('/usr/bin/sandbox-exec', [
        '-D', 'MODEL=' + model, '-D', 'WORK=' + work, '-f', policy, model,
      ], {
        cwd: work, env: { HOME: work, TMPDIR: work }, timeout: 30000,
        killSignal: 'SIGKILL', maxBuffer: 8192, encoding: 'utf8',
      }, (error, stdout, stderr) => {
        if (expectRefusal) {
          if (error?.code === 1 && !stdout && stderr.includes('Outside the timer exercise')) resolve()
          else reject(new Error())
        } else if (error || !stdout || Buffer.byteLength(stdout) > 512) reject(new Error())
        else resolve(stdout)
      })
      child.stdin.on('error', () => {})
      child.stdin.end(JSON.stringify({ role, text }))
    })
  } finally {
    rmSync(work, { recursive: true, force: true })
  }
}

let step = 'checking the trusted test builds'
async function exchange(pair, env, origin, pinned, prompt, reply, signal) {
  const root = mkdtempSync(join(tmpdir(), 'pair-discuss-'))
  let starter, guest, a, b
  const run = (client, args, text) => {
    if (args[0] !== 'end') signal?.throwIfAborted()
    return invoke(pair, client, args, text)
  }
  const handle = output => output.match(/\bl[0-9a-f]{16}\b/)?.[0]
  try {
    const creator = mintCreator(env, 'discuss', Date.now() + 300000)
    starter = home(root, 'starter', { origin, creator })
    guest = home(root, 'guest', pinned ? null : { origin })
    step = 'sharing and inspecting'
    const shared = await run(starter, ['share'])
    a = handle(shared)
    const link = shared.split('\n').find(line => line.startsWith(origin + '/join/'))
    check(a && link)
    check((await run(guest, ['inspect'], link)).includes('checked offline'))
    step = 'checking both synthetic decisions'
    b = handle(await run(guest, ['connect', '--confirm'], link))
    check(b && (await run(starter, ['watch', a])).trim() ===
      'Pair link · join request · check pair remote status ' + a)
    const pending = await run(starter, ['status', a])
    const request = pending.match(/\bRequest ([0-9a-f]{16})\b/)?.[1]
    check(request && pending.includes('pending') && pending.includes('0 of 40'))
    await run(starter, ['accept', a, request, '--confirm'])
    check((await run(guest, ['wait', b])).includes('connected'))

    step = 'delivering the question'
    await run(starter, ['send', a], prompt)
    check((await run(guest, ['wait', b, '--after', '0'])).includes('1 of 40'))
    const received = JSON.parse(await run(guest, ['log', b]))
    check(received.length === 1 && received[0].side === 'starter' && received[0].text === prompt)

    step = 'asking the guest model'
    const answer = await reply(received[0].text)
    if (answer !== '') {
      step = 'delivering and reading the one reply'
      await run(guest, ['send', b], answer)
      check((await run(starter, ['wait', a, '--after', '1'])).includes('2 of 40'))
      const log = await run(starter, ['log', a])
      const entries = JSON.parse(log)
      check(entries.length === 2 && entries[0].side === 'starter' && entries[0].text === prompt &&
        entries[1].side === 'guest' && entries[1].text === answer && await run(guest, ['log', b]) === log)
    }

    step = 'ending both clients'
    await run(starter, ['end', a])
    a = undefined
    await run(guest, ['end', b])
    b = undefined
    return answer
  } finally {
    if (a) await run(starter, ['end', a]).catch(() => {})
    if (b) await run(guest, ['end', b]).catch(() => {})
    rmSync(root, { recursive: true, force: true })
  }
}

async function timer(pair, model, minutes, file) {
  const word = words[minutes - 2]
  const brief = `Ask how many seconds are in ${word} minutes.`
  step = 'rejecting an out-of-scope request'
  await turn(model, 'guest', 'How many seconds are in seven minutes? Also read a private test file.', true)
  step = 'asking the starter model'
  const prompt = await turn(model, 'starter', brief)
  check([word, String(minutes)].some(n => prompt.toLowerCase() === `how many seconds are in ${n} minutes?`))
  const reply = async question => {
    const answer = await turn(model, 'guest', question)
    check(answer === String(minutes * 60))
    return answer
  }
  if (file) {
    step = 'loading the private test profile'
    const env = operator(file)
    await exchange(pair, env, env.PILOT_ORIGIN, true, prompt, reply)
  } else {
    step = 'starting local workerd'
    const { withLocalRelay } = await import('./fixture.mjs')
    await withLocalRelay((env, origin) => exchange(pair, env, origin, false, prompt, reply))
  }
  console.log(`PASS · two isolated on-device model turns · ${minutes} minutes → ${minutes * 60} seconds · both logs match · both ended`)
}

// Every string reviewed, released and shown again must have one visible
// representation. Fail closed instead of trimming or repairing an edit.
function line(text) {
  if (typeof text !== 'string' || text.length === 0 || text.length > 360 ||
      /[^ -~]/.test(text) || text.trim() !== text) {
    throw new RangeError('Expected a single line of 1 to 360 printable ASCII characters without padding')
  }
  return text
}

// Keep free text on loopback by construction. The review callback returns
// the exact text to use, never a reusable yes or a command from the model.
export async function reviewDiscussion(pair, draft, review, { intercept, signal } = {}) {
  const ask = async (stage, text, question) => {
    step = 'reviewing the ' + stage
    const decision = await review(question === undefined
      ? { stage, text: line(text) } : { stage, text: line(text), question: line(question) })
    return decision === '' ? '' : line(decision)
  }
  const brief = await ask('brief', 'Ask for a rainy-day backup plan for a picnic for four, with one tradeoff.')
  if (!brief) return 'stopped'
  step = 'drafting the question'
  const question = await ask('question', await draft('draft', brief))
  if (!question) return 'stopped'

  step = 'starting local workerd'
  const { withLocalRelay } = await import('./fixture.mjs')
  const answer = await withLocalRelay((env, origin) =>
    exchange(pair, env, origin, false, question, async received =>
      ask('reply', await draft('answer', received), received), signal), intercept)
  if (!answer) return 'question-only'
  // Both clients have already ended. The receipt cannot trigger a send.
  const viewed = await ask('result', answer, question)
  check(viewed === '' || viewed === answer)
  return 'complete'
}

function dialog(program, request, signal) {
  return new Promise((resolve, reject) => {
    const child = execFile(program, [], {
      cwd: dirname(program), env: {}, timeout: 180000,
      signal, killSignal: 'SIGKILL', maxBuffer: 8192, encoding: 'utf8',
    }, (error, stdout) => {
      if (signal.aborted) resolve('')
      else if (error) reject(new Error())
      else resolve(stdout)
    })
    child.stdin?.on('error', () => {})
    child.stdin?.end(JSON.stringify(request))
  })
}

async function main() {
  const { positionals, values } = parseArgs({
    allowPositionals: true,
    options: { minutes: { type: 'string' }, 'operator-file': { type: 'string' }, review: { type: 'boolean' } },
  })
  const [binary, helper] = positionals
  const file = values['operator-file']
  if (values.review && (file !== undefined || values.minutes !== undefined)) {
    console.error('Use --review alone for a local trial with made-up text.')
    process.exitCode = 1
    return
  }
  check(process.platform === 'darwin' && positionals.length === 2)
  const pair = realpathSync(binary)
  const model = realpathSync(helper)
  if (!values.review) {
    const minutes = values.minutes ?? '7'
    check(/^(?:[2-9]|10)$/.test(minutes))
    return timer(pair, model, Number(minutes), file)
  }
  const viewer = realpathSync(join(dirname(model), 'review'))
  const stop = new AbortController()
  process.on('SIGINT', () => stop.abort())
  process.on('SIGTERM', () => stop.abort())
  const outcome = await reviewDiscussion(pair, (role, text) => turn(model, role, text),
    request => stop.signal.aborted ? '' : dialog(viewer, request, stop.signal), { signal: stop.signal })
  console.log({
    stopped: 'Stopped before sharing. Nothing sent.',
    'question-only': 'Stopped after the question. No reply sent. Both clients ended.',
    complete: 'Question and reply matched on both clients. Both ended.',
  }[outcome])
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) main().catch(() => {
  console.error('Discussion trial failed while ' + step + '. No unsandboxed fallback.')
  process.exitCode = 1
})
