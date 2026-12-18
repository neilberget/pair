// A real workerd instance with isolated, synthetic bindings and no remote calls.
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
