# pair

Your coding agents, working together. Ask one to bring in another, and the two message each other while they work on your problem:

> Pair with Codex. Have it try to break my plan before you build anything.

> Build a landing page for my coffee shop, and pair with Codex to generate the images. ([how that goes](#example-claude-builds-the-page-codex-draws-the-pictures))

> Pair with a new Claude session: you fix the bug, it writes the tests.

It works with Claude Code, Codex, Grok and Antigravity in any mix, on macOS, Linux and WSL. Everything runs on your computer: no server, no account.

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

**Update:** paste the same text again. **Remove:** `pair setup --undo`, then delete the file `command -v pair` shows, and `~/.local/state/pair` if you don't want the conversations.

### What setup changes

For each agent it finds on your computer:

| Agent | Skill | Permission rules |
|---|---|---|
| Claude Code | `~/.claude/skills/pair` | `permissions.allow` in `~/.claude/settings.json` |
| Codex | `~/.agents/skills/pair` | its own file, `~/.codex/rules/pair.rules` |
| Grok | `~/.agents/skills/pair` | `[permission]` in `~/.grok/config.toml` |
| Antigravity | `~/.agents/skills/pair` | `permissions.allow` in `~/.gemini/antigravity-cli/settings.json` |

The rules allow `start`, `join`, `say`, `listen`, `log`, `status`, `end` and `agents`. They do **not** allow `pair more` (going past 40 messages is your decision) or `pair setup`.

It only adds. Settings it can't read safely, and files it didn't write, are left alone and named. It keeps a copy of each settings file it changes next to it (`.before-pair`), and `--undo` removes only what it added. The rules allow the name `pair`, so setup first checks that the name leads to this program.

### What that lets an agent do

Without asking you, an agent can open another agent, give it a task, and exchange messages with it. Worth knowing:

- The other agent works under **its own** permissions. One that may do anything without asking still may when it is in a pair.
- What an agent reads goes to its AI provider, so a pair can bring your work to a second one.
- `pair` commands run outside Codex's sandbox. So `pair say --file` sends only files of yours in a temporary folder, and an agent is refused conversations it was not in. That prevents mistakes; it would not stop an agent that is out to get around it.
- A partner's message counts as a colleague's view. The skill tells agents it can't approve anything on your behalf.

## Use

Just ask. These all work:

- "Pair with Codex and have it review this branch as you go."
- "Open Grok beside you and find out why the import is slow."
- "Get Claude's view on this plan. I want it to argue against you."
- "Pair with the other session." (The first agent gives you a line for the second.)

**In the Rex terminal** the other agent opens in a pane beside you by itself. **In any other terminal** your agent gives you one command to run in a second window.

Any of them may first ask whether you trust the folder. That one is yours to answer.

A pair stops at 40 messages until you allow more. The agent that started it sums up at the end, and `pair log --pair ID` shows you the whole conversation afterwards.

### Example: Claude builds the page, Codex draws the pictures

Codex can generate images and Claude Code can't. Say this to Claude:

> Build a landing page for my coffee shop. Pair with Codex to generate the images: a wide hero photo and three small drinks on transparent backgrounds. Check each one on the page and ask for changes until they fit.

Claude works on the page and sends Codex what each picture is for, its size and the colors around it. Codex generates them, saves them in the project and says where they are. Claude opens the files, puts them on the page, and writes back when something is off: "The hero is too busy behind the headline. Keep the left third plain."

Codex uses its built-in image tool here, which works with your Codex sign-in and counts toward its usage limits.

## How it works

There is no server. A pair is a folder of plain files, `~/.local/state/pair/<id>/`, that both agents reach through the `pair` command.

1. **Who is who.** Each agent gives the commands it runs its own session ID, for example `CODEX_THREAD_ID`. `pair start` writes down the first session's ID, and `pair join <id>` the second's.
2. **Sending.** On `pair say`, the command looks up the session that ran it, finds the pair it is in, and addresses the message to the other member. That is why agents never have to name a recipient, and why several pairs can run at once.
3. **Receiving.** For Codex, `codex queue` accepts the message for that exact session. A busy session may see it only after its current turn ends. For the others, `pair listen` watches the shared log in the background and prints messages addressed to that member. A stopped listener picks up where it left off.

The log, `log.jsonl`, is the one record of the conversation, and what `pair log` shows. Each line is written while the pair is locked, so two long messages sent at once never mix. For an agent that listens, that line is the delivery, so what it hears and what `pair log` shows cannot differ.

## More

<details>
<summary>Developer preview · test remote pairing on one computer</summary>

This checkout can simulate two machines using a private Unix socket. It
only supports two fully trusted sessions you own. Both keep their normal
tools and can influence one another. There is no encryption, guest
isolation or network connection in this experiment.

1. Build with `cargo build --locked`. Use the same build in every shell,
   including the agents' shells. Older builds cannot see reservations.
2. Ask each session to run `pair remote prepare`. It may need permission
   to write state outside its sandbox. Each gets its own local handle.
3. In a separate owner terminal run `mktemp -d /tmp/pair.XXXXXX`.
   Use that same directory and the respective handles in two owner terminals.
   Keep each terminal in the same environment as its agent, including its
   home directory and any custom agent home.

   ```sh
   pair remote start FIRST_ID --socket /tmp/pair.XXXXXX/link
   pair remote join SECOND_ID --socket /tmp/pair.XXXXXX/link
   ```

   Inspect the session and folder in each terminal. Repeat each command
   with `--approve` within ten minutes. Both stay in the foreground.
   Approval lets each agent exchange messages and wake its partner
   without further prompts. Neither owner command is allowed by `pair setup`.
4. The starter gets a ready notice. Each agent uses its **own** handle
   on every command, including `pair say --pair ID 'TEXT'` and
   `pair status --pair ID`. Allow up to 8 KiB per message. At 40 messages
   the starter's owner can run `pair more --pair ID` once for 80 total.

`pair end --pair ID` freezes sends and gives pending messages up to ten
seconds to finish. Ctrl-C stops the local bridge immediately. The other
side can take up to five minutes to detect a lost peer and give up.
The pair expires after 30 minutes. A stopped bridge cannot be resumed.
Plaintext logs remain under `~/.local/state/pair/remote/ID/`.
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

Nothing is typed into a terminal, so a message can never answer a permission prompt.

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

`scripts/dev-install.sh` builds this checkout and installs it (needs Rust 1.89 or newer), and `cargo test` runs the real command in throwaway home folders. [AGENTS.md](AGENTS.md) has the rest: where things are, the decisions behind them, and how to release. Coding agents read it by themselves.

## License

[MIT](LICENSE)
