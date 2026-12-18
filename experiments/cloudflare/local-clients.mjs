// The local demo connects a debug-only loopback transport to a real workerd
// instance. There are no real credentials, public routes or test bypasses in
// the Worker. The guest's only configuration is the pinned loopback origin.
import { withLocalRelay } from '../../gateway/fixture.mjs'
import { runDemo } from './two-clients.mjs'

if (process.argv.length !== 3) throw new Error('Provide the local test build of pair')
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
function intercept(req, res, status) {
  calls++
  if (req.method === 'GET' && status === 200 && nextReadError) {
    res.writeHead(nextReadError).end()
    nextReadError = undefined
    lostReads++
    return true
  }
  // Both messages in the first round reach storage. Lose the first
  // acknowledgement, then lose the second and its recovery read.
  if (req.method === 'POST' && req.url.endsWith('/send')) {
    sends++
    if (sends <= 2 && status === 200) {
      if (sends === 2) faults.failNextRead(503)
      res.destroy()
      return true
    }
  }
  // Only the final room loses its guest token. Count all attempts,
  // including any accidental retry rejected by the already-claimed room.
  if (joinAttempts !== undefined && req.method === 'POST' && req.url.endsWith('/join')) {
    joinAttempts++
    if (joinAttempts === 1 && status === 200) {
      droppedJoin = true
      res.destroy()
      return true
    }
  }
}

await withLocalRelay(
  (env, origin) => runDemo(process.argv[2], env, origin, false, faults),
  intercept,
)
if (lostReads !== 3) throw new Error('Expected interrupted watch, wait and receipt reads')
if (sends !== 7) throw new Error('Expected one send attempt per message across three rounds')
if (!droppedJoin || joinAttempts !== 1) throw new Error('Expected one join attempt on the withdrawn link')
console.log('PASS · local workerd · watch and wait recovered, one watch for a session, receipts, an unused link replaced, no repeated sends or joins, orphaned request withdrawn · ' + calls + ' requests')
