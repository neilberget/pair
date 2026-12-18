import assert from 'node:assert/strict'
import { spawnSync } from 'node:child_process'
import test from 'node:test'
import { fileURLToPath } from 'node:url'
import { reviewDiscussion } from './discuss.mjs'

test('review cannot be combined with a timer or a deployed pilot', () => {
  const program = fileURLToPath(new URL('./discuss.mjs', import.meta.url))
  for (const args of [['--minutes', '7'], ['--operator-file', 'unused'], ['--operator-file=']]) {
    const run = spawnSync(process.execPath, [program, 'pair', 'helper', '--review', ...args],
      { encoding: 'utf8' })
    assert.equal(run.status, 1)
    assert.equal(run.stdout, '')
    assert.match(run.stderr, /^Use --review alone/)
  }
})

test('check drafts and edits before the next step, without trimming or coercion', async () => {
  for (const bad of [undefined, null, true, {}, ' ', ' leading', 'trailing ', '\t', 'line\n',
    'a\rb', 'a\x00b', '\x1b[2J', '\x7f', 'q\u200b', 'a\u202eb', 'x'.repeat(361)]) {
    const order = ['brief', 'draft', 'question']
    for (const source of order) {
      const seen = []
      const run = reviewDiscussion('unused', async role => {
        seen.push(role)
        return source === 'draft' ? bad : 'Question?'
      }, async ({ stage }) => {
        seen.push(stage)
        return source === stage ? bad : 'Example'
      }, { signal: AbortSignal.abort() })
      await assert.rejects(run, RangeError)
      assert.deepEqual(seen, order.slice(0, order.indexOf(source) + 1))
    }
  }
})

test('a full-length line passes unchanged and cancelling sends nothing', async () => {
  const text = 'AZ !~"\\$'.repeat(45)
  assert.equal(text.length, 360)
  const seen = []
  const outcome = await reviewDiscussion('unused', async (role, input) => {
    seen.push(role)
    assert.equal(input, text)
    return text
  }, async request => {
    seen.push(request.stage)
    if (request.stage === 'brief') return text
    assert.deepEqual(request, { stage: 'question', text })
    return ''
  })
  assert.equal(outcome, 'stopped')
  assert.deepEqual(seen, ['brief', 'draft', 'question'])
})
