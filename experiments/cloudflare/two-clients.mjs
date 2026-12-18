// Operator-supervised trial. Neither client receives the operator bindings.
// Only the share URL travels from one disposable profile to another.
import { execFile } from 'node:child_process'
import { setTimeout as delay } from 'node:timers/promises'
import {
  closeSync, constants, fstatSync, mkdirSync, mkdtempSync, openSync,
  readFileSync, realpathSync, rmSync, writeFileSync,
} from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { pathToFileURL } from 'node:url'
import { key } from '../links/registry.mjs'
import { mintCreator } from './grants.mjs'

const hosted = origin => typeof origin === 'string' &&
  /^https:\/\/pair-pilot\.[a-z0-9-]+\.workers\.dev$/.test(origin)

function operator(file) {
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

function home(root, name, profile) {
  const dir = join(root, name)
  mkdirSync(dir, { mode: 0o700 })
  if (profile) {
    const config = join(dir, '.config', 'pair')
    mkdirSync(config, { recursive: true, mode: 0o700 })
    writeFileSync(join(config, 'links.json'), JSON.stringify(profile), { mode: 0o600, flag: 'wx' })
  }
  return { HOME: dir, CLAUDE_CODE_SESSION_ID: 'synthetic-' + name }
}

// Keep the event loop free for the local harness. Never propagate child
// diagnostics, command lines, URLs, profiles or message text on failure.
function invoke(binary, client, args, input, refusal) {
  return new Promise((resolve, reject) => {
    const child = execFile(binary, ['remote', ...args], {
      cwd: client.HOME, env: client, encoding: 'utf8', timeout: 45000, killSignal: 'SIGKILL',
    }, (error, stdout, stderr) => {
      if (refusal ? error?.code === 1 && stderr.includes(refusal) : !error) resolve(stdout)
      else reject(new Error())
    })
    child.stdin?.on('error', () => {}) // Early refusal can close stdin before the write.
    child.stdin?.end(input)
  })
}

// Only a test harness can substitute an explicit numeric loopback origin.
export async function runDemo(binary, env, origin = env.PILOT_ORIGIN, pinnedGuest = false) {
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
    const question = 'How many seconds are in four minutes?'
    const answer = '240'
    for (const closer of [starter, guest]) {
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
        const url = shared.split('\n').find(line => line.startsWith(origin + '/join/'))
        check(a && url && /^\/join\/[a-zA-Z0-9_-]{43}#[0-9]{13}\.[a-zA-Z0-9_-]{43}$/.test(url.slice(origin.length)))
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
        const fixed = 'Pair link · join request · check pair remote status ' + a
        const delivery = 'queue\n--thread=synthetic-starter\n--message=' + fixed + '\n'
        if (push) {
          step = 'receiving one fixed notice in the simulated queue'
          check(shared.includes('Watching for one request'))
          const deadline = Date.now() + 10000
          while (!readFileSync(queued, 'utf8') && Date.now() < deadline) await delay(100)
          check(readFileSync(queued, 'utf8') === delivery)
        } else {
          const watch = await run('receiving the fixed join notice', starter, ['watch', a])
          check(watch.trim() === fixed)
        }
        const duplicate = await run('suppressing duplicate notices', starter, ['watch', a])
        check(!duplicate.trim())
        if (push) check(readFileSync(queued, 'utf8') === delivery)
        const notice = await run('waiting for the request', starter, ['wait', a])
        const request = /\bRequest ([0-9a-f]{16})\b/i.exec(notice)?.[1]
        check(request && /\bpending\b/i.test(notice))
        const wrong = (request[0] === '0' ? '1' : '0') + request.slice(1)
        await run('requiring starter consent', starter, ['accept', a, request], null, '--confirm')
        await run('rejecting a different request', starter, ['accept', a, wrong, '--confirm'], null, 'request')
        await run('refusing early messages', guest, ['send', b], 'blocked', 'must approve')
        await run('accepting the exact request', starter, ['accept', a, request, '--confirm'])
        const ready = await run('waiting for approval', guest, ['wait', b])
        check(/\bconnected\b/i.test(ready))
        await run('sending the question', starter, ['send', a], question)
        const waiting = await run('waiting for the first message', guest, ['wait', b, '--after', '0'])
        check(waiting.includes('1 of 40') && !waiting.includes(question))
        const received = JSON.parse(await run('reading the question', guest, ['log', b]))
        check(received.length === 1 && received[0].side === 'starter' && received[0].text === question)
        await run('sending the reply', guest, ['send', b], answer)
        const log = JSON.parse(await run('reading the reply', starter, ['log', a]))
        check(log.length === 2 && log[0].side === 'starter' && log[0].text === question &&
          log[1].side === 'guest' && log[1].text === answer)
        const [peer, ownID, peerID] = closer === starter ? [guest, a, b] : [starter, b, a]
        await run('ending the pair', closer, ['end', ownID])
        await run('checking peer revocation', peer, ['status', peerID], null, 'link closed or expired')
        await run('removing peer state', peer, ['end', peerID])
        a = b = undefined
        await run('rejecting replay after closure', other, ['connect', '--confirm'], link, 'link closed or expired')
      } finally {
        // On failure, best effort hang-up before removing the private homes.
        if (a) await invoke(binary, starter, ['end', a]).catch(() => {})
        if (b) await invoke(binary, guest, ['end', b]).catch(() => {})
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
