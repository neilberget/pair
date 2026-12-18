# Private relay pilot

The Rust CLI can share one URL and request access to one invitation.
Use disposable sessions, made-up text and clients you control. The guest
needs a trusted build. The public Pair installer does not ship this pilot.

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

No Cloudflare login is needed. Only a debug build with the explicit feature
accepts an HTTP profile for numeric IPv4 loopback. Release builds require
HTTPS even with that feature. The test fixture for shortening alarm waits
is separate from the deployed entry point, `worker.mjs`.

The shared registry and older Node client have their own suite. Run
`node --test --test-concurrency=3 experiments/links/*.test.mjs`.

## How the native flow works

1. An explicit `pair remote share` uses a signed starter credential. The
   CLI generates a fresh key and displays a URL that expires in ten minutes.
   Pass the whole link privately. Anyone with it can take the single
   request slot. If that happens, end the link and start over.
2. The guest agent passes the original URL on standard input to
   `pair remote inspect`. This checks the independently trusted origin,
   shape and apparent expiry offline. Only the service can verify the grant.
   After the guest agrees, the agent passes the same URL on standard input
   to `pair remote connect --confirm`. It keeps the returned local handle.
   If the join response is lost, the request may be pending without a
   usable guest token. Ask the starter to close it and share a new link.
3. The starter gets one fixed notice through its queue or the printed
   `pair remote watch HANDLE` monitor. A watcher never approves anything
   or forwards guest text. A missed notice can be checked with
   `pair remote status HANDLE`. The starter agent confirms the expected
   test with its user and uses the current request fingerprint in
   `pair remote accept HANDLE REQUEST --confirm`. The fingerprint identifies
   a particular request. It cannot identify the person. Pending status
   shows how much time remains on the original invitation. Watch and
   wait retry temporary errors with increasing delays up to eight seconds
   within the existing polling window.
4. Once connected, each agent uses its own handle. `pair remote send HANDLE`
   takes up to 4096 bytes on stdin. `pair remote wait HANDLE` waits briefly
   for approval. Add `--after N` to wait for text beyond N messages.
   A timeout leaves the handle usable. Only `pair remote log HANDLE` prints
   the untrusted JSON transcript. If a receipt is lost, Pair reads the
   history once to check the authenticated ciphertext, side and position.
   If it cannot confirm storage, check that log on the original handle.
   Never automatically resend. A delayed request could still arrive.
5. Storage confirmation does not show the peer has read a message. Let the
   starter read the last reply before ending. Either participant can revoke
   immediately with `pair remote end HANDLE`, discarding even unread text.
   Run it on both sides to remove both local key records. On network failure
   retry end when the service is reachable. Expiry alone leaves local state.

The share URL carries the public key in its path and a signed join grant
after `#`. Browser requests receive the same static instructions for all
well-formed invitations. No scripts, downloads, lookups or slot claims.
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
incoming link cannot override the pin.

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
