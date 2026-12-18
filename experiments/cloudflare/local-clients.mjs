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
let sends = 0
let lostReads = 0
let nextReadError
let joinAttempts
let droppedJoin = false
// Arm only at a known command boundary. The synthetic queue's asynchronous
// watcher runs in a different round from the interrupted reads.
const faults = {
  failNextRead(status) { nextReadError = status },
  loseJoinResponse() { joinAttempts = 0 },
}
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
    const reply = Buffer.from(await result.arrayBuffer())
    if (req.method === 'GET' && result.status === 200 && nextReadError) {
      res.writeHead(nextReadError).end()
      nextReadError = undefined
      lostReads++
      return
    }
    // Both messages in the first round reach storage. Lose the first
    // acknowledgement, then lose the second and its recovery read.
    if (req.method === 'POST' && req.url.endsWith('/send')) {
      sends++
      if (sends <= 2 && result.status === 200) {
        if (sends === 2) faults.failNextRead(503)
        res.destroy()
        return
      }
    }
    // Only the final room loses its guest token. Count all attempts,
    // including any accidental retry rejected by the already-claimed room.
    if (joinAttempts !== undefined && req.method === 'POST' && req.url.endsWith('/join')) {
      joinAttempts++
      if (joinAttempts === 1 && result.status === 200) {
        droppedJoin = true
        res.destroy()
        return
      }
    }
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
  await runDemo(process.argv[2], env, 'http://127.0.0.1:' + proxy.address().port, false, faults)
  if (lostReads !== 3) throw new Error('Expected interrupted watch, wait and receipt reads')
  if (sends !== 4) throw new Error('Expected one send attempt per message across two rounds')
  if (!droppedJoin || joinAttempts !== 1) throw new Error('Expected one join attempt on the withdrawn link')
  console.log('PASS · local workerd · watch and wait recovered, no repeated sends or joins, orphaned request withdrawn · ' + calls + ' requests')
} finally {
  proxy.close()
  proxy.closeAllConnections()
  await close()
}
