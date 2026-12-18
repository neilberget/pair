// The local demo connects a debug-only loopback transport to a real workerd
// instance. There are no real credentials, public routes or test bypasses in
// the Worker. The guest's only configuration is the pinned loopback origin.
import { randomBytes } from 'node:crypto'
import { createServer } from 'node:http'
import { fixture } from './fixture.mjs'
import { runDemo } from './two-clients.mjs'

if (process.argv.length !== 3) throw new Error('Provide the local test build of pair')
const env = {
  PILOT_ORIGIN: 'https://pair.example',
  STARTER_CREDENTIAL: randomBytes(32).toString('base64url'),
}
const { mf, close } = await fixture(env)
let calls = 0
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
    const result = await mf.dispatchFetch(env.PILOT_ORIGIN + req.url, {
      method: req.method, headers, body: length ? Buffer.concat(chunks) : undefined, redirect: 'error',
    })
    calls++
    res.writeHead(result.status, { 'Content-Type': 'application/json', 'Cache-Control': 'no-store' })
    res.end(Buffer.from(await result.arrayBuffer()))
  } catch {
    res.writeHead(502).end()
  }
})
try {
  await new Promise((resolve, reject) => {
    proxy.once('error', reject)
    proxy.listen(0, '127.0.0.1', resolve)
  })
  await runDemo(process.argv[2], env, 'http://127.0.0.1:' + proxy.address().port)
  console.log('PASS · two native clients, two rounds through local workerd · ' + calls + ' requests')
} finally {
  proxy.close()
  proxy.closeAllConnections()
  await close()
}
