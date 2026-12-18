import assert from 'node:assert/strict'
import { execFileSync, spawn } from 'node:child_process'
import { createHash } from 'node:crypto'
import { once } from 'node:events'
import { copyFileSync, lstatSync, mkdtempSync, readFileSync, readdirSync, rmSync,
  symlinkSync, unlinkSync, writeFileSync } from 'node:fs'
import { get } from 'node:http'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import test from 'node:test'
import { fileURLToPath, pathToFileURL } from 'node:url'
import { publish } from './publisher.mjs'

function scratch(t) {
  const dir = mkdtempSync(join(tmpdir(), 'pair-publisher-test-'))
  t.after(() => rmSync(dir, { recursive: true, force: true }))
  return dir
}

async function fixture(t, start = publish) {
  const release = await start()
  const { service } = release
  t.after(async () => {
    const closed = once(service, 'close')
    service.close()
    service.closeAllConnections()
    await closed
    assert.equal(service.address(), null)
  })
  return release
}

test('a separate publisher creates only the record and removes it on shutdown', async t => {
  const tmp = scratch(t)
  const child = spawn(process.execPath, [fileURLToPath(new URL('./publisher.mjs', import.meta.url))], {
    env: { TMPDIR: tmp, HOME: tmp }, cwd: tmp, timeout: 15000, stdio: ['ignore', 'pipe', 'inherit'],
  })
  const ended = once(child, 'close')
  t.after(() => child.kill())
  let line = ''
  for await (const data of child.stdout) {
    line += data
    if (line.includes('\n')) break
  }
  const [dir] = readdirSync(tmp)
  assert.match(dir, /^pair-catalog-[a-z0-9]{6}$/i)
  const file = join(tmp, dir, 'release.json')
  assert.equal(line.split('\n')[0], 'Supervisor release record · ' + file)
  const record = JSON.parse(readFileSync(file, 'utf8'))
  assert.deepEqual(Object.keys(record).sort(), ['sha256', 'url'])
  assert.match(record.url, /^http:\/\/127\.0\.0\.1:\d+\/pair-preview\.tar$/)
  assert.match(record.sha256, /^[a-f0-9]{64}$/)
  child.kill('SIGTERM')
  await ended
  assert.deepEqual(readdirSync(tmp), [])
})

async function request(url, options = {}) {
  const req = get(url, { ...options, agent: false, signal: AbortSignal.timeout(5000) })
  const [res] = await once(req, 'response')
  const chunks = []
  for await (const chunk of res) chunks.push(chunk)
  return { status: res.statusCode, headers: res.headers, body: Buffer.concat(chunks) }
}

test('the independent digest matches a bounded tar with exactly the two guest files', async t => {
  const { service, url, sha256 } = await fixture(t)
  assert.equal(service.address().address, '127.0.0.1')
  assert.equal(url, 'http://127.0.0.1:' + service.address().port + '/pair-preview.tar')
  const { status, headers, body } = await request(url)
  assert.equal(status, 200)
  assert.equal(headers['content-type'], 'application/x-tar')
  assert.equal(headers['cache-control'], 'no-store')
  assert.equal(headers['content-length'], String(body.length))
  assert.ok(body.length <= 128 * 1024)
  assert.match(sha256, /^[0-9a-f]{64}$/)
  assert.equal(createHash('sha256').update(body).digest('hex'), sha256)

  const dir = scratch(t)
  const tar = (...args) => execFileSync('tar', args, { input: body, env: { PATH: '/usr/bin:/bin' } })
  const names = ['client.mjs', 'guest.mjs']
  assert.deepEqual(tar('-tf', '-').toString().trim().split('\n'), names)
  tar('-xf', '-', '-C', dir)
  assert.deepEqual(readdirSync(dir).sort(), names)
  for (const name of names) {
    const file = join(dir, name)
    const stat = lstatSync(file)
    assert.ok(stat.isFile())
    assert.equal(stat.nlink, 1)
    assert.deepEqual(readFileSync(file), readFileSync(new URL(name, import.meta.url)))
  }
})

test('only exact GET and HEAD requests at the publisher origin are served', async t => {
  const { url } = await fixture(t)
  const { origin, host } = new URL(url)
  const head = await request(url, { method: 'HEAD' })
  assert.equal(head.status, 200)
  assert.equal(head.body.length, 0)
  assert.equal(head.headers['content-length'], (await request(url)).headers['content-length'])
  for (const [path, options, status] of [
    [url, { method: 'POST' }, 405],
    [url, { method: 'PUT' }, 405],
    [url, { headers: { Host: 'localhost' } }, 403],
    [url, { headers: ['Host', host, 'Host', host] }, 403],
    [url, { headers: { Origin: 'https://other.invalid' } }, 403],
    [url + '?download', {}, 404],
    [origin + '/client.mjs', {}, 404],
    [origin + '/pair-preview.tar.sha256', {}, 404],
    [origin + '/api/invite', {}, 404],
  ]) {
    const result = await request(path, options)
    assert.equal(result.status, status)
    assert.equal(result.body.length, 0)
    assert.equal(result.headers.location, undefined)
  }
})

test('the release is frozen at startup and new builds refuse links or oversized input', async t => {
  // Exercise changes to an isolated checkout without editing the actual project.
  const dir = scratch(t)
  for (const name of ['publisher.mjs', 'client.mjs', 'guest.mjs']) {
    copyFileSync(new URL(name, import.meta.url), join(dir, name))
  }
  const { publish } = await import(pathToFileURL(join(dir, 'publisher.mjs')))
  const { url } = await fixture(t, publish)
  const first = await request(url)
  const guest = join(dir, 'guest.mjs')
  unlinkSync(guest)
  symlinkSync('client.mjs', guest)
  assert.deepEqual((await request(url)).body, first.body)
  await assert.rejects(publish(), { code: 'ELOOP' })
  unlinkSync(guest)
  writeFileSync(guest, Buffer.alloc(128 * 1024 + 1))
  await assert.rejects(publish(), /Invalid preview source/)
  assert.deepEqual((await request(url)).body, first.body)
})
