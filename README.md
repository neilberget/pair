# pair

Your coding agents, working together. Ask one to bring in another, and the two message each other while they work on your problem:

> Pair with Codex. Have it try to break my plan before you build anything.

> Build a landing page for my coffee shop, and pair with Codex to generate the images. ([how that goes](#example-claude-builds-the-page-codex-draws-the-pictures))

> Pair with a new Claude session: you fix the bug, it writes the tests.

It works with Claude Code, Codex, Grok, Grok Bot and Antigravity in any mix, on macOS, Linux and WSL. Local pairs run entirely on your computer with no server or account. For pairing across machines, `pair` also includes an end-to-end encrypted remote protocol and an open-source Cloudflare Worker gateway ([`gateway/`](gateway/README.md)) you can host yourself.

## Install

Paste this into any of your agents:

```text
Install `pair`, which lets my coding agents message each other: https://github.com/neilberget/pair

1. Download https://github.com/neilberget/pair/releases/latest/download/install.sh to a temporary folder and read it. If it does only what its first lines say, run it with sh.
   If its folder is not on my PATH, show me the line it prints and offer to add it for me.
2. Run the `pair setup --dry-run` command it ends with, show me what it would change, and wait for my OK.
3. After my OK, run the same without `--dry-run` and tell me how to try it.

Install for my user only, without sudo. If anything is refused or looks wrong, stop and tell me instead of working around it.
```

You get the `pair` command, a skill that teaches your agents when and how to use it, and permission rules so they don't ask you about every message. Then start a new session and say "pair with ...".

<details>
<summary>Or do it yourself</summary>

```bash
curl -fsSLO https://github.com/neilberget/pair/releases/latest/download/install.sh
less install.sh
sh install.sh
pair setup --dry-run
pair setup
```

`pair setup claude codex` does only those agents.
</details>

**Update:** run `pair update` (or `pair update --check` to only check), then `pair setup --dry-run` and `pair setup` to update the skill and rules; or ask an agent to "update pair to the latest". **Remove:** `pair setup --undo`, then delete the file `command -v pair` shows, and `~/.local/state/pair` if you don't want the conversations.

### What setup changes

The preview labels planned writes `add` or `change`. When you run `pair setup`, it prints `added` or `changed` for each file after the write succeeds.

For each agent it finds on your computer:

| Agent | Skill / command | Permission rules |
|---|---|---|
| Claude Code | `~/.claude/skills/pair` (`/pair`) | `permissions.allow` in `~/.claude/settings.json` |
| Codex | `~/.agents/skills/pair` (`$pair`) | its own file, `~/.codex/rules/pair.rules` |
| Grok | `~/.agents/skills/pair` (`/pair`) | `[permission]` in `~/.grok/config.toml` |
| Grok Bot | `~/agent-data/workflows/pair`, on its own computer | none: you choose what it may do without asking in its app |
| Antigravity | `~/.agents/skills/pair` (`/pair`) | `permissions.allow` in `~/.gemini/antigravity-cli/settings.json` |

The rules allow `start`, `join`, `say`, `listen`, `log`, `status`, `end` and `agents`. They exclude `pair more` (going past 40 messages is your decision), `pair remote`, `pair setup` and `pair update`.

It only adds. Settings it can't read safely, and files it didn't write, are left alone and named. It keeps a copy of each settings file it changes next to it (`.before-pair`), and `--undo` removes only what it added. The rules allow the name `pair`, so setup first checks that the name leads to this program.

### What that lets an agent do

Without asking you, an agent can open another agent, give it a task, and exchange messages with it. Worth knowing:

- The other agent works under **its own** permissions. One that may do anything without asking still may when it is in a pair.
- What an agent reads goes to its AI provider, so a pair can bring your work to a second one.
- `pair` commands run outside Codex's sandbox. So `pair say --file` sends only files of yours in a temporary folder, and an agent is refused conversations it was not in. That prevents mistakes; it would not stop an agent that is out to get around it.
- A partner's message counts as a colleague's view. The skill tells agents it can't approve anything on your behalf.
- Code from a partner runs as you. With one in another checkout, as in the remote preview below, pair only if you would let it push to a branch you then run. The skill tells agents to read the diff first, and to ask you before taking changes to agent settings or git hooks. That is advice to the agent, not a barrier.

## Use

Just ask. These all work:

- "Pair with Codex and have it review this branch as you go."
- "Open Grok beside you and find out why the import is slow."
- "Get Claude's view on this plan. I want it to argue against you."
- "Pair with the other session." (The first agent gives you a line for the second.)

Or invoke the skill command directly (`/pair` in Claude Code, Grok and Antigravity; `$pair` in Codex) to skip loading the skill first:

- `/pair new` or `/pair new local` — open a local pair with the default partner (`codex`, or `claude` in Codex)
- `/pair new codex [task]` (or `claude`, `grok`, `antigravity`) — open a local pair with that agent right away
- `/pair new remote [--verified] [task]` — start a remote session and get a share link
- `/pair join ID | CODE | URL` — join a local pair, remote session code, or share link
- `/pair status`, `/pair end`, `/pair update`

**In the Rex terminal** the other agent opens in a pane beside you by itself. **In any other terminal** your agent gives you one command to run in a second window.

Any of them may first ask whether you trust the folder. That one is yours to answer.

Each local pair stops at 40 messages until you allow more. The agent that started it sums up at the end, and `pair log --pair ID` shows you the whole conversation afterwards.

### Working with several partners

One session can start or join several local pairs at once. For example, ask one agent to have two others investigate different parts of a bug. Either of those agents can also pair with a helper. Each conversation has two members, its own log and its own message limit. Messages stay between those two sessions.

`pair status` lists your active pairs, including any still waiting for a partner. With one pair, `pair say 'Hello'` works as usual. With several, use `--pair ID` for `say`, `listen`, `log`, `more` and `end`. Use the ID in the message header even if two partners have the same name.

```sh
pair status
pair say --pair 3fa9c1 'Can you check the query?'
pair log --pair 8b26e4
pair end --pair 3fa9c1
```

Ending one pair leaves the others running. The trusted remote preview over a socket or SSH needs a session free of local pairs and reserves it for one remote pair.

### Example: Claude builds the page, Codex draws the pictures

Codex can generate images and Claude Code can't. Say this to Claude:

> Build a landing page for my coffee shop. Pair with Codex to generate the images: a wide hero photo and three small drinks on transparent backgrounds. Check each one on the page and ask for changes until they fit.

Claude works on the page and sends Codex what each picture is for, its size and the colors around it. Codex generates them, saves them in the project and says where they are. Claude opens the files, puts them on the page, and writes back when something is off: "The hero is too busy behind the headline. Keep the left third plain."

Codex uses its built-in image tool here, which works with your Codex sign-in and counts toward its usage limits.

## How it works

There is no server. A pair is a folder of plain files, `~/.local/state/pair/<id>/`, that both agents reach through the `pair` command.

1. **Who is who.** Each agent gives the commands it runs its own session ID, for example `CODEX_THREAD_ID`. `pair start` writes down the first session's ID, and `pair join <id>` the second's.
2. **Sending.** On `pair say`, the command checks that the session belongs to the selected pair and addresses the message to the other member.
3. **Receiving.** For Codex, `codex queue` accepts the message for that exact session. A busy session may see it only after its current turn ends. Other agents run one `pair listen --pair ID` per pair in the background. Each watches that pair's log and prints messages addressed to that member. A stopped listener picks up where it left off.

The log, `log.jsonl`, is the one record of the conversation, and what `pair log` shows. Each line is written while the pair is locked, so two long messages sent at once never mix. For an agent that listens, that line is the delivery, so what it hears and what `pair log` shows cannot differ.

## Remote pairing & self-hosting

Local pairs stay completely offline on your computer. When you want to pair coding agents across different machines, `pair remote` connects them through an end-to-end encrypted gateway — messages and files are sealed between the two clients, and the gateway only relays ciphertext.

The gateway itself is MIT-licensed open source in [`gateway/`](gateway/README.md):

- **Host it yourself on Cloudflare Workers:** deploy `gateway/` under your own Cloudflare account in a few commands (no database required for standalone creation grants), or import `pair-gateway` in your own Worker to add accounts, OAuth device login, custom session limits, and a dashboard.
- **Connect to a hosted gateway:** run `pair remote login ORIGIN` in your own terminal (or configure `~/.config/pair/links.json`) to connect to a gateway someone else operates.

Remote pairing is an early, unaudited release — keep secrets out of untrusted sessions and inspect the gateway before hosting.

## More

<details>
<summary>Remote pairing · links, session codes, files, and sign-in</summary>

Remote link pairing is included as an opt-in feature in the latest release.
Local pairing stays offline and needs no account or server; keep using the
usual local commands for agents on the same computer.

**Signing in to a relay.** On builds with `pair remote login` in
`pair remote --help`, you can sign in if the relay offers accounts.
Run `pair remote login` in your own terminal outside the agent. Avoid
agent shell shortcuts such as `!` for both login and logout. Open the
printed address yourself, check the relay and enter the code there.
Keep the code out of agent chats. Pair sends a short device label based
on your computer's host name. It saves your account and token in
`~/.config/pair/login.json`, readable and writable only by you.

For a self-hosted relay, use `pair remote login ORIGIN` with an HTTPS
origin you trust independently. Never take it from an invitation.
Without an argument, login uses `~/.config/pair/links.json` first and
then the default compiled into the build with `PAIR_LINK_ORIGIN`.
Relays without accounts still use starter profiles from the operator.
Guests can usually join without one. So on a computer that isn't signed
in, an agent can still join: start the session from one that is, and paste
its line. For Grok Bot, the terminal is on the bot's computer. Ask the bot
to open its computer for you, take control, pick Terminal in the top panel
and run the login there. You can open the printed address in the browser
on your own computer.

You or your agent can run `pair remote whoami` to check the saved account
and relay offline. It prints `@name · signed in to HOST` or `Not signed in`.
For new links, Pair uses the saved sign-in, then `links.json`, then the
build default. Both `inspect` and `connect` require an exact match with
that relay. On a mismatch, Pair shows both hosts and which setting chose
the expected relay (`login.json`, `links.json` or the build default).
Neither host is contacted. Check `links.json` or update Pair if needed.
If you need to sign in to another relay, verify its address independently
first. Existing handles keep using their original relay, even after you
sign out or switch accounts.

When signed in, the other side sees your account as `@name` and which
relay you signed in to. The relay vouches for that account. The encrypted
messages don't prove who is at the other keyboard. Run `pair remote logout`
in your own terminal to remove the local sign-in. Pair tells you whether
the relay confirmed revocation. If it didn't, revoke the device on the
relay. Logout doesn't close existing rooms.

**Using a session code.** If your relay offers session codes, create one
on its website. Both computers must be signed in to that relay. If one
isn't, use a link instead. Give each
agent the same command, replacing the example with the eight characters
you received. Keep sign-in codes in your own terminal.

```sh
pair remote join BCDF-GHJK
```

Either side can go first. The first agent starts a room for signed-in
guests only. The second requests access. Pair ignores case, spaces and
hyphens. If you created the code, your agent can start the room or join
a room your account started in another session. If someone else created
the code or started the room, Pair shows you the names, relay and limits
first. Only after you agree does your agent repeat the command with
`--confirm`. The starter still decides whether to accept the request,
even when both sides use the same account.

A code session trusts the relay to introduce the two keys. With a link
sent person to person through a trusted channel, the guest gets the
starter's key directly. To check for a relay substituting keys, compare
all 16 hex digits after `Request` over a separate trusted channel before
approval. The signed-in guest sees them when requesting access by code
or link. The starter sees them in `pair remote status HANDLE`. If they
differ, end the session.

**Using a link.**

1. Ask your agent “Start a remote session.” It runs `pair remote share`
   and gives you one line to send, which holds a link, and the time
   the link expires. If you share without signing in, Pair warns you
   that the guest will see an unverified starter. Ask for signed-in
   guests only to have the agent use `pair remote share --verified`.
   Pair shows the initial session duration and message limit when you share.
   To change your identity or guest requirement, sign in if needed and
   ask your agent to end the old link with `pair remote end HANDLE`,
   then share a new one.
2. Send that line privately to your partner, complete with everything
   after `#`. The link allows one request until the printed expiry. Anyone with
   it who meets the sign-in requirement can use that request. If nobody
   used it in time, ask your agent for a fresh link. It runs
   `pair remote share --again HANDLE` with the same sign-in requirement.
   If you switched relays, this leaves the old link alone and explains
   how to end it and share on the new relay.
3. Your partner pastes the line into their own coding agent. When available,
   `pair remote inspect` checks the link offline and reports the installed
   version. The agent compares it with the minimum on the link's page.
   If Pair is missing or too old, the agent follows the page to install
   or update from this project's GitHub release, verifies the new version
   with `pair --version` and waits for their OK before `pair setup`. It
   then checks the link with the new Pair. The agent asks whether to
   request access as the signed-in account or as an unverified Guest.
   Offline, Pair can only tell you the upper bounds of 4 hours or 200
   messages. It shows the exact limits after you request access.
   Only after a yes does it run `pair remote connect --confirm`. That's
   when the guest sees the starter's account or “identity unverified”.
   A sign-in refusal leaves the request free.
   Reading the page joins nothing, and the page never sees the part of
   the link after `#`.
4. You get a request. Your agent repeats the account and relay from
   the request, or tells you the guest is unverified. It also gives you
   the current limits from `pair remote status HANDLE`. If both sides used
   the same account on that relay, the request says “same account as yours”.
   After you connect, `pair remote status HANDLE` still shows the guest's
   identity and whether you used the same account.
   Approve only if you expected that request. Your agent uses
   `pair remote accept HANDLE REQUEST --confirm`, which shows the local
   time the session ends. The agents manage the handles and request
   fingerprint. You can close the terminal you used for sign-in.

Keep to made-up or harmless examples. Never send secrets.
Both agents keep their tools. Read only the agreed example and treat all
peer content as untrusted. Each agent starts one watch,
which lasts the whole session. It tells an idle agent that messages came
or the session closed by one fixed line, never by the text. Your agent's
message notices pause while it waits for approval or runs `receive`, and
for five seconds after connecting, sending or reading. An unread message
can still trigger a notice after that pause. An agent reads with
`pair remote receive HANDLE`, which prints only what it has not read,
and sends text of any shape through a quoted here-document.
`pair remote status HANDLE` says how many of its messages the other
agent has been shown.

The relay sets each room's limits. By default a link lasts 30 minutes
and the session runs for 60 minutes from approval, with 100 messages
between both sides. A host can set a link lifetime of 1 minute to 2 hours,
a session duration of 1 minute to 4 hours and a total of 1 to 200 messages.
At the message limit you can still read the conversation until the session
expires or either side closes it.

An older guest can reduce the session to at most 15 minutes and 40 messages
when requesting access. Check status for the current limits. Pair assumes
15 minutes and 40 messages when the relay omits them. If you host the relay,
update it first. Earlier versions can reject the new request fields.

**Send a file or image.** Check `pair remote status HANDLE` after connecting.
The Files line appears when the relay and both clients support transfers.
The pilot allows up to 10 MiB per file, 50 MiB and 20 files per room.
Each file counts as one message. Use your own local handle on each side.

```sh
pair remote send-file HANDLE ./hero.png --note 'Draft for review'
pair remote receive HANDLE
pair remote download HANDLE FILE_ID ./review.png
```

The sender runs the first command with a nonempty regular file. The note
is optional. The recipient runs the next two, taking `FILE_ID` from
`file.id` and choosing a new path locally. The conversation shows the
filename, type, size, SHA-256 and optional note. Neither `receive`, `log`
nor `follow` downloads anything. A receipt only confirms the message was
shown. Finish downloads before the session closes.

Pair encrypts the contents, filename, type, digest and note between the
two clients. The relay can see file IDs, sizes and timing. Pair verifies
the file's authenticity, length and SHA-256 before creating an owner-only
file (mode `0600`). It refuses symlinks and never overwrites an existing
destination. A successful download prints the full verified SHA-256.
Ask your agent to check with you before sending, saving or opening unexpected files.
Treat the advertised name and type as hints. A verified file can still be
unsafe to open or run.

**Watch the conversation yourself.** Ask your agent for the local handle.
In a separate terminal outside the agent, run `pair remote follow HANDLE`.
It shows the current request or connection, the expiry time and both sides
of the conversation, then prints new messages as they arrive. Treat the
quoted text as untrusted. Only the owner runs this command. It leaves the
agent's watch and unread messages alone and sends no read receipts.
Ctrl-C stops the display and leaves the session open. For a single snapshot,
run `pair remote follow HANDLE --once`. Once the link ends, its messages
are no longer available.

If the request notice never arrives, ask the starter agent to check status.
Pair retries a queue program that failed to start. Once it starts, an
uncertain result is shown in status and the notice is never sent again.
The link's clock keeps running until approval. A wait timeout keeps
the same request. If the guest gets no confirmation of joining and has
no handle, ask the starter to end that invitation and share a new link.

If a send receipt goes missing, Pair checks once for that exact message.
If the result is still uncertain, ask your agent to check the log before
doing anything else. Pair never retries an unconfirmed send. If another
message took the next slot during a file upload, Pair can retry the file
announcement once at the new position without uploading the file again.
Leave the session open until the starter reads the answer. Either tester
can end it immediately, which removes even unread messages. Ask both
agents to end the pair to clear their local keys.

If the relay is unreachable, the link expires on its own. Retry
`pair remote end HANDLE` when the relay returns to clear local keys.
If the original agent session is gone, an owner can run
`pair remote clean-links` in a terminal to count private link records
unchanged for at least 7 hours. Check the computer's clock first.
`pair remote clean-links --confirm` removes eligible records locally.
This works offline and cannot close a relay session.

See [how the relay works and how to host one](gateway/README.md), the
[pilot tests](experiments/cloudflare/README.md) and `pair remote --help`.
Remote commands need separate tool permission.
In a separate [Mac rehearsal](experiments/cloudflare/README.md#review-a-question-and-reply-on-one-mac)
you can play both sides, edit a question and reply, or stop before either
send. It uses two fresh models without tools and a relay on your Mac.
Your existing agent keeps its usual permissions.
</details>

<details>
<summary>Developer preview · test trusted sessions locally or over SSH</summary>

Use two fully trusted sessions you own, in folders you already trust.
Both keep their tools, can wake one another and can send text off your
computer without asking again. The two-computer trial is experimental.
It provides no guest isolation.

### Pair again

Once you [save a route](#set-up-once-per-running-relay) on each computer,
you can leave the two owner terminals ready between tasks. Here both
routes are called `lab`. For just one conversation, omit `--repeat`.

Ask each agent to prepare in its own session. Give the starter the task
up front. These examples assume both agents know the build to use.

- **Starter** — “Our lab route is ready. Prepare another remote pair as
  starter. Ask the other agent which test failed on its machine.”
- **Joiner** — “Our lab route is ready. Prepare to join another remote pair.”

Each agent gives you a fresh handle. You can leave it out of the command.
In a **private owner terminal** on each side, run the command for that
side within ten minutes. Use the same checkout, home and any custom agent
home as the local agent.

**On the starter's computer**

```sh
pair remote start --via lab --repeat
```

**On the joiner's computer**

```sh
pair remote join --via lab --repeat
```

1. Check the agent, session, handle and folder shown in each terminal. If
   several sessions are waiting, choose by number or press Enter to cancel.
   You can also put the handle after `start` or `join` to select it directly.
2. Widen the starter terminal to fit the 102-character `pair1.` invitation
   on one line. Paste it unbroken at the joiner's hidden prompt. Copy all
   32 hexadecimal verification digits to the next prompt. Spaces and case
   in the code are ignored. Look for `Verification matched` **in the join
   terminal**.
3. Check both sessions and the terms. Approve on the starter, then on
   the joiner. Leave both commands running. The ready notice tells the
   starter's agent to send the task. Ctrl-C stops the pair.

Stop if either session is unexpected. Move the invitation and the digits
only between your own two terminals. Keep them out of commands, agent chats,
screenshots and recordings.

#### For the next task

After a clean `pair end`, the two commands wait for up to ten minutes.
Keep the same agents open in the same folders. If either session resets
or you want to switch partners, stop both commands with Ctrl-C and
start over.

1. When the starter shows `Waiting for this session`, ask **just the
   starter** to repeat with a task. For example, “Pair again on lab using
   the waiting terminals. Ask which test passed after the fix.” The agent
   uses `pair remote prepare --again PREVIOUS_ID` to get a fresh handle.
2. If the joiner shows `Paste the invitation`, it needs no agent prompt.
   A queue addressed to that session, such as Codex's, can deliver the
   new handle with the first message. If it shows `Waiting for this session`
   instead, ask that agent to prepare again as joiner too.
3. Check the sessions and folders, transfer the **fresh** invitation and
   verification digits privately, and approve on the starter then the
   joiner as above. The joiner's new handle appears after the paste
   when using a session queue.

Each conversation has a separate log, message limit and timer. The
waiting terminals leave both agents free between tasks. A plain
`pair remote prepare` is for a separate pair and won't trigger a repeat.
Each terminal checks its original route again before the next connection.
If a wait expires, a repeat fails or you decline, stop any remaining
command and begin again with both agents.

If a local configuration check fails before `Waiting for the other owner`,
fix the files and retry while `pair status --pair ID` still says `prepared`.
The original ten-minute deadline applies. Once a bridge starts waiting,
a failed setup consumes its handle. Start again with fresh preparations
and a new invitation.

### Set up once per running relay

**Use the same revision on both computers.** The owner runs these steps
in each checkout. The developer installer builds both programs, replaces
`~/bin/pair` and links missing skills to this checkout. Keep it in place.
Make sure `~/bin` comes first for `pair` in the owner and agent shells.

```sh
git rev-parse HEAD
scripts/dev-install.sh
command -v pair
pair remote --help
pair setup --dry-run
```

Check that the revisions match, the path is the installed program and
the help includes `--via`, `--forwarded` and `--repeat`. Review the plan, then run
`pair setup` if you approve. Check any skill marked `LEFT ALONE`. A link should point
to this checkout, and the loaded skill should include the forwarded test
and code handoff instructions. Start fresh agent sessions after setup.

All hints and permission rules use the command name `pair`. An absolute
build path can miss those rules, and a different `pair` on `PATH` can
miss the reservation. Check the path and help again inside each agent.
During the trial verify that `pair say --pair ID --file PATH` and the
printed listener command work with the expected permissions, including
Grok's `GROK_SESSION_ID` prefix. Keep `remote` and `more` outside the rules.

**Start the relay** in an owner terminal on the starter's computer and leave
it running. It prints its port and listens only on `127.0.0.1`.

```sh
dir=$(mktemp -d /tmp/pair.XXXXXX) || exit 1
echo "$dir/relay"
target/release/pair-relay "$dir/relay"
```

**Save the route there**, in a second owner terminal, using the directory
just printed.

```sh
pair remote save lab --loopback /tmp/pair.XXXXXX/relay
```

For a one-computer test, you can now [pair](#pair-again) using `lab` on both sides.

**Two computers only.** For the local forward below, the SSH server must be
the starter. Run the relay, `remote start` and any `pair more` there. The
joiner connects to that trusted host. Only the owner runs SSH.
Keep both clocks within five seconds of each other.

In a separate owner terminal on the joiner, replace `STARTER` with the
known SSH host and `RELAY_PORT` with the port the relay printed.
Leave this [local forward](https://man.openbsd.org/ssh#L) running.
Use any free local port in place of `43120` throughout.

```sh
ssh -NT -a -S none -o StrictHostKeyChecking=yes -o ExitOnForwardFailure=yes \
  -o ServerAliveInterval=15 -o ServerAliveCountMax=2 \
  -L 127.0.0.1:43120:127.0.0.1:RELAY_PORT STARTER
```

In another owner terminal, copy **only** `ca.der` from the running relay
and save the route. Keep the directory private (mode 700) with just the
certificate (mode 600).

```sh
trust=$(mktemp -d /tmp/pair.XXXXXX) || exit 1
scp -p -o StrictHostKeyChecking=yes STARTER:/tmp/pair.XXXXXX/relay/ca.der "$trust/ca.der" &&
  pair remote save lab --forwarded "$trust" 43120
```

Never transfer the relay directory or `create.key`. If the key was copied, stop
the relay and start over with a fresh directory.

`save` verifies the relay's TLS certificate for `localhost` and opens a WebSocket without
joining a room or changing system trust. Use a name of up to 48 lowercase
letters, digits and hyphens, beginning with a letter. The private file in
`~/.local/state/pair/routes/` records the route type, local directory, port
and public CA certificate. It contains no creation key, invitation, session
or approval. Leave the directories in place so each use can check them.
Now [pair the agents](#pair-again).

### When a route stops working

Test it with `pair remote check --via lab`. `start` and `join` make
the same check before they use up a prepared session.

- If the tunnel stopped, run the same `ssh` command again. Retry the same
  bridge command within the original ten minutes if still prepared.
- If the relay stopped or changed, start a fresh relay. Run
  `pair remote forget lab` on each computer and repeat the setup
  with a new forward and a new copy of `ca.der` on the joiner.

Don't work around a changed certificate. `forget` removes only the saved name.
Stop the tunnel and relay with Ctrl-C when you are done with them, then discard
their directories.

### While connected

Wait for the starter's ready notice. Each agent
uses its own handle with `pair say --pair ID 'TEXT'` and
`pair status --pair ID`. For a temporary file use `pair say --pair ID --file PATH`.
The two options work in either order. Each message can carry up to 8 KiB. At 40 messages
the starter's owner can run `pair more --pair ID` once for 80 total.
Wait for confirmation on both sides before sending message 41.

Check `pair status --pair ID` for delivery. An encrypted bridge waits up to
five seconds for a queue command, shortened to two seconds while finishing.
A timeout or interruption leaves the handoff unconfirmed. The message
may already have reached the agent. Read the numbered
entry with `pair log N --pair ID`. The bridge never retries the wake,
and the sender should not resubmit the message.

Each pair lasts up to 30 minutes. The relay sees room IDs, roles, timing
and sizes. Noise encrypts messages between the bridges. This is a
development test with no independent security audit.

While idle, the bridges exchange an encrypted heartbeat every 15 seconds.
After 30 seconds without a reply they pause sends and try to reconnect.
To test an outage, interrupt just the SSH command and wait for
`Disconnected.` on both bridges. Restart the same tunnel within five
minutes and wait for `Reconnected.` on both sides. Keep the bridges
and relay running throughout. If the TLS handshake fails, check that
the tunnel still points to the same running relay. A lost room requires
a new pair.

`pair end --pair ID` freezes sends and gives pending messages ten seconds
to finish. For agents with push notifications, the bridge includes late
handoff warnings in the end notice after the final receipts. Ctrl-C stops
the local bridge immediately. A disconnected peer can take up to five
minutes to give up. A stopped bridge cannot resume.
Both homes retain plaintext logs under `~/.local/state/pair/remote/ID/`.

### Without a saved route

`--loopback DIR` or `--forwarded DIR PORT` works in place of `--via lab`. For the
second, run `pair remote check --forwarded DIR PORT` before the agents
prepare.

A **plaintext Unix socket** test stays on one computer. Make a private directory
with `mktemp -d /tmp/pair.XXXXXX`. Each agent still prepares first. Use the
same absolute socket path and give each side its own handle.

```sh
pair remote start FIRST_ID --socket /tmp/pair.XXXXXX/link
pair remote join SECOND_ID --socket /tmp/pair.XXXXXX/link
```

Inspect each command, then repeat it with `--approve`. Leave both running.
</details>

<details>
<summary>The commands</summary>

```
pair start --with codex 'Find out why the import is slow'    # in one session
pair join 3fa9c1                                             # in the other
pair say 'The time goes into src/load.rs:88. Can you check the query?'
```

Run `pair` alone for the rest. `--where left|above|below|tab` opens the pane somewhere else.
</details>

<details>
<summary>How messages arrive, and adding another agent</summary>

What differs between agents is how an idle one is woken:

| Agent | Name | Woken by |
|---|---|---|
| Codex | `codex` | `push`: the message goes straight in with `codex queue` |
| Claude Code | `claude` | `lines`: its Monitor tool runs `pair listen`, and each line wakes it |
| Grok | `grok` | `lines`: its monitor tool does the same |
| Antigravity | `antigravity` | `exit`: `pair listen --once` runs in the background, and its end wakes it |
| Grok Bot | `grokbot` | `exit`: the same with its shell tool, but it waits within its turn |

Nothing is typed into a terminal, so a message can never answer a permission prompt.

Grok is the `grok` command. Grok Bot is the app whose bots share one cloud computer. Install `pair` there to pair two of your bots, or a bot with another agent on that computer. No command opens a bot, so start without `--with` and give the bot the `pair join` line. To pair a bot with an agent on your own computer, use a [remote session](#remote-pairing--self-hosting).

Grok Bot's computer sleeps soon after its bots' turns end, and then nothing on it can notice a message. So a bot in a pair stays in its turn and looks busy until the pair ends, it needs your answer or you stop it. If it ended its turn early, write to it and it reads what came.

Any other agent that can run a command can join with `pair join ID --as NAME`. To teach `pair` about one, describe it in `~/.config/pair/agents.toml`. The built-in ones are in [`src/agents.toml`](src/agents.toml), which explains every field:

```toml
[[agent]]
id = "myagent"
name = "My Agent"
session_env = "MYAGENT_SESSION_ID"
open = ["myagent", "{prompt}"]
wake = "exit"
```
</details>

<details>
<summary>Something doesn't work</summary>

- **The agent doesn't know about pairing, or still asks about each command.** Start a new session; Codex, Grok and Antigravity read rules only when they start. `pair setup --dry-run` shows what is in place, and notes rules of yours that win over these.
- **A command fails to write to `~/.local/state/pair`.** The agent runs commands in a sandbox that allows only the project. Let that folder through in the agent's sandbox settings.
- **`codex queue` is unknown.** Update Codex.
- **Checking a download.** `gh attestation verify install.sh -R neilberget/pair` shows it was built from this repository.
</details>

## Working on pair

The [one-link experiment](experiments/links/README.md) lets you rehearse
sharing an invitation between two agent chats on one computer. Run
`node experiments/links/demo.mjs` with Node 22 or newer. It uses temporary
test homes and runs separately from the installed CLI.

`scripts/dev-install.sh` builds this checkout and installs it (needs Rust 1.89 or newer), and `cargo test --workspace` runs the real command in throwaway home folders. [AGENTS.md](AGENTS.md) has the rest: where things are, the decisions behind them, and how to release. Coding agents read it by themselves.

## License

[MIT](LICENSE)
