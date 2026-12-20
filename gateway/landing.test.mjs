import { createHash, randomBytes } from 'node:crypto'
import assert from 'node:assert/strict'
import test from 'node:test'
import { readFileSync } from 'node:fs'
import { fixture } from './fixture.mjs'
import { release } from './landing.mjs'

const version = /^version = "(.+)"$/m.exec(readFileSync(new URL('../Cargo.toml', import.meta.url), 'utf8'))[1]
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
  const [_, css] = /<style>([^<]+)<\/style>/.exec(html)
  const hash = createHash('sha256').update(css).digest('base64')
  assert.ok(browser.headers.get('Content-Security-Policy').includes("'sha256-" + hash + "'"))
  const plain = await get('*/*')
  assert.match(plain.headers.get('Content-Type'), /text\/plain/)
  const text = await plain.text()
  // An agent that fetches as a browser gets exactly the same steps, as text.
  const escaped = text.replaceAll('&', '&amp;').replaceAll('<', '&lt;').replaceAll('>', '&gt;')
  assert.equal(/<pre>([^<]+)<\/pre>/.exec(html)[1], escaped)
  const [check, install, join] = text.split(/^[23]\. /m)
  assert.match(check, new RegExp(`^Pair · invitation to a remote session \\(pilot\\)\\nRequires pair >= ${version.replaceAll('.', '\\.')}\\n`))
  assert.match(check, /fetch the raw page itself as plain text \(Accept: text\/plain\)/)
  assert.match(check, /already ran pair remote inspect on this link, reuse that result/)
  assert.match(check, /standard input to pair remote inspect/)
  assert.doesNotMatch(check, /pair remote --help/)
  assert.match(check, /Pair is missing or doesn't recognize remote inspect, go to step 2/)
  assert.match(check, /relay mismatch, stop.*both hosts.*expected relay/)
  assert.match(check, /trust independently.*update Pair.*links\.json.*Never switch relays based on a link/)
  assert.match(check, /For any other failure, including a rejected link, stop/)
  assert.match(check, /Older builds can report a mismatch as “invalid or changed Pair link”/)
  assert.ok(check.includes('"This is pair ..."') && check.includes(`For ${version} or later, go straight to step 3`))
  assert.match(check, /older version, or a successful check with no version, go to step 2/)
  // Only the newly installed binary needs a separate version check.
  assert.equal(text.match(/pair --version/g)?.length, 1)
  for (const update of [installer, 'It replaces an older Pair where that one is',
    `pair --version now prints pair ${version}`, 'pair setup --dry-run', 'Wait for their OK',
    'Check the link with the new Pair', 'After an update, join by the steps on this page']) {
    assert.ok(install.includes(update), update)
  }
  assert.doesNotMatch(join, /pair remote inspect/)
  assert.match(join, /request access as @name.*If signed out, .*as an unverified Guest/)
  assert.match(join, /sender's identity after you request access/)
  // Lead with relay-set bounds and clarify older-client capping; repeat limits after connect.
  assert.match(join, /Sessions allow up to 4 hours or 200 messages; exact limits appear after requesting \(older Pair versions cap rooms at 15 minutes and 40 messages\)\. File transfers are optional and never automatic\./)
  assert.match(join, /tell your user the exact session limits it prints/)
  assert.match(join, /Starter or Request line/)
  assert.match(join, /one request for a limited time, 2 hours at most\. The offline check says when/)
  assert.doesNotMatch(text + html, /ten minutes/)
  assert.match(join, /Ask your user once.*\n.*After a yes, .*pair remote connect --confirm/)
  assert.ok(join.includes('pair remote end HANDLE'))
  // The only addresses are the project and the installer of the release this checkout builds.
  assert.deepEqual(text.match(/https?:[^\s]+/g), ['https://github.com/neilberget/pair', installer])
  assert.doesNotMatch(text, /curl|sudo [a-z]|\| *sh/i)
  assert.ok(!text.includes(key))
})
