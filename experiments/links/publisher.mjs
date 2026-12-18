// Local stand-in for a release publisher. The trial driver supplies both
// the URL and digest to the guest independently of the invitation service.
import { execFileSync } from 'node:child_process'
import { createHash } from 'node:crypto'
import { once } from 'node:events'
import { closeSync, constants, fstatSync, mkdtempSync, openSync, readSync, realpathSync, rmSync,
  utimesSync, writeFileSync } from 'node:fs'
import { createServer } from 'node:http'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { pathToFileURL } from 'node:url'

const files = ['client.mjs', 'guest.mjs']
const limit = 128 * 1024
const path = '/pair-preview.tar'

// Snapshot just the two regular files into a private directory. This also
// keeps checkout permissions, links, timestamps and attributes out of tar.
function snapshot(name, dir) {
  const fd = openSync(new URL(name, import.meta.url),
    constants.O_RDONLY | constants.O_NOFOLLOW | constants.O_NONBLOCK)
  try {
    const stat = fstatSync(fd)
    if (!stat.isFile() || !stat.size || stat.size > limit) throw new Error('Invalid preview source')
    const data = Buffer.alloc(stat.size)
    if (readSync(fd, data) !== stat.size) throw new Error('Short read of preview source')
    const dest = join(dir, name)
    writeFileSync(dest, data, { flag: 'wx', mode: 0o600 })
    utimesSync(dest, 0, 0)
  } finally {
    closeSync(fd)
  }
}

function archive() {
  const dir = mkdtempSync(join(tmpdir(), 'pair-publisher-'))
  try {
    for (const name of files) snapshot(name, dir)
    return execFileSync('tar', ['-cf', '-', '--format=ustar', '--numeric-owner',
      '--owner=0', '--group=0', '-C', dir, ...files], {
      env: { PATH: '/usr/bin:/bin', LC_ALL: 'C', COPYFILE_DISABLE: '1' },
      timeout: 5000, maxBuffer: limit,
    })
  } finally {
    rmSync(dir, { recursive: true, force: true })
  }
}

export async function publish() {
  const bytes = archive()
  const sha256 = createHash('sha256').update(bytes).digest('hex')
  const service = createServer({
    maxHeaderSize: 8192, requestTimeout: 5000, headersTimeout: 4000,
    keepAliveTimeout: 1500, connectionsCheckingInterval: 1000,
  }, (req, res) => {
    res.setHeader('Cache-Control', 'no-store')
    res.setHeader('X-Content-Type-Options', 'nosniff')
    res.setHeader('Cross-Origin-Resource-Policy', 'same-origin')
    if (req.headersDistinct.host?.length !== 1 || req.headers.host !== host ||
        (req.headers.origin !== undefined && req.headers.origin !== origin)) {
      return res.writeHead(403).end()
    }
    if (req.method !== 'GET' && req.method !== 'HEAD') {
      return res.writeHead(405, { Allow: 'GET, HEAD' }).end()
    }
    if (req.url !== path) return res.writeHead(404).end()
    res.writeHead(200, {
      'Content-Type': 'application/x-tar',
      'Content-Disposition': 'attachment; filename="pair-preview.tar"',
      'Content-Length': bytes.length,
    })
    res.end(req.method === 'GET' ? bytes : undefined)
  })
  service.maxConnections = 16
  service.listen(0, '127.0.0.1')
  await once(service, 'listening')
  const host = '127.0.0.1:' + service.address().port
  const origin = 'http://' + host
  return { service, url: origin + path, sha256 }
}

// Separate supervisor process for the two-agent rehearsal. Never give
// either a signing capability or an executable via the invitation service.
if (process.argv[1] && import.meta.url === pathToFileURL(realpathSync(process.argv[1])).href) {
  const dir = mkdtempSync(join(tmpdir(), 'pair-catalog-'))
  process.once('exit', () => rmSync(dir, { recursive: true, force: true }))
  process.once('SIGINT', () => process.exit(130))
  process.once('SIGTERM', () => process.exit(143))
  const { url, sha256 } = await publish()
  const file = join(dir, 'release.json')
  writeFileSync(file, JSON.stringify({ url, sha256 }), { flag: 'wx', mode: 0o600 })
  console.log('Supervisor release record · ' + file)
  console.log('Supply only to your own test guest, separately from any invitation. Expires in 10 minutes.')
  setTimeout(() => process.exit(0), 600000).unref()
}
