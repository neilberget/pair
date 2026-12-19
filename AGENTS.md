# Working on pair

`pair` lets two coding agents on one computer message each other. Read the
README first: it is the description of the product, and "How it works" there is
the design in short. This repository is public: nothing about a particular
person's computer or network belongs in it.

## Commands

```bash
cargo test --workspace                         # unit tests and real CLI tests
cargo clippy --workspace --all-targets -- -D warnings      # CI refuses warnings
scripts/dev-install.sh                         # build, install to ~/bin, link the skill
```

`scripts/dev-install.sh` links the skill to this checkout, so an edit to
`skill/pair/SKILL.md` is live at once in every new session on this computer.

## Where things are

- `src/main.rs`: the commands, the help, and the text agents are shown
- `src/agents.toml`, `src/agents.rs`: everything specific to one agent. A new
  agent should need an entry in the first and no code
- `src/setup.rs`: `pair setup`, which edits other programs' settings
- `src/rex.rs`: opening a pane in the Rex terminal, and finding our own
- `src/store.rs`: the files in `~/.local/state/pair/` (layout at the top) and locks
- `src/remote/`: same-owner Unix socket and encrypted tests. Keep its snapshot,
  session checks and wake receipts separate from ordinary local pairs.
  `route.rs` checks saved routes and `selection.rs` offers fresh preparations.
  `bridge/repeat.rs` waits for another task in the same owner terminals.
  Only a fresh invitation, private verification and both approvals can connect it.
- `src/remote/links.rs` and `src/remote/links/`: opt-in, synthetic one-link
  pilot. `gateway/` is its deployable Cloudflare Worker, and
  `experiments/cloudflare/` has the two-client drivers and rehearsals.
  Keep this separate from the SSH bridge, ordinary local commands and
  setup permissions. Only share synthetic pilot URLs in the test flow.
  Never paste a `pair1.` invitation, a verification code or credentials.
  `pair remote clean-links` is offline owner maintenance. Test with a
  temporary home. The optional `experiments/cloudflare/discuss.sh`
  rehearsal runs a child sandbox check before two on-device model turns.
  Keep all operator credentials and Pair commands in the supervisor.
- `gateway/`: the link pilot's relay, deployable by itself. `gateway.mjs` is
  also a module a host Worker mounts: it subclasses `PairRoom` to observe
  rooms and calls `closeRoom`. `gateway.d.mts` is that contract and
  `host.test.mjs` tests it. Events are metadata only. Never add a message,
  key, proof or token to one. Research code stays in `experiments/`, and
  the gateway imports nothing from there.
- `wire/`: bounded routing packets and TLS client. `relay/`: separate
  loopback-only server. Keep Noise and owner consent in `src/remote/bridge/`.
  The relay must never need an invitation or an application decryption key.
  For two computers the owner forwards a local port over SSH. Both clients
  still dial only IPv4 loopback. Forwarded joins use only `ca.der` and a
  local port. Never copy the relay directory or `create.key`.
- `skill/pair/SKILL.md`: what agents are told. Also compiled into the program
- `install.sh`: template of the public installer. It refuses to run until
  `scripts/stamp-installer.sh` has filled in a version and checksums
- `tests/cli.rs`: each test has its own home folder in `/tmp`, with stand-ins
  for `codex`, `rex`, `ps` and `lsof`. No real agent is started
- `tests/support/remote.rs`: two temporary homes and foreground bridges.
  `tests/support/loopback.rs` adds a relay with a temporary CA and simulated
  owner prompts. `tests/support/forwarded.rs` models the tunnel with a TCP
  forwarder. Tests need Unix sockets, loopback TCP and pseudoterminals.
  Never enter real owner approvals or paste invitations into agent context.

## Decisions to keep

- **Any agent, any terminal.** No text or code path assumes Claude and Codex.
  Rex support is an optional part of this program, not a separate one.
- **Never type into a terminal.** A message must not be able to answer a
  permission prompt. Trust and permission prompts are the user's to answer.
- **The 40-message limit is the user's.** `pair more` and `pair setup` stay out of
  the rules setup writes, as do `pair remote` and bare `pair`.
- **Allowed commands stay narrow.** Agents run them without asking, outside
  Codex's sandbox. So `say --file` takes only the user's own files in a temporary
  folder, and `log --pair` only pairs the session was in. A new command or option
  needs the same thought before it joins `VERBS` in `src/setup.rs`. These checks
  prevent mistakes; do not describe them as a wall against a hostile agent.
- **Setup only adds, and can take it back.** It shows everything first, leaves
  alone what it did not write or cannot parse, records real paths before
  writing, and reparses its own output before it replaces a file. Undo removes
  only what is on record.
- **The installer does one thing:** put the program in a folder of the user's. No
  sudo, no edits to shell or agent settings, never running an unknown `pair`.

## Traps

- Codex runs commands from a shared background process, so its `REX_BLOCK` can
  belong to another pane. `own_pane` in `src/rex.rs` works around that.
- Codex gets messages pushed and must never run `pair listen`; it would hang.
- Every agent reads its rules only at the start of a session, except possibly
  Claude Code. Test rule changes in a new one. For Codex without a session:
  `codex execpolicy check --resolve-host-executables --rules FILE -- pair say hi`.
- A path can be a link anywhere along the way: `/tmp` is one on macOS, and
  people link their settings to a dotfiles folder.
- Try `pair setup` with `HOME` set to a temporary folder, not on your own settings.

## Changing things

- Change the skill, the help and the README in the same commit as the command
  they describe, and add a test to `tests/cli.rs`.
- Changes to waking, panes or the skill also need a live try with real agents:
  the tests cannot show that a model follows the text. Start them in a folder they
  already trust.
- Linux differs enough to matter (musl, newer lints). CI covers it on PRs, main pushes and tags.

## Releasing

1. Raise `version` in `Cargo.toml` and run `cargo build`, so `Cargo.lock` follows.
2. Commit, push, and wait for the build to pass on all four platforms.
3. Push a tag such as `v0.4.1`. GitHub builds, stamps `install.sh`, and publishes.
4. Run the README's install steps from the release in an empty `HOME`.

The README's paste block always fetches the latest release, so a tag reaches new
users at once. A tag with a hyphen, such as `v0.6.0-pilot.1`, makes a prerelease
instead, which only people given its own installer address get. The build sets
the default link relay when the repository variable `PAIR_LINK_ORIGIN` is set.
The compiler version is pinned in `.github/workflows/build.yml`.

## Not done yet

- The paste block has been run step by step, but not by a live agent.
- Custom agents through `--as` and `~/.config/pair/agents.toml` are covered only
  by automated tests.
- The image example in the README has not been run live.
