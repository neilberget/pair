import { createHash, randomBytes } from 'node:crypto'
import assert from 'node:assert/strict'
import test from 'node:test'
import { fixture } from './fixture.mjs'

test('a browser gets passive steps, an agent gets text, neither gets the URL or executable code', async t => {
  const { mf, origin, close } = await fixture()
  t.after(close)
  const key = randomBytes(32).toString('base64url')
  const url = origin + '/join/' + key
  const get = accept => mf.dispatchFetch(url, { headers: { accept } })
  const browser = await get('text/html,application/xhtml+xml')
  assert.match(browser.headers.get('Content-Type'), /text\/html/)
  assert.equal(browser.headers.get('Vary'), 'Accept')
  const html = await browser.text()
  assert.ok(!html.includes(key))
  assert.match(html, /coding agent/)
  assert.doesNotMatch(html, /<(script|form|iframe|img|link|a\s)|https?:|onload=/i)
  const [_, css] = /<style>([^<]+)<\/style>/.exec(html)
  const hash = createHash('sha256').update(css).digest('base64')
  assert.ok(browser.headers.get('Content-Security-Policy').includes("'sha256-" + hash + "'"))
  const plain = await get('*/*')
  assert.match(plain.headers.get('Content-Type'), /text\/plain/)
  const text = await plain.text()
  assert.match(text, /pair remote inspect/)
  assert.doesNotMatch(text, /--confirm|curl|https?:/i)
  assert.ok(!text.includes(key))
})
