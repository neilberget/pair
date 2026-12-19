import assert from 'node:assert/strict'
import { randomBytes } from 'node:crypto'
import test, { after, before } from 'node:test'
import { setTimeout as delay } from 'node:timers/promises'
import { fixture } from './fixture.mjs'
import {
  createRegistry, FILE_HEADER, MAX_FILE_BYTES, MAX_FILES, MAX_TOTAL_FILE_BYTES,
} from './registry.mjs'

const key = () => randomBytes(32).toString('base64url')
const FILES = { maxFileBytes: 10485760, maxTotalBytes: 52428800, maxFiles: 20 }
const MiB = 1024 * 1024

test('the limits are the ones the wire contract names', () => {
  assert.deepEqual([MAX_FILE_BYTES, FILE_HEADER, MAX_TOTAL_FILE_BYTES, MAX_FILES], [10485760, 28, 52428800, 20])
})

// A registry room up to its acceptance. `files` says which sides say they take files.
function registryRoom(files = {}) {
  const links = new Map()
  const credential = key()
  let at = 1000
  const registry = createRegistry({ credential, now: () => at, links })
  const id = key()
  const peer = { name: 'Guest', key: key(), proof: key() }
  const invite = registry.transact(null, 'invite', { id, ...(files.starter && { files: true }) }, 'Bearer ' + credential)
  const starter = 'Bearer ' + invite.payload.token
  const join = registry.transact(id, 'join', { ...peer, ...(files.guest && { files: true }) })
  const guest = 'Bearer ' + join.payload.token
  const accept = () => registry.transact(id, 'accept', { key: peer.key, proof: key() }, starter)
  return { registry, links, id, starter, guest, invite, join, accept, tick: ms => { at += ms } }
}

test('a room takes files only if both of its clients say so', () => {
  const both = registryRoom({ starter: true, guest: true })
  assert.deepEqual([both.invite.payload.files, both.join.payload.files], [FILES, FILES])
  both.accept()
  assert.deepEqual(both.registry.transact(both.id, 'status', undefined, both.guest).payload.files, FILES)

  // A newer starter with an older guest: nothing of files is left in the room.
  const older = registryRoom({ starter: true })
  assert.deepEqual(older.invite.payload.files, FILES)
  assert.equal('files' in older.join.payload, false)
  assert.equal('files' in older.registry.transact(older.id, 'status', undefined, older.starter).payload, false)
  assert.deepEqual(Object.keys(older.links.get(older.id)).filter(name => /file/i.test(name)), [])

  // An older starter with a newer guest.
  const newer = registryRoom({ guest: true })
  assert.equal('files' in newer.invite.payload, false)
  assert.equal('files' in newer.join.payload, false)
  assert.deepEqual(Object.keys(newer.links.get(newer.id)).filter(name => /file/i.test(name)), [])
})

test('files is a flag, never a value', () => {
  const credential = key()
  const registry = createRegistry({ credential })
  for (const files of [false, 1, 'true', null, { maxFiles: 20 }]) {
    assert.equal(registry.transact(null, 'invite', { id: key(), files }, 'Bearer ' + credential).status, 400)
  }
  const id = key()
  registry.transact(null, 'invite', { id, files: true }, 'Bearer ' + credential)
  const peer = { name: 'Guest', key: key(), proof: key() }
  for (const files of [false, 1, {}]) assert.equal(registry.transact(id, 'join', { ...peer, files }).status, 400)
  assert.deepEqual(registry.transact(id, 'join', { ...peer, files: true }).payload.files, FILES)
})

test("a file's message is kept as one, and only in a room that takes files", () => {
  const room = registryRoom({ starter: true, guest: true })
  room.accept()
  const { registry, id, starter, guest } = room
  assert.equal(registry.transact(id, 'send', { index: 0, box: key(), kind: 'file' }, starter).status, 200)
  assert.equal(registry.transact(id, 'send', { index: 1, box: key() }, guest).status, 200)
  for (const kind of ['text', 'File', true, null]) {
    assert.equal(registry.transact(id, 'send', { index: 2, box: key(), kind }, guest).status, 400)
  }
  const { messages } = registry.transact(id, 'status', undefined, guest).payload
  assert.deepEqual(messages.map(({ side, kind }) => [side, kind]), [['starter', 'file'], ['guest', undefined]])
  assert.deepEqual(Object.keys(messages[1]), ['side', 'box'])

  const plain = registryRoom({ starter: true })
  plain.accept()
  assert.equal(plain.registry.transact(plain.id, 'send', { index: 0, box: key(), kind: 'file' }, plain.starter).status, 400)
})

test('the registry counts files by their plaintext and keeps within the limits', () => {
  const room = registryRoom({ starter: true, guest: true })
  const { registry, id, starter, guest } = room
  const file = key()
  assert.deepEqual(registry.record(id, file, 100, starter), { status: 409, payload: { error: 'Waiting for acceptance' } })
  room.accept()
  for (const length of [0, FILE_HEADER, -1, 1.5, undefined]) assert.equal(registry.record(id, key(), length, starter).status, 400)
  assert.equal(registry.record(id, key(), MAX_FILE_BYTES + FILE_HEADER + 1, starter).status, 413)
  assert.equal(registry.record(id, 'not-a-key', 100, starter).status, 400)
  assert.equal(registry.record(id, key(), 100, 'Bearer ' + key()).status, 401)
  assert.equal(registry.record(id, key(), 100, undefined).status, 401)

  assert.deepEqual(registry.record(id, file, FILE_HEADER + 1, guest), { status: 201, payload: { id: file, size: 1 } })
  assert.deepEqual(registry.record(id, file, 100, starter), { status: 409, payload: { error: 'File already exists' } })
  assert.deepEqual(registry.stored(id, file, starter), { status: 200, payload: { id: file, size: 1 } })
  assert.deepEqual(registry.stored(id, key(), starter), { status: 404, payload: { error: 'File unavailable' } })
  assert.equal(registry.stored(id, file, 'Bearer ' + key()).status, 401)
  assert.deepEqual(room.links.get(id).fileMeta, [{ id: file, side: 'guest', size: 1 }])

  // Five of the largest fill the room, less the one byte already held.
  for (let n = 0; n < 4; n++) assert.equal(registry.record(id, key(), MAX_FILE_BYTES + FILE_HEADER, starter).status, 201)
  assert.equal(registry.record(id, key(), MAX_FILE_BYTES + FILE_HEADER, starter).status, 409)
  assert.equal(registry.record(id, key(), MAX_FILE_BYTES + FILE_HEADER - 1, starter).status, 201)
  assert.equal(room.links.get(id).totalFileBytes, MAX_TOTAL_FILE_BYTES)
  assert.deepEqual(registry.record(id, key(), FILE_HEADER + 1, starter), { status: 409, payload: { error: 'File limit reached' } })

  // Twenty of any size.
  const many = registryRoom({ starter: true, guest: true })
  many.accept()
  for (let n = 0; n < MAX_FILES; n++) assert.equal(many.registry.record(many.id, key(), 64, many.guest).status, 201)
  assert.deepEqual(many.registry.record(many.id, key(), 64, many.guest).payload, { error: 'File limit reached' })

  // After an end, nothing of the room is left to fetch.
  registry.transact(id, 'end', {}, guest)
  assert.equal(registry.stored(id, file, starter).status, 404)
  assert.equal(registry.record(id, key(), 100, starter).status, 404)
})

test('a room that does not take files refuses one', () => {
  const room = registryRoom({ starter: true })
  room.accept()
  assert.deepEqual(room.registry.record(room.id, key(), 100, room.starter), { status: 409, payload: { error: 'Files unavailable' } })
  assert.equal(room.registry.stored(room.id, key(), room.starter).status, 409)
})

// The rest run the relay in a real workerd, as a host that also counts file rows.
let relay
before(async () => { relay = await fixture({}, { entry: new URL('./files.fixture.mjs', import.meta.url) }) })
after(() => relay?.close())

async function v2(path, bearer, body, expected = 200) {
  const res = await relay.mf.dispatchFetch(relay.origin + '/v2/' + path, {
    method: body ? 'POST' : 'GET', body: body && JSON.stringify(body),
    headers: { Authorization: 'Bearer ' + bearer, 'Content-Type': 'application/json' },
  })
  assert.equal(res.status, expected, path)
  return res.json()
}

async function room({ starter: starterFiles = true, guest: guestFiles = true, accept = true } = {}) {
  const id = key()
  const starter = await v2('invite', 'signed-in-ana', { id, ...(starterFiles && { files: true }) }, 201)
  const peer = { name: 'Guest', key: key(), proof: key() }
  const guest = await v2(id + '/join', starter.grant, { ...peer, ...(guestFiles && { files: true }) })
  if (accept) await v2(id + '/accept', starter.token, { key: peer.key, proof: key() })
  const path = file => relay.origin + '/v2/' + id + '/files/' + file
  const upload = (token, file, bytes, headers = {}) => relay.mf.dispatchFetch(path(file), {
    method: 'POST', body: bytes,
    headers: { Authorization: 'Bearer ' + token, 'Content-Type': 'application/octet-stream', ...headers },
  })
  const download = (token, file, headers = {}) =>
    relay.mf.dispatchFetch(path(file), { headers: { Authorization: 'Bearer ' + token, ...headers } })
  const chunks = async () => (await relay.mf.dispatchFetch(relay.origin + '/chunks/' + id)).json()
  const seen = async () => (await relay.mf.dispatchFetch(relay.origin + '/host/seen/' + id)).json()
  const close = async () => (await relay.mf.dispatchFetch(relay.origin + '/host/close/' + id)).json()
  return { id, starter, guest, upload, download, chunks, seen, close, path }
}

test('both sides store and fetch a file, whole and byte for byte, in rows under 2 MiB', async () => {
  const { id, starter, guest, upload, download, chunks, seen } = await room()
  assert.deepEqual([starter.files, guest.files, (await v2(id, guest.token)).files], [FILES, FILES, FILES])
  assert.equal(await chunks(), null)

  const small = randomBytes(FILE_HEADER + 1)
  const one = key()
  const stored = await upload(starter.token, one, small)
  assert.equal(stored.status, 201)
  assert.equal(stored.headers.get('cache-control'), 'no-store')
  assert.deepEqual(await stored.json(), { id: one, size: 1 })

  const large = randomBytes(5 * MiB + 77)
  const two = key()
  assert.equal((await upload(guest.token, two, large)).status, 201)
  assert.deepEqual(await chunks(), { rows: 1 + 11, bytes: small.length + large.length, widest: 512 * 1024 })

  for (const [token, file, bytes] of [[guest.token, one, small], [starter.token, two, large], [guest.token, two, large]]) {
    const res = await download(token, file)
    assert.equal(res.status, 200)
    assert.equal(res.headers.get('content-type'), 'application/octet-stream')
    assert.equal(res.headers.get('content-length'), String(bytes.length))
    assert.equal(res.headers.get('x-content-type-options'), 'nosniff')
    assert.match(res.headers.get('content-security-policy'), /default-src 'none'/)
    assert.ok(Buffer.from(await res.arrayBuffer()).equals(bytes))
  }

  // A file's message is a send like any other to the host, and an upload is no step.
  await v2(id + '/send', starter.token, { index: 0, box: key(), kind: 'file' })
  const events = await seen()
  assert.deepEqual(events.map(event => event.type), ['invite', 'join', 'accept', 'send'])
  const said = JSON.stringify(events)
  for (const secret of [one, two, starter.token, guest.token]) assert.equal(said.includes(secret), false)
  assert.deepEqual((await v2(id, guest.token)).messages.map(({ kind }) => kind), ['file'])
})

test('the largest file is taken and one byte more is not', async () => {
  const { id, starter, guest, upload, download, chunks } = await room()
  const most = randomBytes(MAX_FILE_BYTES + FILE_HEADER)
  const file = key()
  assert.deepEqual(await (await upload(starter.token, file, most)).json(), { id: file, size: MAX_FILE_BYTES })
  assert.ok(Buffer.from(await (await download(guest.token, file)).arrayBuffer()).equals(most))
  const over = await upload(starter.token, key(), randomBytes(MAX_FILE_BYTES + FILE_HEADER + 1))
  assert.equal(over.status, 413)
  // A body of no declared length is counted as it is read.
  const parts = [randomBytes(MAX_FILE_BYTES), randomBytes(FILE_HEADER + 1)]
  const stream = new ReadableStream({ pull: controller => parts.length ? controller.enqueue(parts.shift()) : controller.close() })
  const streamed = await relay.mf.dispatchFetch(relay.origin + '/v2/' + id + '/files/' + key(), {
    method: 'POST', body: stream, duplex: 'half',
    headers: { Authorization: 'Bearer ' + starter.token, 'Content-Type': 'application/octet-stream' },
  })
  assert.equal(streamed.status, 413)
  assert.equal((await chunks()).rows, 21)
})

test('the relay refuses what is not one whole file for a participant of a connected room', async () => {
  const { id, starter, guest, upload, download, path, chunks } = await room()
  const file = key()
  for (const bytes of [new Uint8Array(0), randomBytes(FILE_HEADER)]) {
    assert.equal((await upload(starter.token, file, bytes)).status, 400)
  }
  for (const type of ['application/json', 'text/plain', 'application/octet-stream; charset=utf-8']) {
    assert.equal((await upload(starter.token, file, randomBytes(64), { 'Content-Type': type })).status, 415)
  }
  assert.equal((await upload(starter.token, file, randomBytes(64), { Origin: 'https://pair.example' })).status, 403)
  assert.equal((await download(guest.token, file, { 'Sec-Fetch-Site': 'same-origin' })).status, 403)
  assert.equal((await upload(key(), file, randomBytes(64))).status, 401)
  assert.equal((await download(starter.grant, file)).status, 401)
  // A token for another room is no token for this one.
  const other = await room()
  assert.equal((await upload(other.starter.token, file, randomBytes(64))).status, 401)
  for (const method of ['PUT', 'DELETE', 'HEAD']) {
    const res = await relay.mf.dispatchFetch(path(file), { method, headers: { Authorization: 'Bearer ' + starter.token } })
    assert.equal(res.status, 405, method)
  }
  const bad = await relay.mf.dispatchFetch(relay.origin + '/v2/' + id + '/files/short', {
    headers: { Authorization: 'Bearer ' + starter.token },
  })
  assert.equal(bad.status, 404)
  assert.equal((await download(guest.token, file)).status, 404)
  // None of those stored a byte.
  assert.equal(await chunks(), null)

  assert.equal((await upload(starter.token, file, randomBytes(64))).status, 201)
  const again = await upload(guest.token, file, randomBytes(64))
  assert.deepEqual([again.status, await again.json()], [409, { error: 'File already exists' }])
  assert.deepEqual(await chunks(), { rows: 1, bytes: 64, widest: 64 })
})

test('a room keeps no more than twenty files or 50 MiB', async () => {
  const many = await room()
  for (let n = 0; n < MAX_FILES; n++) assert.equal((await many.upload(many.guest.token, key(), randomBytes(64))).status, 201)
  const twentyFirst = await many.upload(many.guest.token, key(), randomBytes(64))
  assert.deepEqual([twentyFirst.status, await twentyFirst.json()], [409, { error: 'File limit reached' }])

  const full = await room()
  const most = randomBytes(MAX_FILE_BYTES + FILE_HEADER)
  for (let n = 0; n < 5; n++) assert.equal((await full.upload(full.starter.token, key(), most)).status, 201)
  const extra = await full.upload(full.starter.token, key(), randomBytes(FILE_HEADER + 1))
  assert.deepEqual([extra.status, await extra.json()], [409, { error: 'File limit reached' }])
  assert.equal((await full.chunks()).bytes, 5 * most.length)
})

test('no file moves before acceptance or in a room without files', async () => {
  const waiting = await room({ accept: false })
  const early = await waiting.upload(waiting.starter.token, key(), randomBytes(64))
  assert.deepEqual([early.status, await early.json()], [409, { error: 'Waiting for acceptance' }])
  assert.equal(await waiting.chunks(), null)

  const older = await room({ guest: false })
  assert.equal('files' in older.guest, false)
  assert.equal('files' in await v2(older.id, older.starter.token), false)
  const refused = await older.upload(older.starter.token, key(), randomBytes(64))
  assert.deepEqual([refused.status, await refused.json()], [409, { error: 'Files unavailable' }])
  await v2(older.id + '/send', older.starter.token, { index: 0, box: key(), kind: 'file' }, 400)
  await v2(older.id + '/send', older.starter.token, { index: 0, box: key() })
  assert.equal(await older.chunks(), null)
})

// A room with one large file in it, and the check that none of it remains.
async function filled() {
  const one = await room()
  const file = key()
  assert.equal((await one.upload(one.starter.token, file, randomBytes(3 * MiB))).status, 201)
  assert.equal((await one.chunks()).rows, 6)
  const gone = async () => {
    assert.deepEqual(await one.chunks(), { rows: 0, bytes: 0, widest: 0 })
    assert.equal((await one.download(one.guest.token, file)).status, 404)
    assert.equal((await one.upload(one.starter.token, key(), randomBytes(64))).status, 404)
  }
  return { ...one, file, gone }
}

test('no ciphertext is left once either side ends the room', async () => {
  const room = await filled()
  await v2(room.id + '/end', room.guest.token, {})
  await room.gone()
})

test('no ciphertext is left once the host closes the room', async () => {
  const room = await filled()
  assert.equal(await room.close(), true)
  await room.gone()
})

test('no ciphertext is left once the room runs out of time', async () => {
  const room = await filled()
  await relay.mf.dispatchFetch(relay.origin + '/probe/v2:' + room.id, { method: 'POST' })
  const deadline = Date.now() + 5000
  while ((await room.chunks()).rows && Date.now() < deadline) await delay(40)
  // Wiped by the alarm itself, with no request needed.
  assert.deepEqual(await room.chunks(), { rows: 0, bytes: 0, widest: 0 })
  assert.equal((await room.seen()).at(-1).by, 'expiry')
  await room.gone()
})
