// A real workerd instance with isolated, synthetic bindings and no remote calls.
import { createServer } from 'node:http'
import { randomBytes } from 'node:crypto'
import { readFileSync } from 'node:fs'
import { fileURLToPath } from 'node:url'
import { build } from 'esbuild'
import { convertV4MiniflareOptions, Miniflare } from 'miniflare'
import { clientDigest } from '../links/client.mjs'

const config = JSON.parse(readFileSync(new URL('./wrangler.json', import.meta.url)))
const bundle = entry => build({
  entryPoints: [fileURLToPath(new URL(entry, import.meta.url))],
  platform: 'node', format: 'esm', bundle: true, write: false, external: ['cloudflare:*'],
})
const worker = bundle(config.main)
const token = () => randomBytes(32).toString('base64url')

export async function fixture(overrides = {}, { persist, inspectExpiry = false } = {}) {
  const bindings = {
    STARTER_CREDENTIAL: token(), PILOT_ACCESS: token(),
    CLIENT_DIGEST: clientDigest, PILOT_ORIGIN: 'https://pair.example',
    ...overrides,
  }
  const code = await (inspectExpiry ? bundle('expiry.fixture.mjs') : worker)
  const mf = new Miniflare(convertV4MiniflareOptions({
    modules: true, script: code.outputFiles[0].text,
    compatibilityDate: config.compatibility_date, compatibilityFlags: config.compatibility_flags,
    bindings, durableObjects: { ROOMS: { className: 'PairRoom', useSQLite: true } },
    resourcePersistencePath: persist, host: '127.0.0.1', cf: false, logRequests: false,
  }))
  await mf.ready
  return {
    mf, origin: bindings.PILOT_ORIGIN, credential: bindings.STARTER_CREDENTIAL,
    access: bindings.PILOT_ACCESS, close: () => mf.dispose(),
  }
}

// Expose only the local native profile API to debug clients. A test can
// replace a response after the real Worker has handled a request.
export async function withLocalRelay(run, intercept) {
  const { mf, close, origin, credential } = await fixture()
  const proxy = createServer(async (req, res) => {
    try {
      if (req.headers.host !== '127.0.0.1:' + proxy.address().port || req.headers.origin ||
          !req.url.startsWith('/v2/')) {
        res.writeHead(403).end()
        return
      }
      const chunks = []
      let length = 0
      for await (const chunk of req) {
        length += chunk.length
        if (length > 8192) {
          res.writeHead(413).end()
          return
        }
        chunks.push(chunk)
      }
      const headers = { authorization: req.headers.authorization, 'content-type': 'application/json' }
      const result = await mf.dispatchFetch(origin + req.url, {
        method: req.method, headers, body: length ? Buffer.concat(chunks) : undefined, redirect: 'error',
      })
      const reply = Buffer.from(await result.arrayBuffer())
      if (intercept?.(req, res, result.status)) return
      res.writeHead(result.status, { 'Content-Type': 'application/json', 'Cache-Control': 'no-store' })
      res.end(reply)
    } catch {
      res.writeHead(502).end()
    }
  })
  try {
    await new Promise((resolve, reject) => {
      proxy.once('error', reject)
      proxy.listen(0, '127.0.0.1', resolve)
    })
    const env = { PILOT_ORIGIN: origin, STARTER_CREDENTIAL: credential }
    return await run(env, 'http://127.0.0.1:' + proxy.address().port)
  } finally {
    proxy.close()
    proxy.closeAllConnections()
    await close()
  }
}
