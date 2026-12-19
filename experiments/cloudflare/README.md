# Relay pilot experiments

Drivers and rehearsals for the [Pair gateway](../../gateway/README.md), the
relay that the Rust CLI's link pilot talks to. That folder has the relay,
how it works and how to host it. This one has research code only, and
nothing here is deployed.

Use disposable sessions, made-up text and clients you control. The guest
needs a trusted build. The latest Pair release includes the opt-in link
pilot. File transfers require support in both clients and the relay.

Local pairing and the same-owner SSH preview operate independently of
the relay. They require no account, Node or pilot configuration.

## Run the two-client check locally

From the checkout root, with Rust and Node 22.19 or newer, run

```sh
npm ci --prefix gateway --ignore-scripts
node --test experiments/cloudflare/*.test.mjs
cargo build --locked --bin pair --features link-local-tests
node experiments/cloudflare/local-clients.mjs target/debug/pair
```

This uses the gateway's local workerd instance and disposable client
homes. Both consent decisions are simulated. It tries both directions of
closure, monitor and simulated queue notices, a second guest, a forged
grant, the wrong session and the wrong approval. The local proxy interrupts
watch and wait, drops two receipts after storage, fails one recovery
read and loses a join response. The test checks that no message or
join request is automatically resubmitted.
Two temporary queue programs exercise the difference between a launch
failure and an uncertain delivery. Pair retries failed launches with
one, two and four second delays. A child that started and then failed
could already have queued the notice. Check the pending request in
status instead of requeuing.

No Cloudflare login is needed. Only a debug build with the explicit feature
accepts an HTTP profile for numeric IPv4 loopback. Release builds require
HTTPS even with that feature.

## The first operator API

`worker.mjs` here is a test-only wrapper around the gateway. It adds the
pilot's first API under `/api`, where one operator process played both
sides and every request carried an operator header. `smoke.mjs` and
`worker.test.mjs` use it through `fixture.mjs`. The deployed relay serves
only `/v2` and `/join`, so none of this reaches a real deployment.

The shared registry's unit tests and the older Node client have their own
suite. Run `node --test --test-concurrency=3 experiments/links/*.test.mjs`.

## Review a question and reply on one Mac

Try the sharing decisions with a made-up example. One person plays both
sides. This uses the local debug build above and the Apple silicon Mac
prerequisites below. Run from the repository root.

```sh
experiments/cloudflare/discuss.sh target/debug/pair --review
```

1. **Starter** · Edit the example brief or keep the picnic example. This
   goes only to a fresh on-device model. Check the draft and edit the
   exact question you want the guest to see. Stop here to leave without
   creating an invitation.
2. **Guest** · Read the question alongside a reply from a second fresh
   model. It received the sent question alone. Check the answer, including
   any calculations. Edit it or stop to close both clients without a reply.
3. **Starter** · The starter checks its own log for the exact question
   and one reply, closes the link and shows both messages together.
   The receipt is temporary. No transcript is printed in the terminal.

Use one line of 1 to 360 printable ASCII characters without leading or
trailing spaces. The model helper converts common typographic quotes and
dashes before review. The supervisor sends edits unchanged. It rejects
invalid text. The opening brief allows ten minutes. Each later dialog
allows three. Stopping cannot retract text a client already received.

The launcher starts two supervisor processes with separate disposable
homes and pins each client to the same local Worker. Only the starter gets
a creation grant. One private pipe carries just the invitation from the
starter to the guest. Each side reviews its own outgoing text. The guest
waits for closure after sending. Closure alone cannot prove delivery, so
the launcher requires a successful read by the starter and a matching
outcome from the guest. The receipt confirms the client read the reply.
It cannot tell whether a person saw it.

The launcher and both supervisors run under one OS account. Separate
processes reduce accidental sharing, but a compromised supervisor could
read the other side's files. The launcher simulates passing the link,
requesting access and accepting that request. It cannot take an operator
file or contact the hosted pilot. Independent owners, identity checks
and a live human handoff are still untested.

To test the same client path without a desktop or an Apple model, run
`node experiments/cloudflare/local-review.mjs target/debug/pair`. This
separate fixture supplies fixed edits, exercises each stop point and
checks the order of requests and local key cleanup. It also tests
interruption, an expired review and an invalid guest draft. It never opens
a dialog.

On the Mac, `experiments/cloudflare/discuss.sh target/debug/pair --check-review`
also checks the child policy and the four AppKit views offscreen. It
runs the client fixture with two real model turns and fixed edits.
This checks the code separately from a human's experience of the dialogs.

## Rehearse two isolated model turns

This separate macOS experiment tests what a guest can do with a single
approved brief. It runs two fresh on-device models of the same kind. The
starter asks a timer question and the guest answers it. The supervisor
simulates both owners' decisions, drives the native Pair clients and
compares the transcripts before ending both sessions.

Use an Apple silicon Mac with the local Foundation Models service available,
the macOS 26 SDK or newer, Swift, Clang and `/usr/bin/sandbox-exec`. After
building the local test client above, run from the repository root

```sh
experiments/cloudflare/discuss.sh target/debug/pair --minutes 4
```

The fixture accepts whole minutes from 2 to 10. It defaults to seven.
For an authorized synthetic trial on a deployed pilot, use the matching
origin-pinned release build and add `--operator-file /path/to/operator.json`.
The operator file stays with the supervisor. Each model gets only its role
and the approved brief or question over standard input. The guest has no
pairing links, profiles, conversation history or tools in its prompt.

The script first checks the child policy with a disposable marker. Reading
the marker, creating a file, launching a utility, binding a TCP port and
connecting over TCP must each fail with a permission error. The model
process uses the same policy with its own executable and fresh work
directory. The policy allows limited system metadata, preferences and
model IPC. The harness rejects an extra file request before inference.
Only the expected question and mathematically correct answer can be sent.
It never falls back to a model with tools or a less restrictive policy.

Both rehearsals use the same child policy. It depends on macOS services
and can stop working after an OS change. The test covers the model child
on this machine. The supervisor, review dialogs,
native clients and system model service remain trusted. Ordinary agent
sessions keep their usual privileges. This experiment gives no assurance
about arbitrary text, other operating systems or another person's identity.

## Operator check against a deployed relay

Use only a service you control. Supply a private JSON file outside the
checkout, mode 0600, holding the relay's two secrets, `PILOT_ORIGIN` and
`STARTER_CREDENTIAL`. The driver accepts an origin of the form
`https://pair-pilot.NAME.workers.dev` only. The Cloudflare management
token stays outside this file and the Worker.

From this directory, supply the matching release build and operator file.

```sh
node two-clients.mjs /path/to/pair /path/to/operator.json --pinned-guest
```

Omit `--pinned-guest` for a guest with an origin-only profile. The driver
never prints an invitation, credential or transcript.
