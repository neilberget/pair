// Only synthetic output from the local CLI. No profiles, dialogs or sockets.
import test from 'node:test'
import assert from 'node:assert/strict'
import { runSide } from './handoff-side.mjs'

const handle = 'l0123456789abcdef'
const question = 'Question?'
const answer = 'Reply.'
const request = 'abcdef0123456789'
const timeout = 'Wait timed out. Keep this handle and wait again.\n'
const connected = n => 'connected · ' + handle + ' · ' + n + ' of 40 messages\n'
const entry = (text, side = 'starter') => ({ side, text })
const sent = n => 'sent · ' + n + ' of 40 · stored by relay. Leave open until read.\n'
const pending = 'pending · ' + handle + ' · 0 of 40 messages\nRequest ' + request + ' · Guest · identity unverified\n'

function fixture(role, replies) {
  const actions = []
  const run = async ([verb, ...args]) => {
    actions.push(verb)
    if (verb === 'end') return
    if (verb === 'accept') assert.deepEqual(args, [handle, request, '--confirm'])
    if (verb === 'wait') return replies.wait.shift()
    if (verb === 'log') return replies.log
    if (verb === 'send') {
      if (replies.lost) throw new Error('Unconfirmed')
      return sent(role === 'starter' ? 1 : 2)
    }
    return {
      share: 'Shared ' + handle + ' · one request\nRead the instructions at https://pair.example/join/link and follow them.\n',
      inspect: 'checked offline', connect: 'pending · ' + handle + ' · waiting\n',
      accept: 'connected · ' + handle + '\n',
    }[verb]
  }
  const result = runSide({
    role, run, signal: new AbortController().signal, invite: () => 'link',
    prepare: () => question,
    respond: () => { actions.push('draft'); return answer },
    receipt: () => { actions.push('receipt') },
  })
  return { result, actions }
}

test('guest validates the count, author and whole question before drafting', async () => {
  for (const log of [[entry('abc\n')], [entry('a\x1bb')], [entry('a'.repeat(361))],
    [entry(question, 'guest')], [entry(question), entry(question)]]) {
    const { result, actions } = fixture('guest', { wait: [connected(1)], log: JSON.stringify(log) })
    await assert.rejects(result)
    assert.deepEqual(actions, ['inspect', 'connect', 'wait', 'log', 'end'])
  }
  const { result, actions } = fixture('guest', { wait: [connected(11)] })
  await assert.rejects(result)
  assert.deepEqual(actions, ['inspect', 'connect', 'wait', 'end'])
})

test('only a verified reply can reach the receipt, after the starter closes', async () => {
  for (const log of [[entry('Changed'), entry(answer, 'guest')], [entry(question), entry(answer)],
    [entry(question), entry('x\ny', 'guest')]]) {
    const { result, actions } = fixture('starter', { wait: [pending, connected(2)], log: JSON.stringify(log) })
    await assert.rejects(result)
    assert.equal(actions.at(-1), 'end')
    assert.ok(!actions.includes('receipt'))
  }
  const { result, actions } = fixture('starter', {
    wait: [timeout, pending, timeout, connected(2)],
    log: JSON.stringify([entry(question), entry(answer, 'guest')]),
  })
  assert.equal(await result, 'complete')
  assert.deepEqual(actions, ['share', 'wait', 'wait', 'accept', 'send', 'wait', 'wait', 'log', 'end', 'receipt'])
})

test('no second post or receipt after an uncertain send or exhausted waits', async () => {
  for (const lost of [true, false]) {
    const { result, actions } = fixture('starter', { wait: [pending, ...Array(8).fill(timeout)], lost })
    await assert.rejects(result)
    assert.deepEqual(actions, ['share', 'wait', 'accept', 'send', ...Array(lost ? 0 : 8).fill('wait'), 'end'])
  }
})
