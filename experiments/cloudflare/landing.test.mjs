import { createHash, randomBytes } from 'node:crypto'
import assert from 'node:assert/strict'
import test from 'node:test'
import { readFileSync } from 'node:fs'
import { fixture } from './fixture.mjs'
import { release } from './landing.mjs'

const version = /^version = "(.+)"$/m.exec(readFileSync(new URL('../../Cargo.toml', import.meta.url), 'utf8'))[1]
const installer = 'https://github.com/neilberget/pair/releases/download/v' + version + '/install.sh'

test('the page installs the release this checkout builds', () => assert.equal(release, 'v' + version))

test('a browser and an agent get the same passive steps, neither gets the URL or executable code', async t => {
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
  assert.doesNotMatch(html, /<(script|form|iframe|img|link|a\s)|onload=/i)
  // An agent that fetches as a browser gets the same steps, as text and never as a link.
  assert.ok(html.includes(installer) && html.includes('pair remote connect --confirm'))
  const [_, css] = /<style>([^<]+)<\/style>/.exec(html)
  const hash = createHash('sha256').update(css).digest('base64')
  assert.ok(browser.headers.get('Content-Security-Policy').includes("'sha256-" + hash + "'"))
  const plain = await get('*/*')
  assert.match(plain.headers.get('Content-Type'), /text\/plain/)
  const text = await plain.text()
  for (const step of ['pair --version', version, installer, 'pair setup --dry-run', 'pair remote inspect',
    'pair remote connect --confirm', 'pair remote end HANDLE']) assert.ok(text.includes(step), step)
  // Someone with an older Pair is sent through the same steps as someone with none.
  for (const update of ['prints an older version', 'It replaces an older Pair where that one is',
    'add or change', 'After an update, join by the steps on this page']) assert.ok(text.includes(update), update)
  // The only addresses are the project and the installer of the release this checkout builds.
  assert.deepEqual(text.match(/https?:[^\s]+/g), ['https://github.com/neilberget/pair', installer])
  assert.doesNotMatch(text, /curl|sudo [a-z]|\| *sh/i)
  assert.ok(!text.includes(key))
})
