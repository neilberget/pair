// Scripted owner decisions, two disposable native clients and local workerd.
// Even with a sandboxed model, only the fixed edits below may go on the wire.
import assert from 'node:assert/strict'
import { realpathSync } from 'node:fs'
import { reviewDiscussion, turn } from './discuss.mjs'

const brief = 'Ask for the cost of three tickets at five dollars each.'
const question = 'What do 3 "day pass" tickets cost at $5 each? (No fees.)'
const reply = 'That\'s $15 total (3 x $5) for the "day pass" tickets.'
let step = 'checking test builds'

async function trial(pair, stop, outcome, order, model) {
  step = model ? 'checking sandboxed turns' : 'checking ' + stop
  let proposal = 'What do three tickets cost?'
  let answer = 'Fifteen dollars.'
  const events = []
  const cancel = new AbortController()
  let calls = 0
  function intercept(req) {
    calls++
    if (req.method !== 'POST') return
    if (req.url.endsWith('/send')) events.push('send')
    if (req.url.endsWith('/end')) events.push('end')
  }

  async function draft(role, text) {
    if (role === 'draft') {
      assert.equal(text, brief)
      events.push(role)
      if (model) proposal = await turn(model, role, text)
      return proposal
    }
    assert.equal(role, 'answer')
    assert.equal(text, question)
    events.push(role)
    if (stop === 'unsafe') return 'First line\nsecond line'
    if (model) answer = await turn(model, role, text)
    return answer
  }

  async function review({ stage, text, question: received }) {
    events.push(stage)
    if (stage === 'brief') {
      assert.match(text, /^[ -~]{1,360}$/)
      assert.equal(calls, 0)
      return stop === stage ? '' : brief
    }
    if (stage === 'question') {
      assert.equal(text, proposal)
      assert.equal(calls, 0)
      return stop === stage ? '' : question
    }
    assert.equal(received, question)
    if (stage === 'reply') {
      assert.equal(text, answer)
      if (stop === 'interrupt') cancel.abort()
      return stop === stage ? '' : reply
    }
    assert.equal(stage, 'result')
    assert.equal(text, reply)
    return ''
  }

  const run = reviewDiscussion(pair, draft, review, { intercept, signal: cancel.signal })
  if (outcome === null) await assert.rejects(run)
  else assert.equal(await run, outcome)
  if (outcome === 'stopped') assert.equal(calls, 0)
  assert.deepEqual(events, order.split(' '))
}

try {
  assert.ok(process.argv.length === 3 || process.argv.length === 4)
  const pair = realpathSync(process.argv[2])
  const model = process.argv.length === 4 ? realpathSync(process.argv[3]) : undefined
  const complete = 'brief draft question send answer reply send end end result'
  await trial(pair, 'brief', 'stopped', 'brief')
  await trial(pair, 'question', 'stopped', 'brief draft question')
  await trial(pair, 'reply', 'question-only', 'brief draft question send answer reply end end')
  await trial(pair, 'unsafe', null, 'brief draft question send answer end end')
  await trial(pair, 'interrupt', null, 'brief draft question send answer reply end end')
  await trial(pair, 'edits', 'complete', complete)
  if (model) await trial(pair, 'edits', 'complete', complete, model)
  console.log('PASS · local review · exact edits, cancellations, unsafe draft refused, both ended' +
    (model ? ' · two sandboxed model turns' : ''))
} catch {
  console.error('Local review failed while ' + step + '.')
  process.exitCode = 1
}
