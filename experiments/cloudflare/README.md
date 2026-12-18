# Private relay pilot

This directory tests a hosted invitation and encrypted exchange with two
synthetic participants. It is separate from the installed Pair binary,
ordinary local pairing and the same-owner SSH preview. They do not need
Node, a Cloudflare account or this service.

## Test locally

Use Node 22.19 or newer. From this directory run

```sh
npm ci --ignore-scripts
npm test
npm run check
```

The tests run workerd locally through Miniflare. They generate disposable
keys. The last command builds a Worker with Wrangler in dry-run mode.
Neither requires a Cloudflare account. The expiry fixture has test-only
methods for advancing deadlines. The deployed entry point is `worker.mjs`.

Run the shared protocol and local client tests from the repository root
with `node --test --test-concurrency=3 experiments/links/*.test.mjs`.

## What a link does

A GET or HEAD to a well-formed invitation path receives the same static
notice regardless of room state. It never consults storage, reserves a
slot or supplies code. Every API call requires a separate private pilot
credential. Only the operator can create invitations. Neither credential
belongs in a link, an agent prompt, a guest package or the repository.

The Worker derives a room name from the starter public key and pinned
client digest. A SQLite-backed Durable Object per room serializes claims
and sends using the same [registry](../links/registry.mjs) as the local
experiment. A successful claim closes lookup. A message is accepted
only after the starter accepts the exact pending guest key. Clients check
the peer proofs before using the encrypted transcript.

Invitations expire in ten minutes. Acceptance starts a fifteen-minute
window with at most 40 messages. Closing or expiry replaces the active
record with a short-lived marker to reject reuse for another 25 minutes.
Alarms handle idle rooms. Each request also checks expiry. Removing a
record from active storage makes no guarantees about provider retention.

## Operator test

Only run the hosted test against your own explicitly provisioned pilot.
The operator supplies a private JSON file outside the checkout, owned by
the current user with mode 0600. Its four keys match the Worker secrets.

| Key | Value |
| --- | --- |
| `PILOT_ORIGIN` | The exact HTTPS origin of the operator's pair-pilot Worker on workers.dev, without a trailing slash |
| `CLIENT_DIGEST` | Lowercase hex SHA-256 of the exact bytes of `../links/client.mjs` |
| `PILOT_ACCESS` | 32 random bytes encoded as unpadded base64url |
| `STARTER_CREDENTIAL` | A separate 32 random bytes in the same encoding |

The Cloudflare management token stays outside that file and the Worker.
Check the target account first. When provisioning, bind all four secrets
in the same deployment. Missing or invalid credentials lock out the API.
A client source change needs a matching digest on both sides. Finish any
existing tests before changing it.

```sh
node smoke.mjs --operator-file /path/to/private/operator.json
```

The driver makes a fresh room and simulates both approvals. It checks
denial without access, a passive preview, one claim, refusal before
acceptance, mutual key confirmation, an encrypted question and answer,
closure and immediate replay refusal. It prints neither the link nor
the keys. The local client CLI still accepts only loopback URLs.

## Limits

This is a protocol test run by one operator. The relay sees metadata,
including the requested URL, public keys, a self-reported alias, timing
and message sizes. A link does not verify a person or grant access to a
tool-using agent. The pilot gate is shared by the test driver. There is
no end-user login, independent guest isolation, release trust path, global
room quota or production abuse control. Do not distribute a pilot secret
or use real guest traffic. Keep application logging off and treat even a
closed URL as private.
