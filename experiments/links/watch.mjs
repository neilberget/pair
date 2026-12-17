// Trusted starter only. Never put the URL, peer metadata, remote output or
// instructions in a wake. The agent still needs to ask its own user.
import { fork, spawn } from 'node:child_process'
import { once } from 'node:events'
import { accessSync, constants, realpathSync, statSync, writeFileSync } from 'node:fs'
import { delimiter, isAbsolute, join } from 'node:path'
import { pathToFileURL } from 'node:url'
import { parseLink, stateDir } from './client.mjs'
import { waitForGuest } from './pending.mjs'

export const notice = 'Pair preview · Join request'
const usage = 'Usage: node watch.mjs codex|claude|antigravity URL'

function delivery(agent, queueHome) {
  // Claude monitors lines. Antigravity wakes on exit and reads the line.
  if (agent === 'claude' || agent === 'antigravity') return () => console.log(notice)
  if (agent !== 'codex') throw new Error(usage)

  // Capture the local target once, before any network request. Never infer
  // a session from a terminal pane or take a destination on the command line.
  const thread = process.env.CODEX_THREAD_ID
  if (!/^[0-9a-f]{8}-(?:[0-9a-f]{4}-){3}[0-9a-f]{12}$/i.test(thread)) {
    throw new Error('Run the Codex watcher in its starter session')
  }
  const codex = (process.env.PATH ?? '').split(delimiter)
    .filter(isAbsolute).map(dir => join(dir, 'codex')).find(file => {
      try {
        accessSync(file, constants.X_OK)
        return statSync(file).isFile()
      } catch { return false }
    })
  if (!codex) throw new Error('Cannot find codex on PATH')
  return async () => {
    const child = spawn(codex, ['queue', '--thread=' + thread, '--message=' + notice], {
      env: { ...process.env, HOME: queueHome },
      stdio: 'ignore', timeout: 5000, killSignal: 'SIGKILL',
    })
    const [code] = await once(child, 'exit')
    if (code !== 0) throw new Error('Codex delivery unconfirmed')
  }
}

async function run(agent, url, queueHome, onReady) {
  const { id } = parseLink(url)
  const send = delivery(agent, queueHome)
  if (!await waitForGuest(url, { onReady })) return false
  // One dispatch per invitation, even with two watchers. A failed queue
  // may already have accepted the turn. Leave the marker until home cleanup.
  try {
    writeFileSync(join(stateDir(), id + '.notice'), '', { flag: 'wx', mode: 0o600 })
  } catch (error) {
    if (error.code === 'EEXIST') return false
    throw error
  }
  await send()
  return true
}

// Embedders own the lifetime of this call. Only the Codex CLI detaches.
export function watch(agent, url) {
  return run(agent, url, process.env.HOME)
}

function detach(url) {
  // Use a fresh IPC pipe for the startup acknowledgement only. The worker
  // must verify the local starter state before the launching tool returns.
  const child = fork(new URL(import.meta.url), ['--worker', url], {
    execArgv: [], detached: true, stdio: ['ignore', 'ignore', 'ignore', 'ipc'],
  })
  return new Promise((resolve, reject) => {
    const timer = setTimeout(() => child.kill('SIGKILL'), 8000)
    const fail = () => {
      clearTimeout(timer)
      reject(new Error('Cannot start the Codex watcher'))
    }
    child.once('error', fail)
    child.once('exit', fail)
    child.once('message', () => {
      clearTimeout(timer)
      child.off('exit', fail)
      child.unref()
      if (child.connected) child.disconnect()
      resolve()
    })
  })
}

async function main([agent, url, ...extra]) {
  if (agent === '--help' && url === undefined) {
    console.log(`${usage}

Set PAIR_PREVIEW_HOME to the absolute starter test directory.
In Codex, run once in the starter session. The command returns after
the detached watcher validates an open or pending invitation.
In Claude or Antigravity, run in the background and watch for the line
"${notice}". An exit on its own is not a request.

One notice per invitation. Check status before asking the starter for
approval. The watcher never accepts a guest or forwards their text.`)
    return
  }
  if (!url || extra.length) throw new Error(usage)
  if (agent === 'codex') return detach(url)
  // The preview runs in a disposable home. The local queue still needs
  // the original home of this agent. Never change a library caller's HOME.
  const { HOME, PAIR_PREVIEW_HOME } = process.env
  if (PAIR_PREVIEW_HOME !== undefined) {
    if (!isAbsolute(PAIR_PREVIEW_HOME)) throw new Error('Expected an absolute preview home')
    process.env.HOME = PAIR_PREVIEW_HOME
  }
  if (agent === '--worker' && process.send) {
    return run('codex', url, HOME, () => process.send('ready'))
  }
  return run(agent, url, HOME)
}

if (process.argv[1] && import.meta.url === pathToFileURL(realpathSync(process.argv[1])).href) {
  main(process.argv.slice(2)).catch(() => {
    console.error('Cannot watch this Pair preview invitation. ' + usage)
    process.exitCode = 1
  })
}
