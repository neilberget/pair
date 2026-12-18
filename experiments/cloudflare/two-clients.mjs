// Operator-supervised trial. Neither client receives the operator bindings.
// Only the share URL travels from one disposable profile to another.
import { execFile } from 'node:child_process'
import { setTimeout as delay } from 'node:timers/promises'
import {
  closeSync, constants, fstatSync, mkdirSync, mkdtempSync, openSync,
  readFileSync, realpathSync, renameSync, rmSync, writeFileSync,
} from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { pathToFileURL } from 'node:url'
import { key } from '../links/registry.mjs'
import { mintCreator } from './grants.mjs'

const hosted = origin => typeof origin === 'string' &&
  /^https:\/\/pair-pilot\.[a-z0-9-]+\.workers\.dev$/.test(origin)

export function operator(file) {
  const fd = openSync(file, constants.O_RDONLY | constants.O_NOFOLLOW | constants.O_NONBLOCK)
  try {
    const stat = fstatSync(fd)
    if (!stat.isFile() || stat.uid !== process.getuid() || (stat.mode & 0o777) !== 0o600 ||
        stat.size > 4096) throw new Error()
    const env = JSON.parse(readFileSync(fd, 'utf8'))
    if (!hosted(env.PILOT_ORIGIN) || !key(env.STARTER_CREDENTIAL) || !key(env.PILOT_ACCESS) ||
        env.STARTER_CREDENTIAL === env.PILOT_ACCESS || !/^[0-9a-f]{64}$/.test(env.CLIENT_DIGEST)) {
      throw new Error()
    }
    return env
  } finally {
    closeSync(fd)
  }
}

export function home(root, name, profile) {
  const dir = join(root, name)
  mkdirSync(dir, { mode: 0o700 })
  if (profile) {
    const config = join(dir, '.config', 'pair')
    mkdirSync(config, { recursive: true, mode: 0o700 })
    writeFileSync(join(config, 'links.json'), JSON.stringify(profile), { mode: 0o600, flag: 'wx' })
  }
  return { HOME: dir, CLAUDE_CODE_SESSION_ID: 'synthetic-' + name }
}

// Only this precise, terminal response distinguishes a closed room from
// a timeout or transport failure. It does not prove a peer read anything.
export class LinkClosed extends Error {}

// Keep the event loop free for the local harness. Never propagate child
// diagnostics, command lines, URLs, profiles or message text on failure.
export function invoke(binary, client, args, input, refusal, timedOut) {
  return new Promise((resolve, reject) => {
    const child = execFile(binary, ['remote', ...args], {
      cwd: client.HOME, env: client, encoding: 'utf8', timeout: 45000, killSignal: 'SIGKILL',
    }, (error, stdout, stderr) => {
      // A wait that only ran out of time exits 3. Its text says so.
      if (timedOut ? error?.code === 3 && stdout.startsWith('Wait timed out.')
        : refusal ? error?.code === 1 && stderr.includes(refusal)
        : !error || (error.code === 3 && args[0] === 'wait')) resolve(stdout)
      else if (!refusal && error?.code === 1 &&
        stderr.includes('link closed or expired. Use remote end to remove its local keys')) reject(new LinkClosed())
      else reject(new Error())
    })
    child.stdin?.on('error', () => {}) // Early refusal can close stdin before the write.
    child.stdin?.end(input)
  })
}

// Only a test harness can substitute an explicit numeric loopback origin.
export async function runDemo(binary, env, origin = env.PILOT_ORIGIN, pinnedGuest = false, faults) {
  let step = 'setting up private clients'
  let root
  const check = ok => { if (!ok) throw new Error() }
  const run = (label, client, args, input, refusal) => {
    step = label
    return invoke(binary, client, args, input, refusal)
  }
  try {
    binary = realpathSync(binary)
    const port = /^http:\/\/127\.0\.0\.1:([1-9][0-9]{3,4})$/.exec(origin)?.[1]
    check((hosted(origin) && origin === env.PILOT_ORIGIN) ||
      (port && +port >= 1024 && +port <= 65535))
    root = mkdtempSync(join(tmpdir(), 'pair-two-clients-'))
    const creator = mintCreator(env, 'demo', Date.now() + 300000)
    check(typeof creator === 'string' && creator.length > 0)
    const starter = home(root, 'starter', { origin, creator })
    const guest = home(root, 'guest', pinnedGuest ? null : { origin })
    const other = home(root, 'other', pinnedGuest ? null : { origin })
    // The second local round exercises automatic delivery. Its isolated
    // PATH has only a stub. A test can never queue to a real agent.
    const queued = join(root, 'notice')
    if (port) {
      writeFileSync(join(root, 'codex'), '#!/bin/sh\nprintf "%s\\n" "$@" >> "$HOME/../notice"\n', { mode: 0o700 })
      writeFileSync(queued, '', { mode: 0o600 })
    }
    const handle = text => text.match(/\bl[0-9a-f]{16}\b/)?.[0]
    const fixedNotice = id => 'Pair link · join request · check pair remote status ' + id
    const messageNotice = id => 'Pair link · new message · read pair remote log ' + id
    const closedNotice = id => 'Pair link · session closed · run pair remote end ' + id
    const delivery = (thread, id) => `queue\n--thread=${thread}\n--message=${fixedNotice(id)}\n`
    const question = 'How many seconds are in four minutes?'
    const answer = '240'
    for (const closer of [starter, guest]) {
      const recovery = port && closer === starter
      const push = port && closer === guest
      if (push) {
        delete starter.CLAUDE_CODE_SESSION_ID
        starter.CODEX_THREAD_ID = 'synthetic-starter'
        starter.PATH = root
      }
      const sessionVar = push ? 'CODEX_THREAD_ID' : 'CLAUDE_CODE_SESSION_ID'
      const wrongSession = { ...starter, [sessionVar]: 'synthetic-wrong' }
      let a, b
      try {
        const shared = await run('sharing', starter, ['share'])
        a = handle(shared)
        const url = shared.split(/\s+/).find(word => word.startsWith(origin + '/join/'))
        check(a && url && /^\/join\/[a-zA-Z0-9_-]{43}#[0-9]{13}\.[a-zA-Z0-9_-]{43}$/.test(url.slice(origin.length)))
        // The starter's agent passes on one line, which the guest pastes into their own agent.
        check(shared.includes('\nI would like to join a remote pair session. Please read the instructions at ' +
          url + ' and follow them.\n'))
        const link = url + '\n'
        const inspected = await run('inspecting', guest, ['inspect'], link)
        check(inspected.includes(new URL(origin).hostname))
        await run('requiring guest consent', guest, ['connect'], link, '--confirm')
        const forged = link.replace(/(#[0-9]+\.)(.)/, (_, prefix, first) =>
          prefix + (first === 'A' ? 'B' : 'A'))
        await run('rejecting a forged grant', other, ['connect', '--confirm'], forged, 'access refused')
        const pending = await run('requesting access', guest, ['connect', '--confirm'], link)
        b = handle(pending)
        check(b && /\bpending\b/i.test(pending))
        await run('rejecting a second guest', other, ['connect', '--confirm'], link, 'link already claimed')
        await run('checking session ownership', wrongSession, ['status', a], null, 'session')
        // No watcher was running at join time. The starter can recover
        // the exact pending decision without a notice or another join.
        let missed
        if (recovery) {
          missed = await run('checking a missed request before starting the watcher', starter, ['status', a])
          check(missed.includes('pending') && missed.includes('0 of 40 messages'))
          check(/\d+s left to approve/.test(missed))
        }
        if (push) {
          step = 'receiving one fixed notice in the simulated queue'
          check(shared.includes('Watching for one request'))
          const deadline = Date.now() + 10000
          while (!readFileSync(queued, 'utf8') && Date.now() < deadline) await delay(100)
          check(readFileSync(queued, 'utf8') === delivery(starter.CODEX_THREAD_ID, a))
        } else {
          if (recovery) faults.failNextRead(429)
          const watch = await run('receiving the fixed join notice', starter, ['watch', a])
          check(watch.trim() === fixedNotice(a))
        }
        const duplicate = await run('suppressing duplicate notices', starter, ['watch', a])
        check(!duplicate.trim())
        if (push) check(readFileSync(queued, 'utf8') === delivery(starter.CODEX_THREAD_ID, a))
        const notice = await run('waiting for the request', starter, ['wait', a])
        const request = /\bRequest ([0-9a-f]{16})\b/i.exec(notice)?.[1]
        check(request && /\bpending\b/i.test(notice))
        if (recovery) check(missed.includes(`remote accept ${a} ${request} --confirm`))
        const wrong = (request[0] === '0' ? '1' : '0') + request.slice(1)
        await run('requiring starter consent', starter, ['accept', a, request], null, '--confirm')
        await run('rejecting a different request', starter, ['accept', a, wrong, '--confirm'], null, 'request')
        await run('refusing early messages', guest, ['send', b], 'blocked', 'must approve')
        const accepted = await run('accepting the exact request', starter, ['accept', a, request, '--confirm'])
        check(accepted.includes(push ? 'Watching for messages' : 'pair remote watch ' + a))
        if (recovery) faults.failNextRead(503)
        const ready = await run('waiting for approval', guest, ['wait', b])
        check(/\bconnected\b/i.test(ready))
        if (recovery) check(handle(ready) === b)
        if (recovery) {
          // The local proxy drops the first successful send response.
          const receipt = await run('recovering a lost send response', starter, ['send', a], question)
          check(receipt.includes('sent · 1 of 40') && !receipt.includes(question))
          const stored = JSON.parse(await run('recovering the sent question', starter, ['log', a]))
          check(stored.length === 1 && stored[0].side === 'starter' && stored[0].text === question)
          // Its own message is not what a starter waits for. Running out of
          // time is neither success nor an error, and the handle stays good.
          step = 'timing out without a reply'
          const idle = await invoke(binary, starter, ['wait', a, '--after', '0'], null, null, true)
          check(idle.includes('1 of 40 messages'))
        } else {
          await run('sending the question', starter, ['send', a], question)
        }
        const waiting = await run('waiting for the first message', guest, ['wait', b, '--after', '0'])
        check(waiting.includes('1 of 40') && !waiting.includes(question))
        check(/About \d+s left in this session/.test(waiting))
        // A watcher says only that something came. Reading stays explicit.
        const told = await run('receiving the fixed message notice', guest, ['watch', b])
        check(told.trim() === messageNotice(b))
        const received = JSON.parse(await run('reading the question', guest, ['log', b]))
        check(received.length === 1 && received[0].side === 'starter' && received[0].text === question)
        if (recovery) {
          await run('losing both receipt and recovery read', guest, ['send', b], answer,
            `send unconfirmed. Do not resend. Check pair remote log ${b}`)
          const stored = JSON.parse(await run('checking the unconfirmed reply', guest, ['log', b]))
          check(stored.length === 2 && stored[1].side === 'guest' && stored[1].text === answer)
        } else {
          await run('sending the reply', guest, ['send', b], answer)
        }
        if (!push) {
          const told = await run('receiving the reply notice', starter, ['watch', a])
          check(told.trim() === messageNotice(a))
        }
        const log = JSON.parse(await run('reading the reply', starter, ['log', a]))
        check(log.length === 2 && log[0].side === 'starter' && log[0].text === question &&
          log[1].side === 'guest' && log[1].text === answer)
        const [peer, ownID, peerID] = closer === starter ? [guest, a, b] : [starter, b, a]
        await run('ending the pair', closer, ['end', ownID])
        await run('checking peer revocation', peer, ['status', peerID], null, 'link closed or expired')
        if (peer === guest || !push) {
          const closed = await run('receiving the fixed closure notice', peer, ['watch', peerID])
          check(closed.trim() === closedNotice(peerID))
        }
        await run('removing peer state', peer, ['end', peerID])
        a = b = undefined
        await run('rejecting replay after closure', other, ['connect', '--confirm'], link, 'link closed or expired')
      } finally {
        // On failure, best effort hang-up before removing the private homes.
        if (a) await invoke(binary, starter, ['end', a]).catch(() => {})
        if (b) await invoke(binary, guest, ['end', b]).catch(() => {})
      }
    }
    if (port) {
      // Each detached watcher gets a private PATH and queue file. Replacing
      // a broken executable must never affect an earlier or later room.
      for (const retry of [true, false]) {
        const name = retry ? 'missing-interpreter' : 'unconfirmed'
        const { HOME } = home(root, name, { origin, creator })
        const owner = { HOME, PATH: HOME, CODEX_THREAD_ID: 'synthetic-' + name }
        const queue = join(HOME, 'notice')
        const program = join(HOME, 'codex')
        const stub = '#!/bin/sh\nprintf "%s\\n" "$@" >> "$HOME/notice"\n'
        writeFileSync(queue, '', { mode: 0o600 })
        if (retry) writeFileSync(program, `#!${HOME}/missing\n`, { mode: 0o700 })
        let a, b
        const untilNotice = async expected => {
          const deadline = Date.now() + 12000
          do {
            const status = await run('waiting for ' + expected, owner, ['status', a])
            if (status.includes(expected)) return status
            await delay(300)
          } while (Date.now() < deadline)
          throw new Error()
        }
        try {
          const shared = await run('sharing with a broken queue', owner, ['share'])
          a = handle(shared)
          const url = shared.split(/\s+/).find(word => word.startsWith(origin + '/join/'))
          check(a && url && shared.includes(retry ? 'Watching for one request' : 'No background notice available'))
          b = handle(await run('requesting access with a broken queue', guest, ['connect', '--confirm'], url + '\n'))
          check(b)
          if (retry) {
            // Observe a real failed spawn before restoring the stub. Do
            // not depend on how quickly the background watcher starts.
            await untilNotice('Notice retrying')
            check(!readFileSync(queue, 'utf8'))
            writeFileSync(program + '.new', stub, { mode: 0o700 })
            renameSync(program + '.new', program)
          } else {
            // Start this watcher in the foreground so status can't merely
            // reflect its temporary pre-delivery claim of Unconfirmed.
            writeFileSync(program, stub + 'exit 1\n', { mode: 0o700 })
            await run('reporting an uncertain delivery', owner, ['watch', a], null, 'Notice delivery unconfirmed')
          }
          const expected = retry ? 'Notice queued' : 'Notice delivery unconfirmed'
          const status = await untilNotice(expected)
          const request = /\bRequest [0-9a-f]{16}\b/.exec(status)?.[0]
          const sent = delivery(owner.CODEX_THREAD_ID, a)
          check(request && readFileSync(queue, 'utf8') === sent)
          const duplicate = await run('suppressing a repeated queue attempt', owner, ['watch', a])
          check(!duplicate.trim())
          const current = await run('checking the request after a second watch', owner, ['status', a])
          check(current.includes(expected) && current.includes(request) && current.includes('0 of 40 messages'))
          await run('withdrawing after a queue failure', owner, ['end', a])
          await run('removing the guest record', guest, ['end', b])
          a = b = undefined
          check(readFileSync(queue, 'utf8') === sent)
        } finally {
          if (a) await invoke(binary, owner, ['end', a]).catch(() => {})
          if (b) await invoke(binary, guest, ['end', b]).catch(() => {})
        }
      }
      // The guest never received its token. Its pending request exists,
      // but only the starter can withdraw it. Never repeat the join.
      const owner = home(root, 'withdrawn', { origin, creator })
      let id
      try {
        const shared = await run('sharing a link for a lost join response', owner, ['share'])
        id = handle(shared)
        const url = shared.split(/\s+/).find(word => word.startsWith(origin + '/join/'))
        check(id && url)
        faults.loseJoinResponse()
        await run('losing the join response', guest, ['connect', '--confirm'], url + '\n',
          'ask the starter for a fresh link')
        const status = await run('checking the orphaned request', owner, ['status', id])
        check(status.includes('pending') && status.includes('0 of 40 messages') &&
          /\d+s left to approve/.test(status) && /\bRequest [0-9a-f]{16}\b/.test(status))
        await run('withdrawing the link after a lost join response', owner, ['end', id])
        id = undefined
      } finally {
        if (id) await invoke(binary, owner, ['end', id]).catch(() => {})
      }
    }
  } catch {
    throw new Error('Two-client check failed while ' + step)
  } finally {
    if (root) {
      try { rmSync(root, { recursive: true, force: true }) }
      catch { throw new Error('Could not remove the disposable client homes') }
    }
  }
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  try {
    const [, , binary, file, flag] = process.argv
    if (!binary || !file || process.argv.length > 5 || (flag !== undefined && flag !== '--pinned-guest')) {
      throw new Error()
    }
    const env = operator(file)
    await runDemo(binary, env, env.PILOT_ORIGIN, flag === '--pinned-guest')
    console.log('PASS · two independent clients, both approvals, encrypted replies, session binding, replay refused, either side can end')
  } catch (error) {
    console.error(error.message.startsWith('Two-client check failed while ') ? error.message :
      'Two-client check failed. Use a trusted Pair binary and a private operator file.')
    process.exitCode = 1
  }
}
