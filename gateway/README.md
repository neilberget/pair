# Pair gateway

The relay behind `pair remote share`: a Cloudflare Worker with one Durable
Object per invitation. It passes encrypted text, and files when both
clients take them, between two Pair clients and holds them only while their session runs: fifteen minutes for clients up
to v0.6.1, an hour for newer ones, and never more than four. It never has
a key that opens a message. Deploy it as it is, or mount it in a Worker of your own that
wants to know when rooms open and close.

This is an unaudited pilot. Use made-up text and clients you control.
Local pairing and the same-owner SSH preview do not use it.

## Check it locally

From the checkout root, with Node 22.19 or newer:

```sh
npm ci --prefix gateway --ignore-scripts
npm test --prefix gateway
npm run check --prefix gateway
```

The tests run the Worker in a local workerd. No Cloudflare login is
needed. `fixture.mjs` starts that instance. `expiry.fixture.mjs` and
`host.fixture.mjs` are test entry points beside the deployed one,
`worker.mjs`. The first shortens an alarm wait and the second is a
host as described below.

The drivers that run the real `pair` program against this relay are
[research experiments](../experiments/cloudflare/README.md).

## Host it yourself

Use a Cloudflare account you control. You can customize `"name"` in
[wrangler.json](wrangler.json) (it defaults to `pair-gateway`). The Worker
needs two secrets:

| Name | Value |
| --- | --- |
| `PILOT_ORIGIN` | The exact HTTPS origin clients will use, with no trailing slash |
| `STARTER_CREDENTIAL` | 32 random bytes as unpadded base64url. It signs every grant and token |
| `MIN_PAIR_VERSION` | Optional SemVer (for example `0.9.0`). Refuses older clients on new invites and joins |

Generate `STARTER_CREDENTIAL` locally and keep a backup outside any git checkout:

```sh
openssl rand -base64 32 | tr '+/' '-_' | tr -d '='
```

Set the secrets and deploy:

```sh
cd gateway
npx wrangler secret put PILOT_ORIGIN
npx wrangler secret put STARTER_CREDENTIAL
npx wrangler deploy
```

Deploy after the release that [landing.mjs](landing.mjs) names exists,
because the invitation page sends a first-time guest to its installer.

A starter needs a creation grant from you. Make one on your own computer,
with the same two values in the environment and never in a file in a
checkout:

```sh
node -e "import('./grants.mjs').then(g => console.log(g.mintCreator(process.env, 'sam-laptop', Date.now() + 7 * 86400000)))"
```

Save that line on the starter computer in `~/.config/pair/links.json` (mode `0600`)
as `{"origin":"https://your-gateway.example","creator":"<grant>"}`. Guests
connecting to your gateway only need `{"origin":"https://your-gateway.example"}`
(mode `0600`), with no `creator`. "Trusted builds and profiles" below has the rest.
Rotating `STARTER_CREDENTIAL` ends every grant and every open room's tokens.

## Mount it in your own Worker

A host is a Worker that answers its own paths and hands `/v2/` and `/join/`
to the gateway. It can observe each room and close one. It cannot read a
message, and it needs no change to this folder. [gateway.d.mts](gateway.d.mts)
is the whole contract.

```js
import { PairRoom as Room, closeRoom, relay } from 'pair-gateway'

// Bind this class as the Durable Object namespace ROOMS, with SQLite storage.
export class PairRoom extends Room {
  async observe(event) {
    // { type: 'join', room, at, phase: 'pending', was: 'open', messages: 0, maxMessages: 40, expires, guest }
    await this.env.DB.prepare('...').bind(event.room, event.type).run()
  }
}

export default {
  async fetch(request, env) {
    const answer = await relay(request, env)
    if (answer) return answer
    // The host's own routes. After its own checks, to end a room:
    // await closeRoom(env, id)
  },
}
```

- **Setup.** The host needs the `nodejs_compat` flag, the two secrets above
  and the `ROOMS` binding. `PILOT_ORIGIN` is the host's own origin.
- **Events.** `observe` is called once for each `invite`, `join`, `accept`,
  `send` and `end`, after the change is stored. An end says who caused it:
  `starter`, `guest`, `host` or `expiry`. A room that runs out of time ends
  by its alarm, with no request, and that is reported too.
- **Metadata only.** An event carries the room's ID, the time, the phase
  before and after, the message count and the most the room takes, the
  expiry, the subject of the creation grant on an invite and the guest's
  unverified name on a join.
  In a room where a side signed in, it also carries `users`, as below.
  No ciphertext, key, proof, token or credential is ever in one.
- **Order.** Events from one room can reach a slow host out of order.
  Each carries the whole count and phase, so write them so that an older
  one cannot undo a newer one.
- **Files.** An upload is not an event. The message that names a file is
  a `send` like any other.
- **Failure.** The relay's answer waits for `observe`. What it throws is
  dropped, so a failing host loses the event and the room carries on.
- **Closing.** `closeRoom` checks no credential. It is for code that holds
  the binding and has made its own decision. The observer hears of it as an
  end by `host`.

### Setting a room's limits

A room has three limits: how long its link takes a request, how long the
session runs once accepted, and how many messages both sides send between
them. The relay's own are 30 minutes, 60 minutes and 100 messages. A host
can give each new room others, such as what a user chose in its settings:

```js
const answer = await relay(request, env, {
  // Any of the three, or nothing for the relay's own.
  limits: ({ user, subject }) => ({ linkTtlMs: 900000, sessionTtlMs: 7200000, maxMessages: 150 }),
})
```

- **When.** `limits` is called once for each invite that passed its
  credential check. `user` is the signed-in starter's name, or null for a
  creation grant. `subject` is the grant's subject, or that same name.
- **Bounds.** A link lasts 1 minute to 2 hours, a session 1 minute to
  4 hours, and a room takes 1 to 200 messages. The relay brings a number
  outside those to the nearest one inside. A limit that is left out or is
  not a whole number is the relay's own. What `limits` throws is a 503,
  and no room is made.
- **Older clients.** Pair up to v0.6.1 refuses a link of more than eleven
  minutes, stops reading a room that holds more than 40 messages, tells a
  guest's user that a session is fifteen minutes, and lets its owner clear
  local records after thirty. So a room gets more than 10 minutes,
  15 minutes and 40 messages only if both of its clients ask. A client
  asks by adding `"limits": true` to its invite or join body, which says
  that it reads its room's limits from the relay's answers. An invite
  without it makes a room as older clients assume. A join without it
  brings the room down to 15 minutes and 40 messages. Limits below those
  apply to every client.
- **What both sides are told.** The answers to invite, join and status
  carry `sessionTtlMs` and `maxMessages`. Status has the last word, since
  a join can lower both. Events carry `maxMessages`. `limits` is only a
  flag: a client cannot ask for a number, and any other value is a 400.
- **Messages stay 4096 bytes** of text each, whatever the room's limits.

### Encrypted files

A room can also hold files, sealed by the client with a key the relay
never has. Each is at most 10 MiB, a room holds at most 20 and 50 MiB
in all, counted by plaintext size, and whatever a room's other limits.

- **Older clients.** Pair up to v0.7.0 cannot read a file, so a room
  takes them only if both of its clients ask. A client asks by adding
  `"files": true` to its invite or join body. A join without it makes a
  room without files, even if its invite asked. In a room that takes them,
  the answers to invite, join and status carry
  `files: { maxFileBytes, maxTotalBytes, maxFiles }`. Elsewhere they carry
  no `files` at all. Like `limits`, it is only a flag: any other value is a 400.
- **Storing.** `POST /v2/ID/files/FILE`, with the participant's token as
  its bearer, `Content-Type: application/octet-stream` and the ciphertext
  as its body: a 12-byte IV, the sealed bytes and a 16-byte tag. `FILE` is
  32 random bytes as unpadded base64url, chosen by the sender. The answer
  is 201 `{ id, size }`, with the plaintext size. A body over 10 MiB and
  28 bytes is a 413, one of 28 bytes or fewer a 400, any other type a 415.
  A room not yet connected, a file ID already used and a room that is full
  are each a 409, as is a room that does not take files.
- **Fetching.** `GET` on the same path, by either side, gives the
  ciphertext back as `application/octet-stream`, or a 404 for a file the
  room does not hold.
- **Naming.** The sender then sends a message with `"kind": "file"` beside
  its `index` and `box`, sealed as any other message is, holding what the
  other side needs to fetch and open the file. Status lists it with its
  `kind`. In a room without files such a message is a 400.
- **Storage.** The ciphertext is kept in the room's own SQLite storage, in
  rows of 512 KiB. When the room ends, is closed or runs out of time, every
  row of it is deleted in the same step. The relay sees only each file's
  ID, size and timing.

### Minimum client version

Set `MIN_PAIR_VERSION` in the environment, or pass `minVersion` in the hooks
given to `relay()`, to require a minimum Pair version (SemVer, for example
`0.8.0`) on new room entrypoints (`POST /v2/invite` and `POST /v2/:id/join`).
`hooks.minVersion` takes precedence over `env.MIN_PAIR_VERSION` when given.

- **When unset or empty**, older clients that send no `Pair-Version` header
  keep working unchanged.
- **When active**, a request to `POST /v2/invite` or `POST /v2/:id/join`
  whose `Pair-Version` header is missing, malformed or older than the minimum
  is refused before touching storage or consuming the room's join slot, with
  HTTP `426`, a `Pair-Min-Version` header and `{ error: 'Upgrade required', minVersion }`.
- **In-flight rooms keep running.** Status, accept, send, read, end and file
  requests are not blocked, so already-open sessions finish cleanly if the
  minimum is raised mid-session.
- **Malformed config fails closed.** A non-empty `minVersion` that is not a
  valid SemVer string answers `503` on new invites and joins.
- **Host routes.** `pair-gateway/version` exports `parseVersion`,
  `compareVersions`, `meetsVersion` and `requireVersion` so a host Worker can
  apply the same check to its own endpoints (such as `/codes/*`).

### Signing users in

By itself the relay knows nobody by name: a creation grant carries an
operator's label, and a guest is whoever holds the link. A host that has
user accounts can vouch for both sides. It gives `relay` one function:

```js
const answer = await relay(request, env, {
  // Whose sign-in token is this? { user: 'sam' }, or null if unknown or revoked.
  authenticate: token => lookUp(env, token),
})
```

- **Starting.** A signed-in client sends its token as the bearer of
  `POST /v2/invite`, in place of a creation grant. The relay asks
  `authenticate` and makes the room for that user. A token it does not
  know is a 401. Creation grants keep working beside this.
- **Joining.** A signed-in guest sends the join grant as before and adds
  its token in a `Pair-Identity` header. A guest who sends none joins
  unnamed, as before. A token that is shown and not known is a 403, never
  a quiet unnamed join.
- **Signed-in guests only.** An invite body of `{ "id": ..., "verified": true }`
  makes a room that refuses a join without a known token, with a 403 and
  `Sign-in required`. The refusal leaves the room's one request free, so
  the guest can sign in and ask again.
- **What both sides are told.** The answers to invite, join and status
  carry `users: { starter, guest }`, each a name or null, and
  `verifiedOnly: true` for such a room. Events carry the same `users`. A
  room where nobody signed in has neither field.
- **What it proves.** The host says that the request which brought a
  room's key also brought that user's token. The clients show it as the
  relay's word, since that is what it is. Messages stay sealed between the
  two keys either way.
- **Revoking.** `authenticate` is asked on every invite and every join and
  nothing is cached, so a token the host stops answering for cannot start
  or join another room. Rooms already open run out their time, or the host
  closes them.
- **The token itself** is the host's: 1 to 128 of `A-Z a-z 0-9 . _ -`. The
  relay passes it to `authenticate` and keeps no copy. A name is 1 to 32 of
  the same characters, starting with a letter or digit.

`pair remote login` gets a token with the device flow of RFC 8628, sent
as JSON, on three paths of the same origin that the host answers itself:

| Request | Answer |
| --- | --- |
| `POST /oauth/device` `{ "label": "sam-laptop" }` | `{ device_code, user_code, verification_uri, verification_uri_complete, expires_in, interval }` |
| `POST /oauth/token` `{ "device_code": ... }` | 200 `{ access_token, user }`, or 400 `{ error }` with `authorization_pending`, `slow_down`, `access_denied` or `expired_token` |
| `POST /oauth/revoke` `{ "token": ... }` | 200, whether or not the token was known |

The user opens `verification_uri` in a browser, signs in to the host and
approves the code the terminal shows. A host without these paths has no
sign-in, and its starters use creation grants.

## How the native flow works

1. An explicit `pair remote share` uses a signed starter credential, or
   the token from `pair remote login` on a relay that signs users in. The
   CLI generates a fresh key and prints one line to send, holding a URL that
   expires in ten minutes. Pass the whole line privately. Anyone with it can take the single
   request slot. If that happens, end the link and start over.
   `pair remote share --verified` makes a link that only a signed-in guest
   can use.
2. The guest pastes that line into their own agent. If `pair remote inspect`
   is available, the agent gives it the original URL on stdin. It checks the
   independently trusted origin, shape and apparent expiry offline. Only
   the service can verify the grant. The agent compares the version from
   that check with the minimum on the link's page, fetched without the
   fragment. If Pair is missing, too old or reports no version, the
   page explains how to install or update from GitHub, verify the new
   version with `pair --version`, run `pair setup` with approval and check
   the link with the new Pair.
   The offline check also says which name the starter would see, or that
   the guest would join unverified.
   After the guest agrees, the agent passes the same URL on standard input
   to `pair remote connect --confirm`. It keeps the returned local handle.
   A guest refused for want of a sign-in has used nothing up: the link
   still takes them once their owner has signed in.
   If the join response is lost, the request may be pending without a
   usable guest token. Ask the starter to close it and share a new link.
3. The starter gets one fixed notice through its queue or the printed
   `pair remote watch HANDLE` monitor. That watch stays for the whole
   session, and a second one for the same handle ends at once. An agent
   that is woken by a command that ends uses `--once`. A watcher never
   approves anything or forwards guest text. If the link ends unused,
   by expiry or a withdrawn request, the watch says so in one fixed line,
   and `pair remote share --again HANDLE` replaces it on the same relay.
   `share`, `inspect` and `status` give the time a link expires. A missed notice can be checked with
   `pair remote status HANDLE`. The starter agent confirms the expected
   test with its user and uses the current request fingerprint in
   `pair remote accept HANDLE REQUEST --confirm`. The fingerprint identifies
   a particular request. It cannot identify the person. Status names a
   signed-in guest as `@name · signed in to` the relay's host, which is
   the relay's word for whose token came with the request, and any other
   guest as unverified. The guest is shown the starter the same way. The
   request flags a match between the two accounts on this relay. Pending status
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
The client sends the grant as a credential to the selected relay only. It
cannot create rooms or authorize a different join. Both endpoints check
key-confirmation proofs bound to the entire URL and the guest key. The
starter also saves the approved key locally. Clients authenticate message
side and index, and pin hashes of seen ciphertexts to detect rewrites.

The `/v2` endpoints verify each credential's purpose and room before routing
to a SQLite-backed Durable Object. The [registry](registry.mjs)
checks roles, consent, sequence and expiry. Acceptance starts the room's
session window, with its own count of messages: 15 minutes and 40 for
released clients, as "Setting a room's limits" above has it. Closing or
expiry replaces the active record with a marker to prevent reuse for as
long as that room's link and session could have run together. Requests
check expiry even if a background alarm is delayed. This is application
cleanup, without guarantees about the hosting provider's retention.


## Trusted builds and profiles

A private build can supply a default relay at compile time. Set
`PAIR_LINK_ORIGIN` to the exact trusted HTTPS origin, with no trailing
slash, before `cargo build --release --locked --bin pair`. Such a guest
build needs no profile or account. The release workflow uses the repository
variable `PAIR_LINK_ORIGIN` for this default. A runtime environment variable
or incoming link cannot choose a relay.

To use a different relay, the owner can run `pair remote login ORIGIN`
for an independently trusted HTTPS origin or provision a user-owned
`~/.config/pair/links.json` with mode 0600, containing an `origin` field.
An unsigned starter also needs a `creator` field from the operator. Both
`inspect` and `connect` check the link against the saved login, then the
profile if there is no login, then the build default if neither exists.
Each existing handle keeps its original relay. Never put the operator
file, management token or a real profile in a checkout, release or invitation.

On a relay that signs users in, the saved login takes precedence over the
`creator` field. The owner runs `pair remote login` in a terminal of their own, never an
agent, and approves the code it shows in a browser. The token is kept in
`~/.config/pair/login.json`, mode 0600, with the origin it belongs to,
and goes to that origin only. It comes before `links.json` when both are
there. `pair remote whoami` shows the account and relay offline.
`pair remote logout` removes the login and asks the relay to revoke it.

The operator issues a starter's `creator` value with `mintCreator` from
`grants.mjs`, as shown under "Host it yourself" above. Creation credentials
have a subject and a maximum lifetime of 30 days. A subject is an operator
label, not verified user identity. The synthetic drivers issue one for five
minutes inside a fresh private home.
The guest receives no shared credential. Native client keys are stored in
private session-bound files under `~/.local/state/pair/links/`.

Use `pair remote end HANDLE` for ordinary closure. Losing the original
profile, the session or access to the relay can leave old keys behind.
An owner can preview them with `pair remote clean-links` from a terminal.
Verify the system clock before running `pair remote clean-links --confirm`.
Each run checks eligibility again. A private record and its scratch copy
count together. Locked, recent, shared or unexpected files are skipped.
The 30-minute threshold uses file modification times and exceeds the
ten-minute invitation plus fifteen-minute session that this client is
given. A client that asks the relay for longer limits has to keep its
records for as long as those allow. Cleanup
never contacts the service. An access refusal gives no proof of closure.

## Remaining work

This is an unaudited synthetic pilot. The relay sees metadata including
public keys, timing, aliases and message sizes. Users still need an
independently trusted installation. No global room quota is implemented,
and a room's files are bounded only by its own limits.
A creation grant cannot be revoked by itself: its holder can create rooms
until it expires, and rotating the signing key invalidates all grants and
participant tokens. A sign-in token can be revoked, by the host that
issued it. A name a host vouches for is that host's claim, with no proof
inside the encrypted session, and this relay alone has no accounts at all.
Client agents retain their normal tools and history. Do not use
real guest traffic or confidential text. Distribution, guest isolation,
abuse controls and protocol review are still open.
