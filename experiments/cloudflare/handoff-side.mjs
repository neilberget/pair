// One synthetic client per process. The launcher pins the loopback origin
// and passes only the invitation between the two supervisors.
import { line } from './discuss.mjs'

const check = ok => { if (!ok) throw new Error() }

function readLog(output, count) {
  let entries
  try { entries = JSON.parse(output) } catch { throw new Error() }
  check(Array.isArray(entries) && entries.length === count)
  return entries.map((entry, index) => {
    check(entry?.side === (index === 0 ? 'starter' : 'guest'))
    return line(entry.text)
  })
}

export async function runSide({ role, run, invite, prepare, respond, receipt, signal }) {
  let handle, question, answer
  const call = (args, input) => {
    signal.throwIfAborted()
    return run(args, input)
  }
  const wait = async after => {
    const args = ['wait', handle]
    if (after !== undefined) args.push('--after', String(after))
    // Native waits last 30 seconds. Allow a model turn and three minutes
    // of review. Only a normal timeout permits another read.
    for (let i = 0; i < 8; i++) {
      const state = await call(args)
      signal.throwIfAborted()
      if (!state?.startsWith('Wait timed out. Keep this handle and wait again.\n')) return state
    }
    throw new Error()
  }
  const send = async (text, count) => {
    const sent = await call(['send', handle], line(text))
    check(sent?.startsWith(`sent · ${count} of 40 ·`))
  }

  signal.throwIfAborted()
  try {
    if (role === 'guest') {
      const link = await invite()
      check((await call(['inspect'], link))?.includes('checked offline'))
      const joined = await call(['connect', '--confirm'], link)
      handle = joined?.match(/^pending · (l[0-9a-f]{16}) ·/)?.[1]
      check(handle)
      check((await wait(0))?.startsWith(`connected · ${handle} · 1 of 40 messages\n`))
      const [received] = readLog(await call(['log', handle]), 1)
      signal.throwIfAborted()
      const reply = await respond(received)
      signal.throwIfAborted()
      if (reply === '') return 'question-only'
      await send(reply, 2)

      // The starter may already have closed the room. Otherwise give it
      // time to read, even if our own log check fails. Never send again.
      let log
      try {
        log = await call(['log', handle])
        if (log !== null) {
          const [first, second] = readLog(log, 2)
          check(first === received && second === reply)
        }
      } finally {
        if (log !== null) check(await wait(2) === null)
      }
      return 'closed'
    }

    check(role === 'starter')
    const approved = await prepare()
    signal.throwIfAborted()
    if (approved === '') return 'stopped'
    question = line(approved)
    const shared = await call(['share'])
    handle = shared?.match(/^Shared (l[0-9a-f]{16}) ·/)?.[1]
    check(handle)
    signal.throwIfAborted()
    await invite(shared.split(/\s+/).find(word => word.includes('/join/')))
    const pending = await wait()
    check(pending?.startsWith(`pending · ${handle} · 0 of 40 messages\n`))
    const request = pending.match(/^Request ([0-9a-f]{16}) · Guest · identity unverified$/m)?.[1]
    check(request)
    // What follows that line says how this agent would hear of messages.
    check((await call(['accept', handle, request, '--confirm']))?.startsWith(`connected · ${handle}\n`))
    await send(question, 1)
    const state = await wait(1)
    // The launcher must see the guest's matching cancellation too.
    if (state === null) return 'question-only'
    check(state.startsWith(`connected · ${handle} · 2 of 40 messages\n`))
    const [first, second] = readLog(await call(['log', handle]), 2)
    check(first === question)
    answer = second
  } finally {
    if (handle) await run(['end', handle])
  }

  // Only the starter can attest that the reply was read.
  signal.throwIfAborted()
  await receipt(question, answer)
  return 'complete'
}
