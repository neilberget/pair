import assert from 'node:assert/strict'
import test from 'node:test'
import { channel, freshKey, parseLink, inviteCode } from './client.mjs'

const local = 'http://127.0.0.1:4567'

test('only exact local preview links with canonical 32-byte IDs are accepted', () => {
  const id = Buffer.alloc(32, 255).toString('base64url')
  const url = local + '/join/' + id
  for (const port of [1024, 65535]) {
    const origin = 'http://127.0.0.1:' + port
    assert.deepEqual(parseLink(origin + '/join/' + id), { origin, id })
  }
  for (const invalid of [
    ...['localhost', '127.1', '127.0.0.1.example', 'user@127.0.0.1', '[::1]']
      .map(host => url.replace('127.0.0.1', host)),
    ...['1023', '04567', '65536'].map(port => url.replace('4567', port)),
    url.replace('http:', 'https:'), url.replace('/join/', '/other/../join/'),
    url + '/', url + '#fragment', url + '?query', url + '\n',
    url.slice(0, -1), url + '=', url.slice(0, -1) + 'B', // Non-zero padding bits.
  ]) assert.throws(() => parseLink(invalid))
})

test('proofs and boxes are tied to both keys, roles, the whole URL and the guest label', () => {
  const a = freshKey(), b = freshKey(), other = freshKey()
  const url = local + '/join/' + inviteCode(a.x)
  const guest = { name: 'Maya', key: b.x }
  const host = channel(url, 'starter', a, guest, a.x)
  const peer = channel(url, 'guest', b, guest, a.x)
  host.verify('guest', peer.prove())
  peer.verify('starter', host.prove())
  assert.throws(() => host.verify('guest', host.prove()))
  assert.throws(() => channel(url, 'guest', other, guest, a.x))
  assert.throws(() => channel(url, 'starter', other, guest, a.x))

  assert.throws(() => channel(url, 'guest', b, guest, other.x))
  assert.throws(() => channel(local + '/join/' + inviteCode(a.x, 'wrong build'), 'guest', b, guest, a.x))
  const text = 'One synthetic message · 例'
  const entry = { side: 'guest', box: peer.seal(1, text) }
  assert.deepEqual(host.open(entry, 1), { side: 'guest', text })
  assert.ok(!Buffer.from(entry.box, 'base64url').includes(Buffer.from(text)))
  for (const mismatch of [
    channel(url, 'starter', a, { ...guest, name: 'May' }, a.x),
    channel(url, 'starter', a, { ...guest, key: other.x }, a.x),
    channel(url.replace(inviteCode(a.x), inviteCode(other.x)), 'starter', other, guest, other.x),
    channel(url.replace('4567', '4568'), 'starter', a, guest, a.x),
  ]) {
    assert.throws(() => mismatch.verify('guest', peer.prove()))
    assert.throws(() => mismatch.open(entry, 1))
  }
  assert.throws(() => host.open(entry, 0))
  assert.throws(() => host.open({ ...entry, side: 'starter' }, 1))
  assert.throws(() => host.open({ ...entry, box: entry.box + '=' }, 1))
  // Change one bit in the nonce, authentication tag and ciphertext in turn.
  for (const offset of [0, 12, 28]) {
    const bytes = Buffer.from(entry.box, 'base64url')
    bytes[offset] ^= 1
    assert.throws(() => host.open({ ...entry, box: bytes.toString('base64url') }, 1))
  }
})
