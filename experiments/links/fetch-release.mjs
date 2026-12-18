// The test supervisor supplies the publisher address and SHA-256 independently
// of the invitation. This module neither imports nor launches the downloaded code.
import { createHash } from 'node:crypto'
import { mkdtempSync, readFileSync, realpathSync, rmSync, writeFileSync } from 'node:fs'
import { get } from 'node:http'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { pathToFileURL } from 'node:url'

const maxBytes = 128 * 1024

async function download(url) {
  const response = await new Promise((resolve, reject) => {
    get(url, { agent: false, signal: AbortSignal.timeout(5000) }, resolve).on('error', reject)
  })
  if (response.statusCode !== 200) {
    response.destroy()
    throw new Error('Pair release unavailable')
  }
  const chunks = []
  let bytes = 0
  for await (const part of response) {
    bytes += part.length
    if (bytes > maxBytes) throw new Error('Oversized Pair release')
    chunks.push(part)
  }
  return Buffer.concat(chunks)
}

function check(ok) {
  if (!ok) throw new Error('Invalid Pair release archive')
}

function octal(field) {
  const text = field.toString('latin1')
  check(/^[0-7]+[ \0]+$/.test(text))
  return parseInt(text, 8)
}

// Read only the two regular entries in the publisher's ustar format.
// No archive-supplied paths, links, permissions or other metadata are applied.
function files(archive) {
  const zero = byte => byte === 0
  const entries = []
  let offset = 0
  for (const name of ['client.mjs', 'guest.mjs']) {
    const header = archive.subarray(offset, offset + 512)
    check(header.length === 512 && header.toString('latin1', 257, 265) === 'ustar\x0000')
    check(header.toString('latin1', 0, name.length) === name &&
      header.subarray(name.length, 100).every(zero) && header.subarray(345, 500).every(zero))
    check(header[156] === 48 && header.subarray(157, 257).every(zero))
    const sum = header.reduce((n, byte, i) => n + (i >= 148 && i < 156 ? 32 : byte), 0)
    check(sum === octal(header.subarray(148, 156)))
    const size = octal(header.subarray(124, 136))
    offset += 512
    const end = offset + size
    check(size > 0 && end <= archive.length)
    entries.push([name, archive.subarray(offset, end)])
    offset += Math.ceil(size / 512) * 512
    check(archive.subarray(end, offset).every(zero))
  }
  check(archive.length % 512 === 0 && archive.length >= offset + 1024 &&
    archive.subarray(offset).every(zero))
  return entries
}

export async function fetchRelease({ url, sha256, confirm, parent } = {}) {
  if (confirm !== true) throw new Error('Ask the guest before downloading Pair')
  const match = typeof url === 'string' &&
    /^http:\/\/127\.0\.0\.1:([1-9][0-9]{3,4})\/pair-preview\.tar$/.exec(url)
  if (!match || +match[1] < 1024 || +match[1] > 65535 ||
      typeof sha256 !== 'string' || !/^[0-9a-f]{64}$/.test(sha256)) {
    throw new Error('Expected an independent local Pair release URL and SHA-256')
  }
  const archive = await download(url)
  if (createHash('sha256').update(archive).digest('hex') !== sha256) {
    throw new Error('Pair release digest mismatch')
  }
  const entries = files(archive)
  const dir = mkdtempSync(join(realpathSync(parent ?? tmpdir()), 'pair-release-'))
  try {
    for (const [name, bytes] of entries) {
      writeFileSync(join(dir, name), bytes, { flag: 'wx', mode: 0o600 })
    }
    return dir
  } catch (error) {
    rmSync(dir, { recursive: true, force: true })
    throw error
  }
}

// Optional standalone verifier from the supervisor. No import from the
// checkout, invitation or release. A record cannot set a path or grant consent.
async function main(args) {
  if (args.length !== 3 || args[2] !== '--confirm') {
    throw new Error('After approval use node fetch-release.mjs RELEASE.json INVITATION --confirm')
  }
  const [file, invitation] = args
  const match = /^http:\/\/127\.0\.0\.1:([1-9][0-9]{3,4})\/join\/[A-Za-z0-9_-]{43}$/.exec(invitation)
  if (!match || +match[1] < 1024 || +match[1] > 65535) throw new Error('Expected a local invitation')
  const { url, sha256 } = JSON.parse(readFileSync(file, 'utf8'))
  if (url === 'http://127.0.0.1:' + match[1] + '/pair-preview.tar') {
    throw new Error('The invitation service cannot supply the release')
  }
  console.log(await fetchRelease({ url, sha256, confirm: true }))
}

if (process.argv[1] && import.meta.url === pathToFileURL(realpathSync(process.argv[1])).href) {
  main(process.argv.slice(2)).catch(error => {
    console.error(error instanceof SyntaxError ? 'Invalid release record' : error.message)
    process.exitCode = 1
  })
}
