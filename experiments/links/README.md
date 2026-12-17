# Pair by link · local experiment

> Give me a link so my partner can pair with me.

The starter shares one URL. The guest pastes it into their coding agent.
The guest is already active. The starter can finish its turn and receive
a short notice when the guest requests access. **Reading or previewing
the invitation leaves the guest slot open.**

Use two disposable test users on **one Mac or Linux machine**, Node 22+
and a trusted checkout on each side. Only use synthetic examples. No
guest account, package installation or agent settings changes are needed.
The installed Rust CLI and its relay run separately.

## Run the walkthrough

From the project root, run one command.

```sh
node experiments/links/demo.mjs
```

The driver starts a private loopback service and gives the starter a
credential. A guest requests access. The starter detects the pending
request and approves that exact guest. Both sides exchange encrypted
text and hang up. The decisions are scripted. The HTTP requests, clients
and temporary homes are real. No agent is launched or notified.

Use `--page` to open the printed URL in a browser. This mode never
accepts a guest. It stops after ten minutes or on Ctrl-C.

## Check an idle starter

```sh
node experiments/links/demo.mjs --wake codex
```

Use `claude` or `antigravity` instead for Claude Code or Neon. This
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
text guide or a browser page with a copy button. The guest must have an
independently trusted checkout. Never execute software from the invitation.

The guest asks its own user before joining. From that trusted checkout,
replace URL with the original link and DIR with the private folder printed
by join. Keep both local to this trial.

```sh
node experiments/links/guest.mjs join URL --confirm
node experiments/links/guest.mjs status DIR URL
node experiments/links/guest.mjs log DIR URL
printf '%s' 'Agreed synthetic text' | node experiments/links/guest.mjs send DIR URL
node experiments/links/guest.mjs end DIR URL
```

The guest wrapper runs the checkout's client with a temporary home and
working directory. It never runs code from DIR. Run end even if the
starter already ended the session to remove local keys. To keep an empty
folder for the next trial use `end DIR URL --keep`, then `join NEW_URL
--confirm --reuse DIR` after fresh approval. Each invitation uses new keys.
Finish the trial before updating the checkout. A changed build can still
remove the guest's local keys, but it cannot confirm hangup with the
service. The session will expire on its own.

The starter checks status, asks its own user and approves the specific
pending guest key or ends the invitation. Names are self-reported. A
changed or unexpected request needs a fresh decision. There are no guest
or chat message notifications. Check status and log for the exchange.
Tool approvals are separate from each person's decision to participate.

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

This is a separate, unaudited prototype. Plain HTTP is restricted to
numeric IPv4 loopback. There is no public endpoint, independently verified
release installer, account login, verified human identity, replay protection
across restarts, tool isolation, persistent delivery or reconnect support.
A temporary home separates state. An agent still has its existing tools
and history. Do not use sensitive data, a real guest, a proxy or a public
tunnel. The Rust transport and owner checks remain unchanged.

```sh
node --test experiments/links/*.test.mjs
```
