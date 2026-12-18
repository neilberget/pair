// Only this separate test executable simulates owner edits. The two child
// processes run the actual handoff code with the same temporary profiles.
import assert from 'node:assert/strict'
import { realpathSync } from 'node:fs'
import { fileURLToPath } from 'node:url'
import { reviewer, turn } from './discuss.mjs'
import { handoff, finishSide } from './handoff.mjs'

const question = 'What do 3 "day pass" tickets cost at $5 each? (No fees.)'
const reply = 'That\'s $15 total (3 x $5) for the "day pass" tickets.'
const entry = fileURLToPath(import.meta.url)
let step = 'checking the test builds'

function scripted(role, cancel, scenario, model) {
  const brief = 'Ask for the cost of three tickets at five dollars each.'
  const expected = role === 'starter' ? ['brief', 'draft', 'question', 'result'] : ['answer', 'reply']
  let proposal
  async function draft(task, text) {
    assert.equal(task, expected.shift())
    assert.equal(text, task === 'draft' ? brief : question)
    if (scenario === 'unsafe' && role === 'guest') return 'First line\nsecond line'
    proposal = model ? await turn(model, task, text) : 'Unsent ' + role + ' proposal.'
    return proposal
  }
  async function review({ stage, text, question: received }) {
    assert.equal(stage, expected.shift())
    if (stage === 'brief') {
      assert.match(text, /^[ -~]{1,360}$/)
      return scenario === stage ? '' : brief
    }
    if (stage === 'result') {
      assert.equal(received, question)
      assert.equal(text, reply)
      return ''
    }
    assert.equal(text, proposal)
    if (stage === 'question') return scenario === stage ? '' : question
    assert.equal(stage, 'reply')
    assert.equal(received, question)
    if (scenario === 'interrupt') cancel.abort()
    if (scenario === 'timeout') throw new DOMException('Review expired', 'TimeoutError')
    return scenario === stage ? '' : reply
  }
  return reviewer(draft, review)
}

async function trial(pair, scenario, outcome, count, model) {
  step = model ? 'checking sandboxed turns' : 'checking ' + scenario
  let calls = 0
  const writes = []
  function intercept(req) {
    calls++
    if (req.method === 'POST') writes.push(req.url.split('/').at(-1))
  }
  const run = handoff(pair, model ? [scenario, model] : [scenario], { entry, intercept })
  if (outcome === null) await assert.rejects(run)
  else if (outcome === 'timeout') await assert.rejects(run, { name: 'TimeoutError' })
  else assert.equal(await run, outcome)
  if (count === 0) assert.equal(calls, 0)
  else {
    // A side that was shown a message leaves a receipt. It is never a second send.
    assert.deepEqual(writes.filter(write => write !== 'read'),
      ['invite', 'join', 'accept', ...Array(count).fill('send'), 'end', 'end'])
    const receipts = writes.length - count - 5
    assert.ok(receipts >= 1 && receipts <= count)
  }
}

try {
  if (['starter', 'guest'].includes(process.argv[2])) {
    await finishSide(scripted)
  } else {
    assert.ok(process.argv.length === 3 || process.argv.length === 4)
    const pair = realpathSync(process.argv[2])
    await trial(pair, 'brief', 'stopped', 0)
    await trial(pair, 'question', 'stopped', 0)
    await trial(pair, 'reply', 'question-only', 1)
    await trial(pair, 'unsafe', null, 1)
    await trial(pair, 'interrupt', null, 1)
    await trial(pair, 'timeout', 'timeout', 1)
    await trial(pair, 'edits', 'complete', 2)
    if (process.argv[3]) await trial(pair, 'edits', 'complete', 2, realpathSync(process.argv[3]))
    console.log('PASS · two local processes · one private pipe · scripted admission and edits · cancellation and cleanup' +
      (process.argv[3] ? ' · two sandboxed model turns' : ''))
  }
} catch {
  console.error('Local review failed while ' + step + '.')
  process.exitCode = 1
}
