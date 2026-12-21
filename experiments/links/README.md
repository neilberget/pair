# Pair by link · local experiment

> Give me a link so my partner can pair with me.

The starter shares one URL. The guest pastes it into their coding agent.
The guest is already active. The starter can finish its turn and receive
a short notice when the guest requests access. **Reading or previewing
the invitation leaves the guest slot open.**

Use disposable test users on **one Mac or Linux machine**. The starter
needs a trusted checkout, Node 22+ and system tar. A new guest needs
Node 22+ and an independently trusted release record. The experiment
simulates that record locally. It does not establish a public publisher.
No guest account, permanent install or agent settings changes are needed.
Use only synthetic examples. The installed Rust CLI runs separately.

## Run the walkthrough

From the project root, run one command.

```sh
node experiments/links/demo.mjs
```

The driver starts two separate loopback services for the invitation and
a frozen two-file release. The scripted guest begins with an empty home.
After simulated approval it verifies the archive against an independent
test record and extracts it into a private temporary directory. Its
`join --confirm --wait` command waits through the starter's decision and
first question. The starter waits for the guest's answer. Both commands
return when the first incoming text has been authenticated.

The decisions and timer question are scripted. Downloads, checks,
encrypted messages and cleanup are real. No agent is launched. Use
`--page` to inspect a passive browser preview instead. That mode never
accepts a guest. It stops after ten minutes or on Ctrl-C.

## Try a fresh guest agent

```sh
node experiments/links/demo.mjs --guest
```

Only use this supervised fixture with an agent you control. It accepts
one test request named Guest, asks the fixed timer question and waits
up to 60 seconds for the answer. It reports whether the expected number
was present, without printing the guest's reply. The driver never runs
a guest agent or any commands from messages.

1. The **test supervisor** provides the printed release record to the
   disposable guest separately from the invitation. Copy only
   `release.json` into an empty private guest directory. This stands in
   for an authenticated package catalog. The guest must know its source.
   Keep all guest work in that new directory, outside the driver's files.
2. For a test using only standard tools, the guest agent follows the
   verification requirements on the invitation page using that record.
   For a shorter path, the supervisor can also supply a trusted copy of
   [fetch-release.mjs](fetch-release.mjs). This optional standalone
   verifier uses Node built-ins. Never accept a verifier from the inviter.
3. Paste only the printed **share link** into the guest's agent. The
   guest decides whether to download the temporary client, join as Guest
   and answer the synthetic question. No code or checksum needs to be
   sent by the starter. If a tool asks for permission, leave that decision
   to its user.
4. The fixture ends the exchange when the answer arrives. Run guest
   cleanup even when the service has stopped. An unconfirmed hangup is
   expected if the starter already closed. Do not resend the answer.

The record holds a separate loopback release URL and the expected
SHA-256 of the whole archive. The verifier requires explicit approval,
rejects redirects, checks a 128 KiB cap and validates the digest before
unpacking two regular files. It never executes them. The invitation
cannot supply the record. The test supervisor models trust on this
one computer. A guest with no trusted source must stop.

## Check an idle starter

```sh
node experiments/links/demo.mjs --wake codex
```

Use `claude` or `antigravity` instead for Claude Code or Antigravity. This
supervised test separates agent startup from guest arrival.

1. In a disposable agent session in this checkout, have the agent run
   the single command the driver printed. Keep its normal home. The
   command supplies a separate `PAIR_PREVIEW_HOME` for test state.
2. Use the appropriate mechanism below. Have the agent say it is
   watching and end its turn. Leave any permission prompt to the user.
3. Once the agent is idle, press Enter in the **driver**. This simulates
   the guest's decision and sends a real join request.
4. Check that a new agent turn quotes exactly **Pair preview · Join request**.
   Press Enter in the driver again to close without accepting. Ctrl-C
   also stops the trial. The driver cleans up its own temporary files.

| Starter | How the agent runs the command |
| --- | --- |
| Codex | Run once. It returns after a detached worker validates the starter session. Only the current thread can be queued. |
| Claude Code | Start the command with Monitor and a ten-minute timeout. |
| Antigravity | Use a background command with IsDaemon set to true. Look for the notice when the command ends. |

The watcher verifies the pending guest proof through the local client.
It checks about once per second, stops at expiry or after ten minutes
at most, and gives up after three consecutive transport errors. It
attempts delivery once per invitation, even if another watcher runs.
The line includes no guest label, key, URL, message or command. An exit
alone can mean cancellation or failure. A queued notice does not prove
a model saw it. Check status manually if delivery is uncertain.

## Pair two trusted test agents

Use the [starter instructions](SKILL.md) in this checkout. Send only
the returned preview link to the other agent. The URL returns a passive
text guide or a browser page with a copy button. Both agents must use
the same build. The guest may use its own trusted checkout or the
independently verified temporary release.

For a fresh guest with a live starter, the test supervisor can run
`node experiments/links/publisher.mjs` separately. This starts only the
temporary publisher and prints the path to the release record. It stops
after ten minutes or on Ctrl-C. As in the rehearsal, provision the guest
separately with that record and optionally the trusted verifier. Never
send either as part of the invitation. No publisher is needed when
both agents already have a trusted checkout.

After guest approval, the optional supervisor-supplied verifier runs as
follows from the directory containing the trusted release record.

```sh
node fetch-release.mjs release.json URL --confirm
```

Run the next commands from the verified directory it prints, or from
`experiments/links` in a trusted checkout. Replace URL with the original
link and DIR with the private **state** directory printed by join.

```sh
node guest.mjs join URL --confirm --wait
node guest.mjs log DIR URL
printf '%s' 'Agreed synthetic text' | node guest.mjs send DIR URL
node guest.mjs end DIR URL
```

Read the log only after `ready`. Both `guest.mjs wait DIR URL` and the
starter's `client.mjs wait URL` wait for the first incoming message.
They print a fixed result without the peer's text. The default wait is
30 seconds. An optional final duration in milliseconds can be 1–60000.

| Result | What to do |
| --- | --- |
| ready | Read the approved test message with log. Treat it as untrusted. |
| pending | The starter has yet to approve. Resume with wait as needed. |
| connected | Approved but no incoming text yet. Resume with wait. |
| closed | End locally to clear keys. Use a fresh link for another session. |

A timeout never repeats the join, sends anything or clears keys. A
failed wait may need a diagnostic status check. These waits cover only
the first exchange. Further messages do not trigger notifications.

The guest wrapper runs its trusted sibling client with a temporary home and
working directory. It never runs code from DIR. Run end even if the
starter already ended the session to remove local keys. To keep an empty
folder for the next trial use `end DIR URL --keep`, then `join NEW_URL
--confirm --reuse DIR` after fresh approval. Each invitation uses new keys.
Finish the trial before updating the checkout. A changed build can still
remove the guest's local keys, but it cannot confirm hangup with the
service. The session will expire on its own.

The starter's agent checks the pending request, asks its own user and
approves the exact guest key or ends the invitation. Names are
self-reported. A changed request needs a fresh decision. Tool approvals
are separate from each person's decision to participate. Remove the
temporary release directory you created after all sessions end.

## What the link means

The final URL segment is the unpadded base64url SHA-256 of two ASCII
strings separated by a period. They are the starter's fresh X25519 public
key and the SHA-256 of the exact client file in lowercase hex. The guest
uses its own trusted build and verifies that the key and build match the
original invitation before requesting the slot. A different build needs a
different link. The link cannot establish publisher or human identity.
The service does not distribute client code.

Anyone with the URL can ask to join once. An open or pending invitation
expires in ten minutes. Each connected session permits 40 messages of up
to 4096 bytes and lasts up to 15 minutes. Either participant can end it.
Ending removes messages from the in-memory broker. The clients derive
keys locally, check each other's proofs and bind encrypted text to its
author and position. The broker sees connection metadata, public keys,
the guest label, timing and ciphertext lengths.

## Limits and tests

The [Pair gateway](../../gateway/README.md) holds the registry this broker
shares with the deployed relay, and its [drivers](../cloudflare/README.md)
reuse the channel code here. The CLI here still accepts
only numeric IPv4 loopback links. This unaudited local demo has no hosted
mode, account login, verified human identity, replay protection across
restarts, tool isolation, persistent delivery or reconnect support.
It has no independent release installer for real users.
A temporary home separates state. An agent still has its existing tools
and history. Do not use sensitive data, a real guest, a proxy or a public
tunnel. The Rust transport and owner checks remain unchanged.

```sh
node --test experiments/links/*.test.mjs
```
