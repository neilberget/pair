# Private relay pilot

The Rust CLI can share one URL and request access to one invitation.
Use disposable sessions, made-up text and clients you control. The guest
needs a trusted build. The latest Pair release does not ship this pilot.
A prerelease, tagged with a hyphen, can.

Local pairing and the same-owner SSH preview operate independently of
this service. They require no account, Node or pilot configuration.

## Run the two-client check locally

From the checkout root, with Rust and Node 22.19 or newer, run

```sh
npm ci --prefix experiments/cloudflare --ignore-scripts
npm test --prefix experiments/cloudflare
npm run check --prefix experiments/cloudflare
cargo build --locked --bin pair --features link-local-tests
node experiments/cloudflare/local-clients.mjs target/debug/pair
```

This uses a local workerd instance and disposable client homes. Both
consent decisions are simulated. It tries both directions of closure,
monitor and simulated queue notices, a second guest, a forged grant,
the wrong session and the wrong approval. The local proxy interrupts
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
HTTPS even with that feature. The test fixture for shortening alarm waits
is separate from the deployed entry point, `worker.mjs`.

The shared registry and older Node client have their own suite. Run
`node --test --test-concurrency=3 experiments/links/*.test.mjs`.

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

## How the native flow works

1. An explicit `pair remote share` uses a signed starter credential. The
   CLI generates a fresh key and prints one line to send, holding a URL that
   expires in ten minutes. Pass the whole line privately. Anyone with it can take the single
   request slot. If that happens, end the link and start over.
2. The guest pastes that line into their own agent. If `pair remote inspect`
   is available, the agent gives it the original URL on stdin. It checks the
   independently trusted origin, shape and apparent expiry offline. Only
   the service can verify the grant. The agent compares the version from
   that check with the minimum on the link's page, fetched without the
   fragment. If Pair is missing, too old or reports no version, the
   page explains how to install or update from GitHub, verify the new
   version with `pair --version`, run `pair setup` with approval and check
   the link with the new Pair.
   After the guest agrees, the agent passes the same URL on standard input
   to `pair remote connect --confirm`. It keeps the returned local handle.
   If the join response is lost, the request may be pending without a
   usable guest token. Ask the starter to close it and share a new link.
3. The starter gets one fixed notice through its queue or the printed
   `pair remote watch HANDLE` monitor. That watch stays for the whole
   session, and a second one for the same handle ends at once. An agent
   that is woken by a command that ends uses `--once`. A watcher never
   approves anything or forwards guest text. If the link ends unused,
   by expiry or a withdrawn request, the watch says so in one fixed line,
   and `pair remote share --again HANDLE` replaces it with a fresh link.
   `share`, `inspect` and `status` give the time a link expires. A missed notice can be checked with
   `pair remote status HANDLE`. The starter agent confirms the expected
   test with its user and uses the current request fingerprint in
   `pair remote accept HANDLE REQUEST --confirm`. The fingerprint identifies
   a particular request. It cannot identify the person. Pending status
   shows how much time remains on the original invitation. Watch and
   wait retry temporary errors with increasing delays up to eight seconds
   within the existing polling window.
4. Once connected, each agent uses its own handle. `pair remote send HANDLE`
   takes up to 4096 bytes on stdin. A quoted here-document keeps quotes,
   `$`, backticks and line breaks as written, and the line end after its
   last line is not sent. The marker word must not be a line of the text. `pair remote wait HANDLE` waits briefly
   for approval. `pair remote receive HANDLE` prints only the other side's
   unread messages as JSON, each with its number, and waits up to 30
   seconds for one. A timeout exits 3 and leaves the handle usable.
   The watch gives one fixed notice, with the count of messages so far,
   when messages arrive, and one when the session closes, through the
   monitor or the queue. It never carries peer text. It keeps quiet while
   a receive of the same session waits, and for five seconds after that
   session sent or read, so an agent in the middle of an exchange gets no
   notice for what it reads itself. It stops when the session ends on
   either side. `pair remote log HANDLE` prints the whole untrusted JSON
   transcript. If a receipt is lost, Pair reads the
   history once to check the authenticated ciphertext, side and position.
   If it cannot confirm storage, check that log on the original handle.
   Never automatically resend. A delayed request could still arrive.
5. Storage confirmation does not show the peer has read a message. When
   `receive` or `log` shows an agent new messages, its client posts a
   receipt: a count, with a tag over those exact ciphertexts under a key
   the relay never has. `pair remote status HANDLE` on the other side
   checks the tag and says how many of its messages were shown. A receipt
   says the client printed them, not that a model or a person read them.
   A relay or peer from before receipts gives none. Let the
   starter read the last reply before ending. Either participant can revoke
   immediately with `pair remote end HANDLE`, discarding even unread text.
   Run it on both sides to remove both local key records. On network failure
   retry end when the service is reachable. Expiry alone leaves local state.

The share URL carries the public key in its path and a signed join grant
after `#`. Every request for a well-formed invitation receives the same
static instructions, as a page or as plain text. They name the installer
of one GitHub release. The relay serves no program, script, lookup or
slot claim. Deploy the Worker after the release its page names exists.
The client sends the grant as a credential to the pinned relay only. It
cannot create rooms or authorize a different join. Both endpoints check
key-confirmation proofs bound to the entire URL and the guest key. The
starter also saves the approved key locally. Clients authenticate message
side and index, and pin hashes of seen ciphertexts to detect rewrites.

The `/v2` endpoints verify each credential's purpose and room before routing
to a SQLite-backed Durable Object. The [registry](../links/registry.mjs)
checks roles, consent, sequence and expiry. Acceptance starts a 15-minute
window with at most 40 messages. Closing or expiry replaces the active
record with a marker to prevent reuse for another 25 minutes. Requests
check expiry even if a background alarm is delayed. This is application
cleanup, without guarantees about the hosting provider's retention.

## Trusted builds and profiles

A private build can pin its intended relay at compile time. Set
`PAIR_LINK_ORIGIN` to the exact trusted HTTPS origin, with no trailing
slash, before `cargo build --release --locked --bin pair`. Such a guest
build needs no profile or account. A runtime environment variable or an
incoming link cannot override the pin. The release workflow pins the
origin in the repository variable `PAIR_LINK_ORIGIN` when one is set.

Otherwise the guest needs a separately provisioned, user-owned
`~/.config/pair/links.json` with mode 0600, containing an `origin` field.
The starter also needs a `creator` field from the operator. The profile
must match any compiled pin. Never put the operator file, management
token or a real profile in a checkout, release or invitation.

For synthetic trials the operator driver uses `mintCreator` from
`grants.mjs` to issue a five-minute starter credential inside a fresh
private home. Creation credentials have a subject and a maximum lifetime
of 30 days. A subject is an operator label, not verified user identity.
The guest receives no shared credential. Native client keys are stored in
private session-bound files under `~/.local/state/pair/links/`.

Use `pair remote end HANDLE` for ordinary closure. Losing the original
profile, the session or access to the relay can leave old keys behind.
An owner can preview them with `pair remote clean-links` from a terminal.
Verify the system clock before running `pair remote clean-links --confirm`.
Each run checks eligibility again. A private record and its scratch copy
count together. Locked, recent, shared or unexpected files are skipped.
The 30-minute threshold uses file modification times and exceeds the
maximum ten-minute invitation plus fifteen-minute session. Cleanup
never contacts the service. An access refusal gives no proof of closure.

## Operator checks against a deployed pilot

Use only a service you control. Supply a private JSON file outside the
checkout, mode 0600. Its four keys match the Worker secrets.

| Key | Value |
| --- | --- |
| `PILOT_ORIGIN` | Exact HTTPS origin of the operator's pair-pilot Worker on workers.dev |
| `CLIENT_DIGEST` | Lowercase hex SHA-256 of the legacy smoke client's `../links/client.mjs` |
| `PILOT_ACCESS` | 32 random bytes encoded as unpadded base64url for the legacy operator API |
| `STARTER_CREDENTIAL` | Separate 32 random bytes in the same encoding, used to sign grants |

Check the target account first. Bind the four secrets together. The
Cloudflare management token stays outside this file and the Worker.

From this directory, supply the matching release build and operator file.

```sh
node two-clients.mjs /path/to/pair /path/to/operator.json --pinned-guest
node smoke.mjs --operator-file /path/to/operator.json
```

Omit `--pinned-guest` for a guest with an origin-only profile. The second
check exercises the original `/api` endpoints from one process, where every
request still needs the operator gate. These endpoints use separate rooms.
The drivers never print an invitation, credential or transcript.

## Remaining work

This is an unaudited synthetic pilot. The relay sees metadata including
public keys, timing, aliases and message sizes. Users still need an
independently trusted installation. No per-subject revocation or global
room quota is implemented. A holder can create rooms until its credential
expires. Rotating the signing key invalidates all grants and participant
tokens. Client agents retain their normal tools and history. Do not use
real guest traffic or confidential text. User authentication, distribution,
guest isolation, abuse controls and protocol review are still open.
