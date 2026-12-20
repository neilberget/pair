// Operator-supervised trial. Neither client receives the operator bindings.
// Only the share URL travels from one disposable profile to another.
import { execFile, spawn } from 'node:child_process'
import { setTimeout as delay } from 'node:timers/promises'
import {
  closeSync, constants, fstatSync, mkdirSync, mkdtempSync, openSync,
  readFileSync, realpathSync, renameSync, rmSync, writeFileSync,
} from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { pathToFileURL } from 'node:url'
import { key } from '../../gateway/registry.mjs'
import { mintCreator } from '../../gateway/grants.mjs'

const hosted = origin => typeof origin === 'string' &&
  /^https:\/\/pair-pilot\.[a-z0-9-]+\.workers\.dev$/.test(origin)

export function operator(file) {
  const fd = openSync(file, constants.O_RDONLY | constants.O_NOFOLLOW | constants.O_NONBLOCK)
  try {
    const stat = fstatSync(fd)
    if (!stat.isFile() || stat.uid !== process.getuid() || (stat.mode & 0o777) !== 0o600 ||
        stat.size > 4096) throw new Error()
    const env = JSON.parse(readFileSync(fd, 'utf8'))
    if (!hosted(env.PILOT_ORIGIN) || !key(env.STARTER_CREDENTIAL)) throw new Error()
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
      // A wait or receive that only ran out of time exits 3. Its text says so.
      if (timedOut ? error?.code === 3 && /^(Wait timed out|Nothing new)/.test(stdout)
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

// A watch that runs for a whole session. Only its fixed lines are kept.
export function follow(binary, client, handle) {
  const lines = []
  const child = spawn(binary, ['remote', 'watch', handle], {
    cwd: client.HOME, env: client, stdio: ['ignore', 'pipe', 'ignore'],
  })
  let rest = ''
  child.stdout.setEncoding('utf8').on('data', text => {
    const parts = (rest + text).split('\n')
    rest = parts.pop()
    lines.push(...parts)
  })
  const ended = new Promise(resolve => child.once('close', code => resolve(code)))
  const reach = async count => {
    const deadline = Date.now() + 20000
    while (lines.length < count && Date.now() < deadline) await delay(100)
    return lines.slice()
  }
  return { reach, ended, stop: () => child.kill('SIGKILL') }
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
    const messageNotice = (id, count) =>
      `Pair link · new message · ${count} so far · read pair remote receive ${id}`
    const closedNotice = id => 'Pair link · session closed · run pair remote end ' + id
    const unusedNotice = id =>
      'Pair link · link ended unused · for a fresh one run pair remote share --again ' + id
    const same = (lines, expected) => lines.length === expected.length &&
      lines.every((line, i) => line === expected[i])
    const queue = async text => {
      const deadline = Date.now() + 15000
      while (!readFileSync(queued, 'utf8').includes(text) && Date.now() < deadline) await delay(100)
      return readFileSync(queued, 'utf8')
    }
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
        // The starter can say when the link runs out, and how to replace it.
        const lifetime = shared.match(/expires at \d\d:\d\d(?: \S+)?, in (.+)\n/)?.[1]
        check(lifetime && (!port || lifetime === '30 minutes') &&
          shared.includes('pair remote share --again ' + a))
        // The starter's agent passes on one line, which the guest pastes into their own agent.
        check(shared.includes('\nI would like to join a remote pair session. Please read the instructions at ' +
          url + ' and follow them.\n'))
        const link = url + '\n'
        const inspected = await run('inspecting', guest, ['inspect'], link)
        check(inspected.includes(new URL(origin).hostname) && /s left, until \d\d:\d\d/.test(inspected))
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
          check(missed.includes('pending') && missed.includes('0 of 100 messages'))
          check(/\d+s left to approve/.test(missed))
        }
        if (push) {
          step = 'receiving one fixed notice in the simulated queue'
          check(shared.includes('Watching for one request'))
          check(await queue(fixedNotice(a)) === delivery(starter.CODEX_THREAD_ID, a))
        } else {
          if (recovery) faults.failNextRead(429)
          const watch = await run('receiving the fixed join notice', starter, ['watch', a, '--once'])
          check(watch.trim() === fixedNotice(a))
        }
        // In the queue round the first watcher is still running, and a second ends at once.
        const duplicate = await run('suppressing duplicate notices', starter, ['watch', a, '--once'])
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
        const limit = ready.match(/\b0 of (\d+) messages\b/)?.[1]
        check(/\bconnected\b/i.test(ready) && limit && (!port || limit === '100'))
        if (recovery) check(handle(ready) === b)
        if (recovery) {
          // The local proxy drops the first successful send response.
          const receipt = await run('recovering a lost send response', starter, ['send', a], question)
          check(receipt.includes(`sent · 1 of ${limit} ·`) && !receipt.includes(question))
          const stored = JSON.parse(await run('recovering the sent question', starter, ['log', a]))
          check(stored.length === 1 && stored[0].side === 'starter' && stored[0].text === question)
          // Its own message is not what a starter waits for. Running out of
          // time is neither success nor an error, and the handle stays good.
          step = 'timing out without a reply'
          const idle = await invoke(binary, starter, ['wait', a, '--after', '0'], null, null, true)
          check(idle.includes(`1 of ${limit} messages`))
        } else {
          await run('sending the question', starter, ['send', a], question)
        }
        const waiting = await run('waiting for the first message', guest, ['wait', b, '--after', '0'])
        check(waiting.includes(`1 of ${limit} messages`) && !waiting.includes(question))
        check(/About \d+s left in this session/.test(waiting))
        // A watcher says only that something came. Reading stays explicit.
        const told = await run('receiving the fixed message notice', guest, ['watch', b, '--once'])
        check(told.trim() === messageNotice(b, 1))
        const received = JSON.parse(await run('reading the question', guest, ['log', b]))
        check(received.length === 1 && received[0].side === 'starter' && received[0].text === question)
        // Reading it leaves a receipt. A relay from before receipts gives none.
        const receipt = await run('checking the receipt', starter, ['status', a])
        check(port ? receipt.includes('The other agent has been shown your message')
          : /has been shown your message|No receipt yet/.test(receipt))
        if (recovery) {
          await run('losing both receipt and recovery read', guest, ['send', b], answer,
            `send unconfirmed. Do not resend. Check pair remote log ${b}`)
          const stored = JSON.parse(await run('checking the unconfirmed reply', guest, ['log', b]))
          check(stored.length === 2 && stored[1].side === 'guest' && stored[1].text === answer)
        } else {
          await run('sending the reply', guest, ['send', b], answer)
        }
        if (push) {
          // The watcher that announced the request is still the only one. It
          // keeps quiet just after this session's own send, then tells once.
          step = 'receiving the reply notice in the simulated queue'
          check((await queue(messageNotice(a, 2))) === delivery(starter.CODEX_THREAD_ID, a) +
            `queue\n--thread=${starter.CODEX_THREAD_ID}\n--message=${messageNotice(a, 2)}\n`)
        } else {
          const told = await run('receiving the reply notice', starter, ['watch', a, '--once'])
          check(told.trim() === messageNotice(a, 2))
        }
        const log = JSON.parse(await run('reading the reply', starter, ['log', a]))
        check(log.length === 2 && log[0].side === 'starter' && log[0].text === question &&
          log[1].side === 'guest' && log[1].text === answer)
        const [peer, ownID, peerID] = closer === starter ? [guest, a, b] : [starter, b, a]
        await run('ending the pair', closer, ['end', ownID])
        await run('checking peer revocation', peer, ['status', peerID], null, 'link closed or expired')
        if (peer === guest || !push) {
          const closed = await run('receiving the fixed closure notice', peer, ['watch', peerID, '--once'])
          check(closed.trim() === closedNotice(peerID))
        } else {
          step = 'receiving the closure notice in the simulated queue'
          const all = (await queue(closedNotice(peerID))).split('--message=').slice(1).map(m => m.split('\n')[0])
          check(same(all, [fixedNotice(a), messageNotice(a, 2), closedNotice(a)]))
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
    {
      // One watch for a whole session, receive in place of wait and log, and
      // a fresh link for one that went unused.
      const owner = home(root, 'live', { origin, creator })
      let a, b, watcher
      try {
        const first = await run('sharing a link that goes unused', owner, ['share'])
        const old = handle(first)
        const stale = first.split(/\s+/).find(word => word.startsWith(origin + '/join/'))
        check(old && stale)
        a = old
        watcher = follow(binary, owner, a)
        b = handle(await run('requesting access before withdrawing', guest, ['connect', '--confirm'], stale + '\n'))
        check(b && same(await watcher.reach(1), [fixedNotice(a)]))
        step = 'starting a second watcher'
        check(!(await invoke(binary, owner, ['watch', a])).trim())
        await run('withdrawing the request', guest, ['end', b])
        b = undefined
        // Neither expiry nor a withdrawn request leaves a session. One fixed line says so.
        check(same(await watcher.reach(2), [fixedNotice(a), unusedNotice(a)]) && await watcher.ended === 0)
        const again = await run('replacing the unused link', owner, ['share', '--again', a])
        a = handle(again)
        const url = again.split(/\s+/).find(word => word.startsWith(origin + '/join/'))
        check(a && a !== old && url && url !== stale)
        await run('forgetting the replaced link', owner, ['status', old], null, 'no link with this handle here')
        await run('refusing the replaced link', other, ['connect', '--confirm'], stale + '\n', 'link closed or expired')
        await run('refusing a guest who asks for a link', guest, ['share'], null, 'Starting needs a starter profile')
        await run('refusing a handle from another client', guest, ['share', '--again', a], null, 'no link with this handle here')

        watcher = follow(binary, owner, a)
        b = handle(await run('requesting access to the fresh link', guest, ['connect', '--confirm'], url + '\n'))
        check(b && same(await watcher.reach(1), [fixedNotice(a)]))
        const pending = await run('reading the request', owner, ['status', a])
        const request = /\bRequest ([0-9a-f]{16})\b/.exec(pending)?.[1]
        const accepted = await run('accepting with the watch still running', owner, ['accept', a, request, '--confirm'])
        check(accepted.includes('Your watch is still running') && !accepted.includes('Monitor'))
        await run('refusing a second link for an accepted session', owner, ['share', '--again', a], null,
          'without an accepted session')
        check((await run('waiting for approval', guest, ['wait', b])).includes('connected'))

        // What arrives while a receive waits is its answer, and no notice.
        // The text is what stands between the markers of a here-document.
        const text = 'one "two" $HOME `three`\n  four · 五'
        step = 'receiving while waiting'
        const waiting = invoke(binary, owner, ['receive', a])
        await delay(2500)
        await run('sending formatted text', guest, ['send', b], text + '\n')
        const got = JSON.parse(await waiting)
        check(got.length === 1 && got[0].n === 1 && got[0].side === 'guest' && got[0].text === text)
        await run('replying', owner, ['send', a], answer)
        const reply = JSON.parse(await run('receiving only the unread reply', guest, ['receive', b]))
        check(reply.length === 1 && reply[0].n === 2 && reply[0].side === 'starter' && reply[0].text === answer)
        const shown = await run('checking both receipts', owner, ['status', a])
        check(port ? shown.includes('The other agent has been shown your message')
          : /has been shown your message|No receipt yet/.test(shown))
        // An idle agent is told once, with the count, after its own send has settled.
        await run('sending to an idle agent', guest, ['send', b], question)
        check(same(await watcher.reach(2), [fixedNotice(a), messageNotice(a, 3)]))
        const next = JSON.parse(await run('receiving after the notice', owner, ['receive', a]))
        check(next.length === 1 && next[0].n === 3 && next[0].text === question)
        if (port) {
          step = 'receiving nothing new'
          const idle = await invoke(binary, owner, ['receive', a], null, null, true)
          check(idle.includes('3 of 100 messages') && !idle.includes(question) &&
            idle.includes('The other agent has been shown your message'))
        }
        await run('ending from the guest', guest, ['end', b])
        b = undefined
        // Three events, three lines: nothing for what was read in time, nothing twice.
        check(same(await watcher.reach(3), [fixedNotice(a), messageNotice(a, 3), closedNotice(a)]) &&
          await watcher.ended === 0)
        await run('receiving after closure', owner, ['receive', a], null, 'link closed or expired')
        await run('removing the starter record', owner, ['end', a])
        await run('receiving after the end', owner, ['receive', a], null, 'no link with this handle here')
        a = undefined
      } finally {
        watcher?.stop()
        if (a) await invoke(binary, owner, ['end', a]).catch(() => {})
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
            await run('reporting an uncertain delivery', owner, ['watch', a, '--once'], null, 'Notice delivery unconfirmed')
          }
          const expected = retry ? 'Notice queued' : 'Notice delivery unconfirmed'
          const status = await untilNotice(expected)
          const request = /\bRequest [0-9a-f]{16}\b/.exec(status)?.[0]
          const sent = delivery(owner.CODEX_THREAD_ID, a)
          check(request && readFileSync(queue, 'utf8') === sent)
          const duplicate = await run('suppressing a repeated queue attempt', owner, ['watch', a, '--once'])
          check(!duplicate.trim())
          const current = await run('checking the request after a second watch', owner, ['status', a])
          check(current.includes(expected) && current.includes(request) && current.includes('0 of 100 messages'))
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
        check(status.includes('pending') && status.includes('0 of 100 messages') &&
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
    console.log('PASS · two independent clients, both approvals, encrypted replies, one watch for a session, an unused link replaced, session binding, replay refused, either side can end')
  } catch (error) {
    console.error(error.message.startsWith('Two-client check failed while ') ? error.message :
      'Two-client check failed. Use a trusted Pair binary and a private operator file.')
    process.exitCode = 1
  }
}
