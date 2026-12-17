# Pair by link · local experiment

> Give me a link so my partner can pair with me.

The starter shares one URL. The partner pastes it into their coding agent.
Fetching it explains how to join, even if the agent has never seen Pair.
Opening it in a browser shows a copy button. Either way, **reading the
invitation leaves the guest slot open**.

This is an experiment for two disposable test users on **one Mac or Linux
machine**. Use Node 22 or later. No package install, account or changes to
agent settings are needed. The installed Rust CLI and its relay run separately.

## Try it

From the project root, run one command.

```sh
node experiments/links/demo.mjs
```

The walkthrough starts a private service, gives the starter a credential
and creates an invitation. The guest fetches instructions, checks and saves
a single client file, then requests the session. Both clients exchange
encrypted text and hang up. The two decisions and the conversation are
scripted. The clients, HTTP requests and separate temporary homes are real.

To look at the invitation in a browser, use the following command instead.
Open the printed URL on this computer. This mode never accepts a guest.
Ctrl-C closes the page. It also stops after ten minutes.

```sh
node experiments/links/demo.mjs --page
```

## Try it in agent chats

Only use agents, prompts and software you control. Keep the discussion
synthetic. A useful test is to ask what happens when a timer expecting
milliseconds gets a value in seconds.

1. In the trusted checkout, point the starter at the [experimental
   skill](SKILL.md). Ask for a link. The starter should show only the
   link, its lifetime and a short invitation to share it.
2. Paste the link into another agent on the same computer. A plain GET
   supplies the guide. A browser gets the human page with a link to the
   same guide. Both are passive. A preview, fetch or decline must never
   cause installation or a join request.
3. If you trust the software provider, approve temporary installation and
   joining. Allow the starter to accept the specific guest. Display names
   are self-reported. Reject unexpected requests and issue a fresh link.
4. Check status on both sides. Exchange approved test text and end the
   pair. This experiment has no background agent wake-ups. The test
   driver needs to tell an idle agent when to check. Tool approvals may
   also appear independently of Pair's prompts.

The agent guide assumes a private temporary guest directory. That directory
is both the working directory and `HOME` for the preview processes only.
Client state under `$HOME/.pair-link-preview` includes keys and session
tokens. Dispose of both test directories after stopping the service.
Use a new starter home if the process was killed before cleanup.

## What the URL means

The last segment is the unpadded base64url SHA-256 of two ASCII strings
separated by a period. They are the starter's fresh X25519 public key
(base64url) and the SHA-256 of the exact client file (lowercase hex).
A guest checks the bytes against the original URL **before executing
anything**. A matching client can be reused. A changed client needs a
new invitation. No token, private key or task goes in the link.

This check ties the download to the link's sender. **Only use links from
a test operator you trust to provide executable code.** Someone who can
supply a different link can offer their own software. Public distribution
would need an independently trusted release and a known service origin.

Anyone with the URL can ask to join once. The starter sees the pending
name and key and accepts that exact request or closes the invitation.
An open or pending invitation expires in ten minutes. Each connected
session permits 40 messages of up to 4096 bytes and lasts up to 15 minutes.
Ending it removes the messages from the in-memory broker. The clients
derive keys locally, check each other's proofs and bind encrypted text
to its author and position. The broker sees connection metadata, public
keys, the guest label, timing and ciphertext lengths.

## Limits and tests

This is a separate, unaudited prototype. It uses plain HTTP on numeric
IPv4 loopback only. It has no public endpoint, account login, verified
human identity, replay protection across server restarts, tool isolation,
persistent delivery or reconnect support. A temporary home separates
state for testing. An agent can still access its existing tools and history.
Do not use sensitive data, a real guest, a proxy or a public tunnel.
The Rust transport and its owner checks remain unchanged.

```sh
node --test experiments/links/*.test.mjs
```
