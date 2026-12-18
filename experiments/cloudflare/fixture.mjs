// The gateway's local workerd, running the /api wrapper in worker.mjs with
// the two extra bindings only that wrapper reads.
import { randomBytes } from 'node:crypto'
import { fixture as gateway } from '../../gateway/fixture.mjs'
import { clientDigest } from '../links/client.mjs'

export async function fixture(overrides = {}, options = {}) {
  const bindings = {
    PILOT_ACCESS: randomBytes(32).toString('base64url'), CLIENT_DIGEST: clientDigest, ...overrides,
  }
  const relay = await gateway(bindings, { ...options, entry: new URL('./worker.mjs', import.meta.url) })
  return { ...relay, access: bindings.PILOT_ACCESS }
}
