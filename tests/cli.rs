//! Runs the real command in a throwaway HOME, with stand-ins for `codex` and
//! `rex` that record what they were asked to do, and for `ps` and `lsof`. Set PAIR_BIN to check another build.

use std::fs;
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::thread;
use std::time::Duration;

struct World {
    home: PathBuf,
}

#[derive(Debug)]
struct Out {
    code: i32,
    out: String,
    err: String,
}

const CLAUDE: &[(&str, &str)] = &[("CLAUDE_CODE_SESSION_ID", "claude-1"), ("REX_BLOCK", "block:a")];
const CODEX: &[(&str, &str)] = &[("CODEX_THREAD_ID", "thread-1"), ("REX_BLOCK", "block:stale")];
const GROK: &[(&str, &str)] = &[("GROK_SESSION_ID", "grok-1"), ("REX_BLOCK", "block:g")];
const AGY: &[(&str, &str)] = &[("ANTIGRAVITY_CONVERSATION_ID", "agy-1"), ("REX_BLOCK", "block:v")];
const BOT: &[(&str, &str)] = &[("CURSOR_CONVERSATION_ID", "bot-1")];
const BOT_2: &[(&str, &str)] = &[("CURSOR_CONVERSATION_ID", "bot-2")];
const PLAIN: &[(&str, &str)] = &[];

impl World {
    fn new() -> World {
        static N: AtomicU32 = AtomicU32::new(0);
        let name = format!("pair-test-{}-{}", std::process::id(), N.fetch_add(1, Ordering::Relaxed));
        let home = Path::new("/tmp").join(name);
        fs::create_dir_all(home.join("bin")).unwrap();
        let w = World { home };
        w.script("codex", r#"[ -e "$HOME/codex-fails" ] && { echo "no such thread" >&2; exit 1; }
printf '%s\n' "$@" >> "$HOME/codex-calls""#);
        w.script("rex", r#"if [ "$1" = block ]; then
  [ -e "$HOME/pane-closed" ] && { echo "Error: block target not found" >&2; exit 3; }
  [ -e "$HOME/rex-down" ] && { echo "Error: cannot connect" >&2; exit 1; }
  echo '{}'; exit 0
fi
[ -e "$HOME/rex-down" ] && { echo "Error: cannot connect" >&2; exit 1; }
printf '<%s>' "$@" >> "$HOME/rex-calls"
echo '{"block_ids":["block:new"]}'"#);
        // This process has a terminal, as in an ordinary pane.
        w.script("ps", r#"echo "$PPID 1 ttys001 /x/pair""#);
        w
    }

    /// An agent whose commands come from a background process, with these
    /// panes of its own: block and folder.
    fn background(&self, panes: &[(&str, &str)]) {
        let (mut list, mut env, mut cwd) = (String::new(), String::new(), String::new());
        for (i, (block, folder)) in panes.iter().enumerate() {
            let pid = 90000010 + i;
            list += &format!("echo '{pid} 1 ttys00{i} /y/codex'\n");
            env += &format!("[ \"$5\" = {pid} ] && echo 'codex --x REX_BLOCK={block} HOME=/h'\n");
            cwd += &format!("[ \"$3\" = {pid} ] && printf 'p{pid}\\nfcwd\\nn%s\\n' '{folder}'\n");
        }
        self.script("ps", &format!(
            "if [ \"$1\" = eww ]; then\n{env}exit 0\nfi\necho \"$PPID 90000001 ?? /x/pair\"\necho '90000001 1 ?? /x/codex'\necho '90000002 1 ttys009 /x/other'\n{list}"
        ));
        self.script("lsof", &format!("{cwd}exit 0"));
    }

    fn script(&self, name: &str, body: &str) {
        let path = self.home.join("bin").join(name);
        fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
    }

    fn command(&self, who: &[(&str, &str)], args: &[&str]) -> Command {
        let mut c = Command::new(tested());
        c.args(args)
            .env_clear()
            .env("HOME", &self.home)
            .env("PATH", format!("{}:/opt/homebrew/bin:/usr/bin:/bin", self.home.join("bin").display()))
            .envs(who.iter().copied())
            .current_dir(&self.home)
            .stdin(Stdio::null());
        c
    }

    fn run(&self, who: &[(&str, &str)], args: &[&str]) -> Out {
        let o = self.command(who, args).output().unwrap();
        Out {
            code: o.status.code().unwrap_or(-1),
            out: String::from_utf8(o.stdout).unwrap(),
            err: String::from_utf8(o.stderr).unwrap(),
        }
    }

    fn ok(&self, who: &[(&str, &str)], args: &[&str]) -> String {
        let o = self.run(who, args);
        assert_eq!(o.code, 0, "{args:?}: {o:?}");
        o.out
    }

    fn fails(&self, who: &[(&str, &str)], args: &[&str], message: &str) {
        let o = self.run(who, args);
        assert_eq!(o.code, 1, "{args:?}: {o:?}");
        assert_eq!(o.err.trim(), format!("pair: {message}"));
    }

    fn read(&self, file: &str) -> String {
        fs::read_to_string(self.home.join(file)).unwrap_or_default()
    }

    fn state(&self) -> PathBuf {
        self.home.join(".local/state/pair")
    }

    /// A pair `a` started and `b` joined.
    fn pair(&self, a: &[(&str, &str)], b: &[(&str, &str)]) -> String {
        let id = started(&self.ok(a, &["start", "Fix", "it"]));
        self.ok(b, &["join", &id]);
        id
    }
}

impl Drop for World {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.home);
    }
}

fn tested() -> String {
    std::env::var("PAIR_BIN").unwrap_or(env!("CARGO_BIN_EXE_pair").into())
}

fn started(out: &str) -> String {
    out.strip_prefix("Pair ").unwrap().split(' ').next().unwrap().to_string()
}

fn mode(p: &Path) -> u32 {
    fs::metadata(p).unwrap().permissions().mode() & 0o777
}

#[test]
fn messages_go_both_ways() {
    let w = World::new();
    let out = w.ok(CLAUDE, &["start", "Fix", "it"]);
    let id = started(&out);
    assert!(out.contains(&format!("ask the agent to run: pair join {id}\n")));
    assert!(out.contains(&format!("Start the Monitor tool: command `pair listen --pair {id}`, timeout_ms 1800000")));
    assert!(out.contains("finished, sum up for the user."));
    assert_eq!((mode(&w.state()), mode(&w.state().join(&id))), (0o700, 0o700));
    assert!(out.contains(&format!("pair say --pair {id} --file PATH")));
    w.fails(CLAUDE, &["join", &id], "you started that pair; the other session joins it");
    w.fails(CLAUDE, &["say", "hi"], "nobody has joined yet; you will be told when someone has. Nothing was sent");

    let out = w.ok(CODEX, &["join", &id]);
    assert!(out.contains("You are paired with Claude Code,"));
    assert!(out.contains(&format!("pair say --pair {id} 'TEXT'")));
    assert!(out.contains("finished, Claude Code sums up for the user."));
    assert!(out.ends_with("The task, as Claude Code gave it:\nFix it\n"));

    assert_eq!(w.ok(CLAUDE, &["say", "look at", "a.rs"]), "Sent to Codex (1 of 40).\n");
    assert_eq!(w.read("codex-calls"), format!("queue\n--thread=thread-1\n--message=[pair {id}: from Claude Code, message 1] look at a.rs\n"));

    let long = format!("naïve “quotes” $HOME `x` {{session}}\n{}", "wörd ".repeat(100));
    fs::write(w.home.join("msg.txt"), &long).unwrap();
    assert_eq!(
        w.ok(CODEX, &["say", "--file", "msg.txt"]),
        "Sent to Claude Code (2 of 40). Claude Code is not listening right now; it gets this when it next listens.\n"
    );
    assert_eq!(w.ok(CODEX, &["log", "2"]).lines().skip(1).collect::<Vec<_>>().join("\n").trim(), long.trim());
    assert_eq!(w.ok(CLAUDE, &["log", "-n", "1"]), w.ok(CLAUDE, &["log", "2"]));
    assert!(w.ok(CLAUDE, &["log"]).contains(" · Claude Code\nlook at a.rs\n"));
    assert_eq!(
        w.ok(CLAUDE, &["status"]).lines().skip(1).collect::<Vec<_>>(),
        ["Claude Code (you): joined, not listening", "Codex: joined, messages go straight in"]
    );

    w.ok(CLAUDE, &["end"]);
    let heard = w.ok(CLAUDE, &["listen", &id]);
    let heard: Vec<&str> = heard.lines().collect();
    assert_eq!(heard.len(), 3, "{heard:?}");
    assert_eq!(heard[0], format!("[pair {id}] Codex joined the pair and is ready."));
    let cut: String = long.trim().chars().take(380).collect();
    let cut = cut.split_whitespace().collect::<Vec<_>>().join(" ");
    assert_eq!(heard[1], format!("[pair {id}: from Codex, message 2] {cut} ... [cut; read it all with: pair log 2 --pair {id}]"));
    assert_eq!(heard[2], format!("[pair {id}] ended"));
    // Read once: a restarted watch does not repeat them.
    assert_eq!(w.ok(CLAUDE, &["listen", "--pair", &id]), format!("[pair {id}] ended\n"));
    // The log is still there after the end, by ID, from anywhere.
    assert!(w.ok(PLAIN, &["log", "--pair", &id, "1"]).contains("look at a.rs"));
    assert!(w.ok(CODEX, &["log", "--pair", &id, "1"]).contains("look at a.rs"));
    // An agent that was not in it does not, not even one now in the same pane.
    let refused = format!("this session was not in pair {id}. The user can read it in a terminal: pair log --pair {id}");
    w.fails(GROK, &["log", "--pair", &id], &refused);
    let later = &[("CLAUDE_CODE_SESSION_ID", "claude-2"), ("REX_BLOCK", "block:a")];
    w.fails(later, &["log", "--pair", &id], &refused);
    w.fails(CODEX, &["join", &id], "that pair has ended");
}

#[test]
fn concurrent_starts_keep_commands_and_listeners_in_their_pair() {
    let w = World::new();
    let (a, b) = thread::scope(|s| {
        let first = s.spawn(|| started(&w.ok(AGY, &["start", "first task"])));
        let second = started(&w.ok(AGY, &["start", "second task"]));
        (first.join().unwrap(), second)
    });
    assert_ne!(a, b);
    let mut ids = [&a, &b];
    ids.sort();
    let [first, second] = ids;
    let ambiguous = format!("multiple active pairs: {first}, {second}. Use --pair ID to choose one");
    // Waiting for a join still counts. Never default to the most recent pair.
    w.fails(AGY, &["end"], &ambiguous);
    assert_eq!(w.ok(AGY, &["status"]).matches("Nobody has joined yet").count(), 2);

    let other = &[("CODEX_THREAD_ID", "thread-2")];
    w.ok(CODEX, &["join", &a]);
    w.ok(other, &["join", &b]);
    for args in [
        &["say", "wrong pair"][..],
        &["listen", "--once", "--timeout", "1"],
        &["log"],
        &["more"],
        &["end"],
    ] {
        w.fails(AGY, args, &ambiguous);
    }
    assert!(w.read("codex-calls").is_empty());
    let status = w.ok(AGY, &["status"]);
    assert_eq!(status.matches("0 of 40 messages").count(), 2);
    assert!(status.contains(&format!("pair {a} in ")) && status.contains(&format!("pair {b} in ")));
    w.ok(AGY, &["more", "--pair", &a, "5"]);
    w.ok(AGY, &["say", "--pair", &a, "for one"]);
    fs::write(w.home.join("msg"), "for two").unwrap();
    w.ok(AGY, &["say", "--file", "msg", "--pair", &b]);
    let pushes = w.read("codex-calls");
    assert!(pushes.contains(&format!("--thread=thread-1\n--message=[pair {a}: from Antigravity, message 1] for one")));
    assert!(pushes.contains(&format!("--thread=thread-2\n--message=[pair {b}: from Antigravity, message 1] for two")));
    let status = w.ok(AGY, &["status", "--pair", &a]);
    assert!(status.contains("1 of 5 messages") && !status.contains(&format!("pair {b} in ")));
    assert!(w.ok(other, &["status"]).contains("1 of 40 messages"));

    w.ok(CODEX, &["say", "first reply"]);
    w.ok(other, &["say", "second reply"]);
    w.fails(AGY, &["listen", &b, "--pair", &a, "--once"], "usage: pair listen [--pair ID] [--once] [--timeout SECONDS]");
    for (id, expected, unrelated) in [(&a, "first reply", "second reply"), (&b, "second reply", "first reply")] {
        let heard = w.ok(AGY, &["listen", "--once", "--pair", id, "--timeout", "1"]);
        assert!(heard.starts_with(&format!("[pair {id}] Codex joined")));
        assert!(heard.contains(&format!("[pair {id}: from Codex, message 2]\n{expected}")));
        assert!(heard.ends_with(&format!("pair listen --once --pair {id}\n")));
        assert!(!heard.contains(unrelated));
        let log = w.ok(AGY, &["log", "--pair", id]);
        assert!(log.contains(expected) && !log.contains(unrelated));
    }
    w.ok(AGY, &["end", "--pair", &a]);
    assert!(w.ok(AGY, &["status"]).starts_with(&format!("pair {b} in ")));
    w.ok(AGY, &["say", "last reply"]);
    assert!(w.ok(other, &["log"]).contains("last reply"));
    assert!(!w.ok(AGY, &["log", "--pair", &a]).contains("last reply"));
    w.ok(AGY, &["end"]);
    w.fails(AGY, &["status"], "this session is not in a pair (pair start, or pair join ID)");
}

#[test]
fn a_new_pair_after_a_session_reset_does_not_hide_the_first() {
    let w = World::new();
    let original = w.pair(CLAUDE, GROK);
    let reset = &[("CLAUDE_CODE_SESSION_ID", "after-clear"), ("REX_BLOCK", "block:a")];
    let new = w.pair(reset, CODEX);
    let err = w.run(reset, &["say", "ambiguous"]);
    assert_eq!(err.code, 1);
    assert!(err.err.contains(&original) && err.err.contains(&new));
    assert!(w.ok(CODEX, &["log"]).is_empty());
    w.ok(reset, &["end", "--pair", &new]);
    w.ok(reset, &["say", "back to the first"]);
    assert!(w.ok(GROK, &["log"]).contains("back to the first"));
}

#[test]
fn a_worker_can_open_a_helper_beside_its_own_pane() {
    let w = World::new();
    let parent = started(&w.ok(CLAUDE, &["start", "--with", "codex"]));
    w.ok(CODEX, &["join", &parent]);
    let here = fs::canonicalize(&w.home).unwrap();
    w.background(&[("block:new", here.to_str().unwrap()), ("block:other", "/elsewhere")]);
    let child = started(&w.ok(CODEX, &["start", "--with", "grok"]));
    assert!(w.read("rex-calls").contains("<split><-b><block:new>"));
    w.ok(GROK, &["join", &child]);
    w.ok(CLAUDE, &["say", "question"]);
    w.ok(GROK, &["say", "answer"]);
    let pushes = w.read("codex-calls");
    assert!(pushes.contains(&format!("[pair {child}] Grok joined")));
    assert!(pushes.contains(&format!("[pair {parent}: from Claude Code, message 1] question")));
    assert!(pushes.contains(&format!("[pair {child}: from Grok, message 1] answer")));
    w.ok(CODEX, &["say", "--pair", &parent, "report"]);
    w.ok(CODEX, &["say", "--pair", &child, "follow up"]);
    assert!(w.ok(CLAUDE, &["log"]).contains("report"));
    assert!(w.ok(GROK, &["log"]).contains("follow up"));
    w.ok(CODEX, &["end", "--pair", &child]);
    assert_eq!(w.ok(CODEX, &["log"]), w.ok(CLAUDE, &["log"]));
}

#[test]
fn remote_reservations_and_local_pairs_remain_exclusive() {
    let w = World::new();
    let a = w.pair(CLAUDE, GROK);
    let b = w.pair(CODEX, CLAUDE);
    for id in [&a, &b] {
        assert!(w.run(CLAUDE, &["remote", "prepare"]).err.contains("already in pair"));
        w.ok(CLAUDE, &["end", "--pair", id]);
    }
    let prepared = w.ok(CLAUDE, &["remote", "prepare"]);
    let remote = prepared.split_whitespace().nth(1).unwrap();
    let waiting = started(&w.ok(GROK, &["start"]));
    let reserved = format!("this session is reserved for {remote}. Use --pair {remote} on each command");
    for args in [&["start"][..], &["join", &waiting], &["status"], &["say", "hello"], &["remote", "prepare"]] {
        w.fails(CLAUDE, args, &reserved);
    }
    assert!(w.ok(GROK, &["status"]).contains("Nobody has joined yet"));
    w.ok(CLAUDE, &["end", "--pair", remote]);
    w.ok(CLAUDE, &["join", &waiting]);
    w.ok(CLAUDE, &["start"]);
}

#[test]
fn start_opens_the_partner_beside_this_rex_pane() {
    let w = World::new();
    let out = w.ok(CLAUDE, &["start", "--with", "grok", "Fix it"]);
    let id = started(&out);
    assert!(out.starts_with(&format!("Pair {id} created. Grok is opening in a new pane.\n\nStart the Monitor tool")));
    let calls = w.read("rex-calls");
    assert!(calls.starts_with("<split><-b><block:a><--split><right><--focus=false><-c><"), "{calls}");
    assert!(calls.ends_with(&format!("<--label><Grok (pair)><--json><--><grok><You are being paired with Claude Code, in another session on this computer. Run this command first: pair join {id}>")), "{calls}");
    w.ok(GROK, &["join", &id]);
    w.ok(CLAUDE, &["say", "hi"]);
    w.ok(CLAUDE, &["end"]);
    let out = w.ok(CLAUDE, &["start", "--where", "below", "--beside", "block:x", "--with", "codex"]);
    assert!(out.contains("Codex is opening in a new pane."));
    assert!(w.read("rex-calls").contains("<split><-b><block:x><--split><below>"));
    w.ok(CLAUDE, &["end"]);
    assert!(w.ok(CLAUDE, &["start", "--with", "codex", "--where", "tab"]).contains("in a new tab."));
    assert!(w.read("rex-calls").contains("<run><-s><block:a><--focus=false>"));
}

#[test]
fn start_says_how_to_open_the_partner_without_rex() {
    let w = World::new();
    let shown = |out: &str| {
        let id = started(out);
        assert!(out.contains(&format!("\n  grok 'You are being paired with Claude Code, in another session on this computer. Run this command first: pair join {id}'\n")), "{out}");
    };
    let outside = &[("CLAUDE_CODE_SESSION_ID", "claude-1")];
    let out = w.ok(outside, &["start", "--with", "grok", "Fix it"]);
    assert!(out.contains("created. To open Grok in it, the user can run this in another terminal"), "{out}");
    shown(&out);
    w.ok(outside, &["end"]);
    shown(&w.ok(CLAUDE, &["start", "--with", "grok", "--where", "none"]));
    w.ok(CLAUDE, &["end"]);
    assert_eq!(w.read("rex-calls"), "");
    fs::write(w.home.join("rex-down"), "").unwrap();
    let out = w.ok(CLAUDE, &["start", "--with", "grok"]);
    assert!(out.contains("No pane could be opened (Error: cannot connect). To open Grok"), "{out}");
    shown(&out);

    w.fails(CODEX, &["start", "--with", "nope"], "no agent `nope`. Known: codex, antigravity, grok, claude, grokbot. Add others in ~/.config/pair/agents.toml");
    w.fails(CODEX, &["start", "--wat", "x"], "unknown option --wat");
    w.fails(CODEX, &["start", "--with", "grok", "--where", "up"], "--where is right, left, above, below, tab or none, not up");
}

#[test]
fn finds_the_pane_of_an_agent_that_runs_in_the_background() {
    let w = World::new();
    let here = fs::canonicalize(&w.home).unwrap();
    let here = here.to_str().unwrap();
    w.background(&[("block:other", "/elsewhere"), ("block:mine", here)]);
    w.ok(CODEX, &["start", "--with", "claude"]);
    assert!(w.read("rex-calls").starts_with("<split><-b><block:mine>"));
    w.ok(CODEX, &["end"]);

    // The only one will do, wherever the command was run from.
    w.background(&[("block:only", "/elsewhere")]);
    w.ok(CODEX, &["start", "--with", "claude"]);
    assert!(w.read("rex-calls").contains("<split><-b><block:only>"));
    w.ok(CODEX, &["end"]);

    w.background(&[("block:a", here), ("block:b", here), ("block:c", "/elsewhere")]);
    w.fails(CODEX, &["start", "--with", "claude"], &format!("more than one Rex pane could be this session. Add --beside BLOCK with the right one; ask the user if you cannot tell:\n  block:a  {here}\n  block:b  {here}"));
    w.fails(CODEX, &["status"], "this session is not in a pair (pair start, or pair join ID)");

    // A partner opened for someone else is not the one asking.
    w.background(&[("block:new", here), ("block:last", here)]);
    w.ok(GROK, &["start", "--with", "codex", "--beside", "block:g"]);
    w.ok(CODEX, &["start", "--with", "claude"]);
    assert!(w.read("rex-calls").contains("<split><-b><block:last>"));
    w.ok(CODEX, &["end"]);

    w.background(&[]);
    assert!(w.ok(CODEX, &["start", "--with", "claude"]).contains("the user can run this in another terminal"));
}

#[test]
fn a_partner_messages_are_pushed_to_can_start() {
    let w = World::new();
    let out = w.ok(CODEX, &["start", "Fix it"]);
    assert!(out.contains("Its messages arrive here as new messages"));
    let id = started(&out);
    w.fails(CODEX, &["say", "hi"], "nobody has joined yet; you will be told when someone has. Nothing was sent");
    w.ok(CLAUDE, &["join", &id]);
    assert_eq!(w.read("codex-calls"), format!("queue\n--thread=thread-1\n--message=[pair {id}] Claude Code joined the pair and is ready.\n"));
    w.ok(CLAUDE, &["say", "hi"]);
    assert!(w.read("codex-calls").ends_with(&format!("--message=[pair {id}: from Claude Code, message 1] hi\n")));
    w.fails(CODEX, &["listen"], "nothing to listen for: Claude Code's messages start a new turn here by themselves, once this one has ended. End your turn to get them");

    // A turn is not spent on the news when the partner already has a task.
    w.ok(CODEX, &["end"]);
    fs::remove_file(w.home.join("codex-calls")).unwrap();
    w.pair(CODEX, CLAUDE);
    assert_eq!(w.read("codex-calls"), "");
}

#[test]
fn an_agent_woken_when_a_command_ends() {
    let w = World::new();
    let id = started(&w.ok(GROK, &["start"]));
    let out = w.ok(AGY, &["join", &id]);
    assert!(out.contains(&format!("Start `pair listen --once --pair {id}` in the background with run_command")));
    assert!(out.ends_with("No task yet: Grok will send it. Once you are set up, end your turn.\n"));

    assert_eq!(w.ok(AGY, &["listen", "--once", "--timeout", "1"]), format!("[pair {id}] nothing yet\n"));
    let waiting = w.command(AGY, &["listen", "--once"]).stdout(Stdio::piped()).spawn().unwrap();
    while !w.ok(GROK, &["status"]).contains("Antigravity: joined, listening") {}
    assert_eq!(w.ok(GROK, &["say", "two\nlines"]), "Sent to Antigravity (1 of 40).\n");
    assert_eq!(
        String::from_utf8(waiting.wait_with_output().unwrap().stdout).unwrap(),
        format!("[pair {id}: from Grok, message 1]\ntwo\nlines\n\n[pair {id}] To hear from Grok again, run: pair listen --once --pair {id}\n")
    );
    assert!(w.ok(GROK, &["status"]).contains("Antigravity: joined, not listening"));
}

#[test]
fn two_of_the_same_agent() {
    let w = World::new();
    let other = &[("CLAUDE_CODE_SESSION_ID", "claude-9"), ("REX_BLOCK", "block:z")];
    let id = w.pair(CLAUDE, other);
    assert!(w.ok(other, &["say", "from two"]).starts_with("Sent to Claude Code (1 of 40)."));
    assert!(w.ok(CLAUDE, &["say", "from one"]).starts_with("Sent to Claude Code 2 (2 of 40)."));
    w.ok(CLAUDE, &["end"]);
    let heard = w.ok(CLAUDE, &["listen", &id]);
    assert!(heard.contains(&format!("[pair {id}: from Claude Code 2, message 1] from two\n")) && !heard.contains("from one"));
    let heard = w.ok(other, &["listen", &id]);
    assert!(heard.contains(&format!("[pair {id}: from Claude Code, message 2] from one\n")) && !heard.contains("from two"));
}

#[test]
fn an_agent_pair_has_never_heard_of() {
    let w = World::new();
    let id = started(&w.ok(CLAUDE, &["start"]));
    let out = w.ok(PLAIN, &["join", &id, "--as", "kimi"]);
    assert!(out.contains(&format!("Run `pair listen --once --pair {id} --as kimi`")), "{out}");
    assert!(out.contains(&format!("Send with: pair say --pair {id} --as kimi 'TEXT'")), "{out}");
    w.ok(PLAIN, &["say", "--pair", &id, "--as", "kimi", "use", "--as", "here"]);
    assert!(w.ok(CLAUDE, &["log"]).contains(" · kimi\nuse --as here\n"));
    w.ok(CLAUDE, &["say", "hello"]);
    let heard = w.ok(PLAIN, &["listen", "--once", "--pair", &id, "--as", "kimi"]);
    assert!(heard.starts_with(&format!("[pair {id}: from Claude Code, message 2]\nhello\n")));
    assert!(heard.ends_with(&format!("run: pair listen --once --pair {id} --as kimi\n")));
    w.fails(PLAIN, &["say", "hi"], "run this from an agent's session. If you are an agent pair does not recognise, add --as NAME to every command");
    w.fails(PLAIN, &["status", "--as", "a/b"], "agent `a/b`: the id may only have letters, digits, - and _");
    w.fails(PLAIN, &["status", "--as", "codex"], "this is not a Codex session: it has no session ID");
}

#[test]
fn agents_can_be_added_and_replaced() {
    let w = World::new();
    let config = w.home.join(".config/pair");
    fs::create_dir_all(&config).unwrap();
    fs::write(config.join("agents.toml"), r#"
[[agent]]
id = "pi"
name = "Pi"
session_env = "PI_SESSION"
open = ["pi", "--say", "{prompt}"]
wake = "push"
push = ["codex", "{session}", "{message}"]

[[agent]]
id = "grok"
name = "My Grok"
session_env = "GROK_SESSION_ID"
wake = "lines"
"#).unwrap();
    let id = w.pair(CLAUDE, &[("PI_SESSION", "pi-1")]);
    assert_eq!(w.ok(CLAUDE, &["say", "hi"]), "Sent to Pi (1 of 40).\n");
    assert_eq!(w.read("codex-calls"), format!("pi-1\n[pair {id}: from Claude Code, message 1] hi\n"));
    let list = w.ok(GROK, &["agents"]);
    assert!(list.contains("My Grok") && list.contains("(you)") && list.contains("Antigravity"), "{list}");
    fs::write(config.join("agents.toml"), "[[agent]]\nid = \"x\"\nname = \"X\"\nwake = \"push\"\n").unwrap();
    w.fails(GROK, &["agents"], "agent `x`: wake = \"push\" also needs push and session_env");
}

#[test]
fn a_failed_send_is_not_counted() {
    let w = World::new();
    w.pair(CLAUDE, CODEX);
    fs::write(w.home.join("codex-fails"), "").unwrap();
    w.fails(CLAUDE, &["say", "hi"], "Codex could not be reached, nothing was sent: no such thread");
    fs::remove_file(w.home.join("codex-fails")).unwrap();
    assert_eq!(w.ok(CLAUDE, &["log"]), "");
    assert_eq!(w.ok(CLAUDE, &["say", "hi"]), "Sent to Codex (1 of 40).\n");
}

#[test]
fn a_closed_pane_is_noticed() {
    let w = World::new();
    let id = started(&w.ok(CLAUDE, &["start", "--with", "codex"]));
    w.ok(CODEX, &["join", &id]);
    fs::write(w.home.join("rex-down"), "").unwrap(); // proves nothing
    w.ok(CLAUDE, &["say", "hi"]);
    fs::write(w.home.join("pane-closed"), "").unwrap();
    w.fails(CLAUDE, &["say", "hi"], "Codex's session is closed. Nothing was sent");
    assert!(w.ok(CLAUDE, &["status"]).contains("Codex: session closed\n"));
    w.ok(CODEX, &["say", "hi"]);
}

#[test]
fn the_limit_holds_until_the_starter_raises_it() {
    let w = World::new();
    let id = w.pair(CLAUDE, CODEX);
    assert_eq!(w.ok(CLAUDE, &["more", "1"]), "limit is now 1\n");
    w.ok(CODEX, &["say", "one"]);
    let stop = format!("1 messages reached. Stop, sum up for the user and ask whether to go on (then: pair more --pair {id})");
    w.fails(CODEX, &["say", "two"], &stop);
    w.fails(CODEX, &["more"], "ask the user; Claude Code or the user raises the limit");
    assert_eq!(w.ok(CLAUDE, &["more"]), "limit is now 41\n");
}

#[test]
fn sessions_are_matched_to_their_pair() {
    let w = World::new();
    let id = w.pair(CLAUDE, GROK);
    // After /clear the session ID changes but the pane does not.
    let cleared = &[("CLAUDE_CODE_SESSION_ID", "claude-2"), ("REX_BLOCK", "block:a")];
    assert!(w.ok(cleared, &["status"]).starts_with(&format!("pair {id} in ")));
    w.ok(&[("GROK_SESSION_ID", "grok-2"), ("REX_BLOCK", "block:g")], &["join", &id]);
    // Another agent in the same pane is not the same session.
    let later = &[("ANTIGRAVITY_CONVERSATION_ID", "agy-2"), ("REX_BLOCK", "block:a")];
    w.fails(later, &["status"], "this session is not in a pair (pair start, or pair join ID)");
    let stranger = &[("CLAUDE_CODE_SESSION_ID", "claude-3"), ("REX_BLOCK", "block:z")];
    w.fails(stranger, &["say", "--pair", &id, "hi"], &format!("this session is not in pair {id}"));
    w.fails(CODEX, &["join", &id], "another session already joined that pair");
    let other = started(&w.ok(stranger, &["start"]));
    w.ok(CLAUDE, &["join", &other]);
    w.ok(CLAUDE, &["join", &other]); // Rejoining still works while in several pairs.
    w.ok(CLAUDE, &["say", "--pair", &other, "hi"]);
    assert!(w.ok(stranger, &["log"]).contains("hi"));
    assert!(w.ok(GROK, &["log"]).is_empty());
    // Codex's shells can carry another pane's ID, so it never counts for Codex.
    w.pair(stranger, CODEX);
    let same_block = &[("CODEX_THREAD_ID", "thread-2"), ("REX_BLOCK", "block:stale")];
    w.fails(same_block, &["status"], "this session is not in a pair (pair start, or pair join ID)");
    w.fails(AGY, &["join"], "which pair? pair join ID");
    w.fails(AGY, &["join", "../../x"], "bad pair id");
    w.fails(AGY, &["join", "abc123"], "no pair abc123");
    w.fails(CODEX, &["say", "  "], "nothing to send");
}

#[test]
fn the_innermost_agent_wins() {
    let w = World::new();
    // Claude Code started from Codex's shell has both variables.
    let both = &[("CODEX_THREAD_ID", "thread-1"), ("CLAUDE_CODE_SESSION_ID", "claude-1")];
    let me = std::process::id();
    let ps = |nearest: &str| {
        w.script("ps", &format!(
            "echo \"$PPID 90000000 ?? /x/pair\"; echo \"90000000 90000001 ?? /bin/{nearest}\"; echo \"90000001 {me} ?? /bin/other\""
        ));
        w.ok(both, &["agents"])
    };
    assert!(ps("claude").lines().any(|l| l.starts_with("claude") && l.ends_with("(you)")));
    assert!(ps("codex").lines().any(|l| l.starts_with("codex") && l.ends_with("(you)")));
}

#[test]
fn logs_from_before_0_3_still_open() {
    let w = World::new();
    let dir = w.state().join("2520e9");
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("meta.json"), r#"{"id":"2520e9","created":1.5,"cwd":"/x","task":"","claude_session":"claude-1","claude_block":null,"codex_thread":null,"codex_block":null,"sent":1,"limit":40,"ended":false}"#).unwrap();
    fs::write(dir.join("log.jsonl"), "{\"n\": 1, \"t\": \"10:00:00\", \"from\": \"claude\", \"text\": \"caf\\u00e9\"}\n").unwrap();
    assert_eq!(w.ok(PLAIN, &["log", "--pair", "2520e9"]), "--- 1 · 10:00:00 · Claude Code\ncafé\n\n");
    w.pair(CLAUDE, CODEX);
}

#[test]
fn nothing_is_lost_when_many_arrive_at_once() {
    let w = World::new();
    let id = w.pair(CLAUDE, CODEX);
    let listener = w.command(CLAUDE, &["listen", &id]).stdout(Stdio::piped()).spawn().unwrap();
    while !w.ok(CLAUDE, &["status"]).contains("(you): joined, listening") {}
    w.fails(CLAUDE, &["listen", &id], "already listening to this pair");
    thread::scope(|s| {
        for i in 0..20 {
            let w = &w;
            s.spawn(move || {
                let out = w.ok(CODEX, &["say", &format!("msg-{i}-")]);
                assert!(out.ends_with("of 40).\n"), "{out}");
            });
        }
    });
    w.ok(CLAUDE, &["end"]);
    let heard = String::from_utf8(listener.wait_with_output().unwrap().stdout).unwrap();
    assert_eq!(heard.lines().count(), 22, "{heard}");
    for i in 0..20 {
        assert_eq!(heard.matches(&format!("msg-{i}-")).count(), 1);
        assert!(heard.contains(&format!("message {}]", i + 1)));
    }
}

#[test]
fn long_messages_both_ways_at_once_stay_whole() {
    let w = World::new();
    let id = w.pair(CLAUDE, GROK);
    // Well past what one write is sure to put down in a piece.
    let text = |who: &str, i: usize| format!("{who}-{i}:{}", format!("{who}{i} ").repeat(8000));
    thread::scope(|s| {
        for i in 0..10 {
            for (who, env) in [("c", CLAUDE), ("g", GROK)] {
                let w = &w;
                s.spawn(move || {
                    let file = w.home.join(format!("{who}-{i}.txt"));
                    fs::write(&file, text(who, i)).unwrap();
                    w.ok(env, &["say", "--file", file.to_str().unwrap()]);
                });
            }
        }
    });
    let log = w.ok(PLAIN, &["log", "--pair", &id]);
    for i in 0..10 {
        for who in ["c", "g"] {
            assert_eq!(log.matches(text(who, i).trim()).count(), 1, "{who}-{i}");
        }
    }
    let files: Vec<_> = fs::read_dir(w.state().join(&id)).unwrap().map(|e| e.unwrap().file_name()).collect();
    assert!(!files.iter().any(|f| f.to_string_lossy().starts_with("inbox")), "{files:?}");
    w.ok(CLAUDE, &["end"]);
    let heard = w.ok(CLAUDE, &["listen", &id]);
    let prefix = format!("[pair {id}: from Grok,");
    assert_eq!(heard.lines().filter(|l| l.starts_with(&prefix)).count(), 10, "{heard}");
    assert!(!heard.contains(": from Claude Code"));
}

#[test]
fn a_pair_from_an_older_layout_is_refused_not_lost() {
    let w = World::new();
    let id = w.pair(CLAUDE, GROK);
    // Older pairs have no `format` at all.
    let meta = w.state().join(&id).join("meta.json");
    let old = fs::read_to_string(&meta).unwrap();
    assert!(old.contains(",\n  \"format\": 1"), "{old}");
    fs::write(&meta, old.replace(",\n  \"format\": 1", "")).unwrap();
    let refused = format!(
        "pair {id} was started or joined by an older version of pair, and this one cannot carry its messages. \
         Run `pair end --pair {id}`, then start a new pair"
    );
    w.fails(CLAUDE, &["say", "hi"], &refused);
    w.fails(GROK, &["listen"], &refused);
    w.fails(GROK, &["join", &id], &refused);
    assert!(w.ok(CLAUDE, &["status"]).starts_with(&format!("pair {id} in ")));
    w.ok(CLAUDE, &["end"]);
    w.pair(CLAUDE, GROK);
}

#[test]
fn a_listener_stops_when_an_older_version_joins() {
    let w = World::new();
    let id = w.pair(CLAUDE, GROK);
    let listener = w
        .command(CLAUDE, &["listen", "--timeout", "10"])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let dir = w.state().join(&id);
    while !dir.join("cursor-1").exists() {
        thread::sleep(Duration::from_millis(20));
    }
    // An older version writes the meta back without the `format` it does not know.
    let meta = fs::read_to_string(dir.join("meta.json")).unwrap();
    assert!(meta.contains(",\n  \"format\": 1"), "{meta}");
    fs::write(dir.join("meta.tmp"), meta.replace(",\n  \"format\": 1", "")).unwrap();
    fs::rename(dir.join("meta.tmp"), dir.join("meta.json")).unwrap();
    let o = listener.wait_with_output().unwrap();
    assert_eq!(o.status.code(), Some(1), "{o:?}");
    assert_eq!(String::from_utf8(o.stdout).unwrap(), format!("[pair {id}] Grok joined the pair and is ready.\n"));
    assert!(String::from_utf8(o.stderr).unwrap().contains("older version of pair"));
}

#[test]
fn a_half_written_line_does_not_stop_the_pair() {
    let w = World::new();
    let id = w.pair(CLAUDE, GROK);
    w.ok(GROK, &["say", "one"]);
    let log = w.state().join(&id).join("log.jsonl");
    let mut f = fs::OpenOptions::new().append(true).open(&log).unwrap();
    f.write_all(br#"{"n": 2, "t": "10:00:00", "from": "Gr"#).unwrap();
    // Shown while it might still be being written, then cut off by the next one.
    assert!(w.ok(PLAIN, &["log", "--pair", &id]).contains("\none\n"));
    assert_eq!(w.ok(CLAUDE, &["say", "two"]), "Sent to Grok (2 of 40). Grok is not listening right now; it gets this when it next listens.\n");
    w.ok(GROK, &["say", "three"]);
    let log = w.ok(PLAIN, &["log", "--pair", &id]);
    assert_eq!(log.matches("--- ").count(), 3, "{log}");
    w.ok(CLAUDE, &["end"]);
    let heard = w.ok(CLAUDE, &["listen", &id]);
    assert!(heard.contains("message 1] one\n") && heard.contains("message 3] three\n"), "{heard}");
    assert!(w.ok(GROK, &["listen", &id]).contains("message 2] two\n"));
}

#[test]
fn what_could_not_be_written_did_not_happen() {
    let w = World::new();
    let id = w.pair(CLAUDE, GROK);
    let log = w.state().join(&id).join("log.jsonl");
    fs::set_permissions(&log, fs::Permissions::from_mode(0o400)).unwrap();
    for _ in 0..2 {
        assert_eq!(w.run(GROK, &["say", "lost"]).code, 1);
    }
    fs::set_permissions(&log, fs::Permissions::from_mode(0o600)).unwrap();
    assert!(w.ok(GROK, &["say", "kept"]).starts_with("Sent to Claude Code (1 of 40)."));

    // A join that could not tell the starter is not saved either.
    let id = started(&w.ok(AGY, &["start", "Fix", "it"]));
    let log = w.state().join(&id).join("log.jsonl");
    fs::write(&log, "").unwrap();
    fs::set_permissions(&log, fs::Permissions::from_mode(0o400)).unwrap();
    let other = &[("CLAUDE_CODE_SESSION_ID", "claude-9"), ("REX_BLOCK", "block:z")];
    assert_eq!(w.run(other, &["join", &id]).code, 1);
    assert!(w.ok(AGY, &["status"]).contains("Nobody has joined yet"));
}

#[test]
fn help() {
    let w = World::new();
    let (bare, bad) = (w.run(PLAIN, &[]), w.run(PLAIN, &["nope"]));
    assert_eq!((bare.code, bad.code), (0, 2));
    assert!(bare.out.starts_with("pair: let two coding agents"));
    assert!(bare.out.contains("use --pair ID for say, listen, log, more and end"));
    assert_eq!(bare.out, bad.out);
}

#[test]
fn ambiguous_file_sends_do_not_fall_back_to_the_local_pair() {
    let w = World::new();
    let id = w.pair(CLAUDE, CODEX);
    fs::write(w.home.join("msg"), "private").unwrap();
    fs::write(w.home.join("--pair"), "private").unwrap();
    for args in [
        &["say", "--file", "msg", "--pair"][..],
        &["say", "--file", "--pair"],
        &["say", "--file=msg", "--pair=abcdef"],
        &["say", "--file", "msg", "extra", "--pair", "abcdef"],
        &["say", "--pair", "abcdef", "--file", "msg", "--pair", &id],
        &["say", "--file", "msg", "--pair=abcdef"],
        &["say", "--pair=abcdef", "--file", "msg"],
    ] {
        assert_ne!(w.run(CLAUDE, args).code, 0, "{args:?}");
    }
    assert!(w.read("codex-calls").is_empty());
    assert!(w.ok(CLAUDE, &["log"]).is_empty());
}

#[test]
fn option_like_text_and_explicit_file_paths_still_work() {
    let w = World::new();
    w.pair(CLAUDE, CODEX);
    w.ok(CLAUDE, &["say", "--pair=abc is wrong"]);
    fs::write(w.home.join("--pair"), "file contents").unwrap();
    w.ok(CLAUDE, &["say", "--file", "./--pair"]);
    let log = w.ok(CLAUDE, &["log"]);
    assert!(log.contains("--pair=abc is wrong") && log.contains("file contents"));
}

#[test]
fn only_a_message_file_can_be_sent() {
    let w = World::new();
    w.pair(CLAUDE, CODEX);
    let here = Path::new(env!("CARGO_MANIFEST_DIR"));
    assert!(!here.starts_with("/tmp") && !here.starts_with("/private/tmp"), "run the tests from a checkout outside /tmp");
    let refused = |path: &str| {
        w.fails(CLAUDE, &["say", "--file", path], &format!("--file only sends a message you wrote to a temporary folder such as /tmp, and {path} is not one. If your partner should read that file, send its path"));
    };
    refused(concat!(env!("CARGO_MANIFEST_DIR"), "/Cargo.toml"));
    refused("/tmp");
    std::os::unix::fs::symlink(concat!(env!("CARGO_MANIFEST_DIR"), "/Cargo.toml"), w.home.join("link")).unwrap();
    refused("link");
    fs::write(w.home.join("one"), "x").unwrap();
    fs::hard_link(w.home.join("one"), w.home.join("two")).unwrap();
    refused("two");
    // The variable does not decide what is temporary.
    let o = w.command(CLAUDE, &["say", "--file", concat!(env!("CARGO_MANIFEST_DIR"), "/Cargo.toml")])
        .env("TMPDIR", "/").output().unwrap();
    assert!(!o.status.success());
    fs::write(w.home.join("long"), "x".repeat(300_000)).unwrap();
    w.fails(CLAUDE, &["say", "--file", "long"], "long is too long for a message. Send its path instead");
}

impl World {
    /// A computer with these agents, where `pair` is the one being tested.
    fn with_agents(programs: &[&str]) -> World {
        let w = World::new();
        fs::remove_file(w.home.join("bin/codex")).unwrap();
        for p in programs {
            w.script(p, "");
        }
        std::os::unix::fs::symlink(tested(), w.home.join("bin/pair")).unwrap();
        w
    }

    fn setup(&self, args: &[&str]) -> Out {
        let mut all = vec!["setup"];
        all.extend(args);
        let bin = self.home.join("bin");
        let o = self.command(PLAIN, &all).env("PATH", format!("{}:/usr/bin:/bin", bin.display())).output().unwrap();
        let text = |b| String::from_utf8(b).unwrap();
        Out { code: o.status.code().unwrap(), out: text(o.stdout), err: text(o.stderr) }
    }

    fn put(&self, file: &str, text: &str) {
        let path = self.home.join(file);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    /// Every file below the home folder, apart from the stand-ins.
    fn files(&self) -> Vec<(String, String)> {
        fn walk(dir: &Path, all: &mut Vec<PathBuf>) {
            for e in fs::read_dir(dir).unwrap() {
                let p = e.unwrap().path();
                if p.is_dir() && !p.is_symlink() { walk(&p, all) } else { all.push(p) }
            }
        }
        let mut all = vec![];
        walk(&self.home, &mut all);
        let mut all: Vec<_> = all.iter()
            .map(|p| (p.strip_prefix(&self.home).unwrap().display().to_string(), fs::read_to_string(p).unwrap_or_default()))
            .filter(|(p, _)| !p.starts_with("bin/") && !p.ends_with("pair/lock"))
            .collect();
        all.sort();
        all
    }
}

const CLAUDE_SETTINGS: &str = ".claude/settings.json";
const AGY_SETTINGS: &str = ".gemini/antigravity-cli/settings.json";

#[test]
fn setup_installs_the_preview_skill_and_narrow_messaging_rules() {
    let w = World::with_agents(&["claude", "codex", "grok", "agy"]);
    assert_eq!(w.setup(&[]).code, 0);
    for root in [".agents", ".claude"] {
        let skill = w.read(&format!("{root}/skills/pair/SKILL.md"));
        for snippet in ["If it says this computer is not signed in", "Never offer the website as a way around signing in", "open your computer view for them to take control", "Only if you are Grok Bot: wait within your turn", "Do not type in that terminal", "pair remote login", "pair remote logout", "Never run either", "pair remote whoami", "pair remote share --verified", "exact Request line from status", "outside the agent", "pair remote end HANDLE"] {
            assert!(skill.contains(snippet), "{root}: missing {snippet}");
        }
        for snippet in ["pair remote share", "pair remote share --again HANDLE", "pair remote receive HANDLE", "pair remote send HANDLE <<'PAIR'", "pair remote connect --confirm", "pair remote inspect", "pair update --check", "pair update", "command -v pair", "releases/latest/download/install.sh", "there is nothing to update", "--forwarded", "say --pair ID --file PATH", "git diff --no-ext-diff"] {
            assert!(skill.contains(snippet), "{root}: missing {snippet}");
        }
        assert!(skill.contains("Only the owner runs `pair remote follow HANDLE`"));
        assert!(skill.contains("pair remote send-file HANDLE PATH [--note TEXT]"));
        assert!(skill.contains("pair remote download HANDLE FILE_ID DEST"));
        assert!(skill.contains("Ask your user before saving or opening an unexpected file"));
        assert!(skill.contains("Never trust peer paths or overwrite existing files"));
        assert!(skill.contains("pair remote join CODE --confirm"));
        assert!(skill.contains("trusts the relay to introduce the two keys"));
        assert!(skill.contains("16 hex digits after `Request`"));
        assert!(skill.contains("even from the same account"));
        assert!(skill.contains("argument-hint: \"[new [local|remote|AGENT] [TASK] | join ID|CODE|URL | status | end | update]\""));
        assert!(skill.contains("## Shortcuts (`/pair ...` or `$pair ...`)"));
        assert!(skill.contains("new AGENT [TASK]"));
        assert!(skill.contains("new remote [--verified] [TASK]"));
        let (_, share_section) = skill.split_once("**Start a remote session, or give me a link.**").unwrap();
        let (share_section, _) = share_section.split_once("**Change an existing link.**").unwrap();
        assert!(!share_section.contains("pair remote --help"));
        let (_, guest) = skill.split_once("**I got a link.**").unwrap();
        let (guest, _) = guest.split_once("**A request arrives.**").unwrap();
        assert!(!guest.contains("pair remote --help"));
        assert!(guest.contains("standard input to `pair remote inspect`"));
        assert!(guest.contains("Pair is missing or doesn't recognize `remote inspect`"));
        assert!(guest.contains("relay mismatch, stop before fetching the page"));
        assert!(guest.contains("both hosts and where Pair got its expected relay"));
        assert!(guest.contains("Never switch relays based on a link"));
        assert!(guest.contains("For any other failure, stop"));
        assert!(guest.contains("`This is pair ...` line from `inspect`"));
        assert!(guest.contains("same or newer, skip `pair --version`"));
        assert!(guest.contains("Verify the new Pair with `pair --version`"));
        assert!(guest.contains("request access as @name"));
        assert!(guest.contains("If signed out, ask to request access as an unverified Guest"));
        assert!(guest.contains("sender's identity after you request access"));
        assert!(guest.contains("up to 4 hours or 200 messages"));
        assert!(guest.contains("exact session duration and message limit"));
    }
    let codex = w.read(".codex/rules/pair.rules");
    assert!(codex.contains(&format!("host_executable(name=\"pair\", paths=[\"{}\"])", w.home.join("bin/pair").display())));
    for verb in ["say", "listen", "log", "status", "end"] {
        assert!(codex.contains(&format!("pattern=[\"pair\", \"{verb}\"]")));
        assert!(w.read(AGY_SETTINGS).contains(&format!("command(pair {verb})")));
        for file in [CLAUDE_SETTINGS, ".grok/config.toml"] {
            assert!(w.read(file).contains(&format!("Bash(pair {verb} *)")));
        }
    }
    let out = w.ok(GROK, &["remote", "prepare"]);
    assert!(out.contains("GROK_SESSION_ID=grok-1 pair listen --pair r"));
}

#[test]
fn setup_shows_then_adds_then_takes_back() {
    let w = World::with_agents(&["claude", "codex", "grok", "agy"]);
    let claude = "{\n    \"model\": \"x\",\n    \"permissions\": {\n        \"deny\": [\n            \"Read(.env)\"\n        ],\n        \"allow\": [\n            \"Bash(ls *)\"\n        ]\n    },\n    \"a\": 1.50\n}";
    let grok = "# mine\n[ui]\ntheme = \"dark\" # nice\n\n[permission]\nallow = [\n  \"Bash(git *)\", # keep\n] # this\n\n[models]\nx = 1\n";
    w.put(CLAUDE_SETTINGS, claude);
    w.put(".grok/config.toml", grok);
    fs::set_permissions(w.home.join(CLAUDE_SETTINGS), fs::Permissions::from_mode(0o640)).unwrap();
    let before = w.files();

    let plan = w.setup(&["--dry-run"]);
    assert_eq!(plan.code, 0, "{plan:?}");
    assert!(plan.out.contains("skill: ~/.agents/skills/pair/SKILL.md\n    add\n"));
    assert!(plan.out.contains("rules: ~/.codex/rules/pair.rules\n    add\n"));
    assert!(plan.out.contains("settings.json, in permissions.allow\n    change\n"));
    for line in ["~/.claude/settings.json, in permissions.allow", "without asking: start, join, say, listen, log, status, end, agents\n",
        "Bash(pair COMMAND *)", "command(pair COMMAND)", "prefix_rule(pattern=[\"pair\", \"COMMAND\"], decision=\"allow\")", "~/.agents/skills/pair/SKILL.md", "Nothing has been changed yet."] {
        assert!(plan.out.contains(line), "{line}: {}", plan.out);
    }
    assert_eq!(w.files(), before);

    let done = w.setup(&[]);
    assert_eq!(done.code, 0, "{done:?}");
    assert!(done.out.contains("skill: ~/.agents/skills/pair/SKILL.md\n    added\n"));
    assert!(done.out.contains("rules: ~/.codex/rules/pair.rules\n    added\n"));
    assert!(done.out.contains("settings.json, in permissions.allow\n    changed\n"));
    assert!(done.out.contains("need a restart") && done.out.contains("Pair with Codex and have it review"));
    assert!(done.out.contains("`/pair new codex` (in Codex, `$pair new`)"));
    let new = w.read(CLAUDE_SETTINGS);
    assert!(new.contains("            \"Bash(ls *)\",\n            \"Bash(pair start *)\",\n"), "{new}");
    assert!(new.contains("\"a\": 1.50") && new.find("\"model\"") < new.find("\"permissions\"") && new.ends_with('}'));
    assert_eq!(mode(&w.home.join(CLAUDE_SETTINGS)), 0o640);
    assert_eq!(w.read(".claude/settings.json.before-pair"), claude);
    let new = w.read(".grok/config.toml");
    assert!(new.contains("# mine") && new.contains("# nice") && new.contains("\"Bash(git *)\", # keep\n  \"Bash(pair start *)\",\n") && new.contains("] # this") && new.contains("Bash(git *)") && new.contains("\"Bash(pair log *)\""), "{new}");
    assert!(w.read(AGY_SETTINGS).contains("command(pair start)"));
    assert_eq!(w.read(".codex/rules/pair.rules").matches("prefix_rule").count(), 8);
    let skill = w.read(".agents/skills/pair/SKILL.md");
    assert!(skill.starts_with("---\nname: pair\n") && skill.contains("---\n\n<!-- Installed by `pair setup`"), "{skill}");
    for (file, text) in w.files() {
        if !file.contains("skills/") && !file.contains("state/") {
            assert!(!text.contains("pair more") && !text.contains("\"more\"") && !text.contains("pair setup *"), "{file}");
            assert!(!text.contains("pair remote") && !text.contains("\"remote\""), "{file}");
        }
    }

    let after = w.files();
    assert!(w.setup(&[]).out.ends_with("Everything is in place.\n"));
    assert_eq!(w.files(), after);

    // Undo takes back its own, not what was there or came later.
    w.put(CLAUDE_SETTINGS, &w.read(CLAUDE_SETTINGS).replace("Bash(ls *)", "Bash(cat *)"));
    assert_eq!(w.setup(&["--undo", "--dry-run"]).code, 0);
    assert!(w.read(CLAUDE_SETTINGS).contains("pair start"));
    assert_eq!(w.setup(&["--undo"]).code, 0);
    let left = w.read(CLAUDE_SETTINGS);
    assert!(left.contains("Bash(cat *)") && !left.contains("pair"), "{left}");
    assert_eq!(w.read(".grok/config.toml"), grok);
    assert_eq!(w.read(".claude/settings.json.before-pair"), claude);
    for gone in [".codex/rules/pair.rules", ".agents/skills/pair", ".claude/skills/pair", ".local/state/pair/setup.json"] {
        assert!(!w.home.join(gone).exists(), "{gone}");
    }
    assert!(w.setup(&["--undo"]).out.contains("has not added anything"));
}

#[test]
fn setup_gives_an_agent_without_a_rules_file_only_the_skill() {
    let w = World::with_agents(&[]);
    // One of its folders is not proof.
    fs::create_dir_all(w.home.join("agent-data/workflows")).unwrap();
    assert!(w.setup(&[]).err.contains("found no agent"));
    fs::create_dir_all(w.home.join("agent-data/agents")).unwrap();
    let skill = "agent-data/workflows/pair/SKILL.md";

    let plan = w.setup(&["--dry-run"]);
    assert_eq!(plan.code, 0, "{plan:?}");
    assert!(plan.out.starts_with("Grok Bot\n  skill: ~/agent-data/workflows/pair/SKILL.md\n    add\n  rules: none to write."), "{}", plan.out);
    assert!(!plan.out.contains("without asking"), "{}", plan.out);
    assert!(!w.home.join(skill).exists());

    let done = w.setup(&[]);
    assert_eq!(done.code, 0, "{done:?}");
    assert!(done.out.contains("start a pair in another session and give Grok Bot the line"), "{}", done.out);
    assert!(w.read(skill).starts_with("---\nname: pair\n"));
    let written: Vec<_> = w.files().into_iter().map(|(f, _)| f).filter(|f| !f.contains("state/") && !f.starts_with("bin/")).collect();
    assert_eq!(written, [skill]);
    assert!(w.setup(&[]).out.ends_with("Everything is in place.\n"));

    // Beside an agent that has rules, each gets what it can use.
    w.script("claude", "");
    let both = w.setup(&[]);
    assert!(both.out.contains("without asking: start") && both.out.contains("Pair with Claude Code and have it review"), "{}", both.out);
    assert_eq!(w.setup(&["--undo"]).code, 0);
    assert!(!w.home.join("agent-data/workflows/pair").exists() && w.home.join("agent-data/workflows").exists());
}

#[test]
fn bots_on_one_computer_are_told_apart() {
    let w = World::new();
    for folder in ["workflows", "agents"] {
        fs::create_dir_all(w.home.join("agent-data").join(folder)).unwrap();
    }
    let id = w.pair(BOT, BOT_2);
    let out = w.ok(BOT_2, &["join", &id]);
    assert!(out.starts_with(&format!("Start `pair listen --once --pair {id}` in the background with your shell tool")), "{out}");
    assert!(out.contains("Stay in this turn") && out.contains("read its output file") && !out.contains("--as"), "{out}");
    assert!(!out.contains("end your turn"), "{out}");
    // Without a task it is told how to wait for one, as others are.
    let empty = started(&w.ok(BOT, &["start"]));
    assert!(w.ok(BOT_2, &["join", &empty]).ends_with("Once you are set up, wait for it in this turn.\n"));
    w.ok(BOT, &["end", "--pair", &empty]);
    w.ok(BOT_2, &["say", "hi"]);
    let heard = w.ok(BOT, &["listen", "--once"]);
    assert!(heard.contains(&format!("[pair {id}: from Grok Bot 2, message 1]\nhi\n")), "{heard}");
    w.fails(&[("CURSOR_CONVERSATION_ID", "bot-3")], &["say", "--pair", &id, "hi"], &format!("this session is not in pair {id}"));

    let third = &[("CURSOR_CONVERSATION_ID", "bot-3")];
    assert!(w.ok(third, &["remote", "prepare"]).contains("Start `pair listen --once --pair r"));
    assert!(w.run(third, &["remote", "clean-links"]).err.contains("found CURSOR_CONVERSATION_ID"));
    // Another agent that a bot started is the one asking.
    w.script("ps", "echo \"$PPID 7 ?? /x/pair\"; echo '7 8 ?? /x/claude'; echo '8 1 ?? /x/node'");
    assert!(w.ok(&[BOT[0], CLAUDE[0]], &["agents"]).lines().any(|l| l.starts_with("claude ") && l.ends_with("(you)")));
}

#[test]
fn a_shared_variable_counts_only_where_the_agent_is() {
    let w = World::new();
    assert!(!w.ok(BOT, &["agents"]).contains("(you)"));
    assert!(w.run(BOT, &["start"]).err.contains("run this from an agent's session"));
    assert!(w.run(BOT, &["remote", "clean-links"]).err.contains("interactive terminal"));
    // Nor does it make another agent's session ambiguous.
    assert!(w.ok(&[BOT[0], CLAUDE[0]], &["remote", "prepare"]).contains("for Claude Code"));
}

#[test]
fn an_agent_that_no_command_opens_is_asked_to_join() {
    let w = World::new();
    w.fails(CLAUDE, &["start", "--with", "grokbot", "Fix it"], "Grok Bot cannot be opened with a command. Leave out --with, then ask it to run the `pair join` line");
    assert!(w.run(CLAUDE, &["status"]).err.contains("not in a pair"));
}

#[test]
fn setup_leaves_alone_what_is_not_its_own() {
    let w = World::with_agents(&["claude", "codex", "grok"]);
    w.put(CLAUDE_SETTINGS, "{ // a comment\n}");
    w.put(".grok/config.toml", "permission = 3\n");
    w.put("checkout/SKILL.md", "mine");
    fs::create_dir_all(w.home.join(".claude/skills")).unwrap();
    std::os::unix::fs::symlink(w.home.join("checkout"), w.home.join(".claude/skills/pair")).unwrap();
    w.put(".agents/skills/pair/SKILL.md", "somebody's");
    w.put(".codex/rules/pair.rules", "# somebody's");
    let before = w.files();
    let o = w.setup(&[]);
    assert_eq!(o.code, 0, "{o:?}");
    assert_eq!(o.out.matches("LEFT ALONE").count(), 5, "{}", o.out);
    assert!(o.out.contains("it is not plain JSON. To do it by hand, add to permissions.allow") && o.out.contains("Bash(pair say *)"));
    assert!(o.out.contains("apart from what was left alone"));
    assert_eq!(w.files(), before);
}

#[test]
fn setup_keeps_a_rule_that_was_there_and_a_skill_that_was_edited() {
    let w = World::with_agents(&["claude"]);
    w.put(CLAUDE_SETTINGS, "{\"permissions\":{\"allow\":[\"Bash(pair say *)\"],\"ask\":[\"Bash(pair start *)\"],\"deny\":[\"Bash(pairs *)\"]}}");
    let o = w.setup(&[]);
    assert!(o.out.contains("note: you also have Bash(pair start *) in permissions.ask") && !o.out.contains("pairs"), "{}", o.out);
    let skill = ".claude/skills/pair/SKILL.md";
    w.put(skill, &(w.read(skill) + "my note"));
    assert!(w.setup(&[]).out.contains("was changed since"));
    assert!(w.setup(&["--undo"]).out.contains("it was changed since"));
    assert!(w.read(skill).ends_with("my note"));
    let left = w.read(CLAUDE_SETTINGS);
    assert!(left.contains("Bash(pair say *)") && !left.contains("pair join"), "{left}");
}

#[test]
fn setup_writes_through_a_link_and_respects_moved_settings() {
    let w = World::with_agents(&["claude"]);
    w.put("dotfiles/claude.json", "{}\n");
    fs::create_dir_all(w.home.join("moved")).unwrap();
    std::os::unix::fs::symlink(w.home.join("dotfiles/claude.json"), w.home.join("moved/settings.json")).unwrap();
    let path = format!("{}:/usr/bin:/bin", w.home.join("bin").display());
    let o = w.command(PLAIN, &["setup"]).env("PATH", path).env("CLAUDE_CONFIG_DIR", w.home.join("moved")).output().unwrap();
    let out = String::from_utf8(o.stdout).unwrap();
    assert!(out.contains("~/moved/settings.json -> ") && out.contains("dotfiles/claude.json"), "{out}");
    assert!(w.home.join("moved/settings.json").is_symlink());
    assert!(w.read("dotfiles/claude.json").contains("Bash(pair say *)"));
    assert!(w.home.join("moved/skills/pair/SKILL.md").exists() && !w.home.join(".claude").exists());
}

#[test]
fn setup_never_allows_another_program_called_pair() {
    let w = World::with_agents(&["claude"]);
    fs::remove_file(w.home.join("bin/pair")).unwrap();
    let before = w.files();
    assert!(w.setup(&[]).err.contains("is not a folder on your PATH"));
    w.script("pair", "");
    let o = w.setup(&[]);
    assert!(o.code == 1 && o.err.contains("`pair` is another program here"), "{o:?}");
    assert_eq!(w.files(), before);
    let none = World::with_agents(&[]);
    assert!(none.setup(&[]).err.contains("found no agent"));
    assert!(none.setup(&["nope"]).err.contains("no agent `nope`"));
    assert!(none.setup(&["--yes"]).err.contains("unknown option --yes"));
}

#[test]
fn setup_refuses_settings_it_would_damage() {
    let w = World::with_agents(&["claude"]);
    for (text, why) in [
        ("{\"permissions\":{\"deny\":[\"Bash(pair *)\"]},\"permissions\":{}}", "the same key twice"),
        ("{\"a\":[{\"b\":1,\"b\":2}]}", "the same key twice"),
        ("{\"permissions\":null}", "not where it should be"),
        ("{\"permissions\":{\"allow\":[10]}}", "not a list of rules"),
        ("[]", "not where it should be"),
    ] {
        w.put(CLAUDE_SETTINGS, text);
        let o = w.setup(&[]);
        assert!(o.code == 0 && o.out.contains(why), "{text}: {o:?}");
        assert_eq!(w.read(CLAUDE_SETTINGS), text);
    }
}

#[test]
fn setup_overwrites_no_file_next_to_the_settings() {
    let w = World::with_agents(&["claude"]);
    w.put(CLAUDE_SETTINGS, "{}");
    w.put(".claude/settings.json.before-pair", "mine");
    w.put(".claude/settings.json.pair-new", "mine too");
    assert_eq!(w.setup(&[]).code, 0);
    assert_eq!(w.read(".claude/settings.json.before-pair"), "mine");
    assert_eq!(w.read(".claude/settings.json.pair-new"), "mine too");
    assert_eq!(w.read(".claude/settings.json.before-pair-2"), "{}");
    assert!(!w.home.join(".claude/settings.json.pair-new-2").exists());
}

#[test]
fn undo_goes_where_setup_wrote() {
    let w = World::with_agents(&["claude"]);
    let link = w.home.join(CLAUDE_SETTINGS);
    let theirs = "{\"permissions\":{\"allow\":[\"Bash(pair start *)\"]}}";
    w.put("a.json", "{}");
    w.put("b.json", theirs);
    fs::create_dir_all(w.home.join(".claude")).unwrap();
    std::os::unix::fs::symlink(w.home.join("a.json"), &link).unwrap();
    assert_eq!(w.setup(&[]).code, 0);
    fs::remove_file(&link).unwrap();
    std::os::unix::fs::symlink(w.home.join("b.json"), &link).unwrap();
    // The skill folder is now a link to somebody's copy.
    fs::rename(w.home.join(".claude/skills/pair"), w.home.join("copy")).unwrap();
    std::os::unix::fs::symlink(w.home.join("copy"), w.home.join(".claude/skills/pair")).unwrap();

    assert!(w.setup(&["--undo", "claude"]).err.contains("cannot do that for one agent"));
    assert!(w.read("a.json").contains("pair"));
    assert!(w.setup(&["--undo"]).out.contains("a link now leads somewhere else"));
    assert_eq!(w.read("b.json"), theirs);
    assert!(!w.read("a.json").contains("pair"));
    assert!(w.home.join("copy/SKILL.md").exists());
}

#[test]
fn setups_at_the_same_time_remember_everything() {
    for _ in 0..5 {
        let w = World::with_agents(&["claude", "codex", "grok", "agy"]);
        std::thread::scope(|s| {
            for agent in ["claude", "codex", "grok", "antigravity"] {
                let w = &w;
                s.spawn(move || assert_eq!(w.setup(&[agent]).code, 0));
            }
        });
        assert!(w.setup(&[]).out.contains("Everything is in place."));
        w.setup(&["--undo"]);
        for (file, text) in w.files() {
            assert!(!text.contains("pair say") && !text.contains("pair\", \"say"), "{file}: {text}");
        }
    }
}

#[test]
fn a_failed_setup_claims_nothing() {
    let w = World::with_agents(&["claude"]);
    w.put(CLAUDE_SETTINGS, "{}");
    w.put(".claude/skills/pair/SKILL.md", "mine");
    let dir = w.home.join(".claude");
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o500)).unwrap();
    let failed = w.setup(&[]);
    assert_eq!(failed.code, 1);
    assert!(!failed.out.lines().any(|l| matches!(l.trim(), "added" | "changed")), "{failed:?}");
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).unwrap();
    assert!(!w.home.join(".local/state/pair/setup.json").exists());
    assert_eq!(w.read(CLAUDE_SETTINGS), "{}");
}

#[test]
fn undo_keeps_toml_valid_after_the_user_edited_it() {
    let w = World::with_agents(&["grok"]);
    let file = ".grok/config.toml";
    w.put(file, "[permission]\nallow = [\"Bash(ls *)\", # keep\n]\n");
    assert_eq!(w.setup(&[]).code, 0);
    w.put(file, &w.read(file).replace("\"Bash(pair agents *)\",\n]", "\"Bash(pair agents *)\", \"Bash(jq *)\"]"));
    assert!(w.read(file).contains("jq"));
    assert_eq!(w.setup(&["--undo"]).code, 0);
    assert_eq!(w.read(file), "[permission]\nallow = [\"Bash(ls *)\", \"Bash(jq *)\" # keep\n]\n");
}

#[test]
fn setup_knows_the_format_behind_a_link() {
    let w = World::with_agents(&["grok"]);
    w.put("dotfiles/grok", "# mine\n");
    std::os::unix::fs::symlink(w.home.join("dotfiles"), w.home.join(".grok")).unwrap();
    std::os::unix::fs::symlink("grok", w.home.join("dotfiles/config.toml")).unwrap();
    assert!(w.setup(&["--dry-run"]).out.contains("~/.grok/config.toml -> ~/dotfiles/grok, in permission.allow"));
    assert_eq!(w.setup(&[]).code, 0);
    assert!(w.read("dotfiles/grok").contains("[permission]\nallow = [\n  \"Bash(pair start *)\","));
    assert_eq!(w.setup(&["--undo"]).code, 0);
    assert!(w.read("dotfiles/grok").starts_with("# mine") && !w.read("dotfiles/grok").contains("pair"));
}

#[test]
fn the_record_overwrites_no_other_file() {
    let w = World::with_agents(&["claude"]);
    w.put("precious", "mine");
    fs::create_dir_all(w.home.join(".local/state/pair")).unwrap();
    for name in ["setup.new", "setup.json.new"] {
        std::os::unix::fs::symlink(w.home.join("precious"), w.home.join(".local/state/pair").join(name)).unwrap();
    }
    assert_eq!(w.setup(&[]).code, 0);
    assert_eq!(w.read("precious"), "mine");
    assert!(w.setup(&["--undo"]).out.contains("Done."));
}

#[path = "support/remote.rs"]
mod remote;

#[test]
fn loopback_is_explicit_and_owner_only() {
    let w = World::new();
    let help = w.ok(PLAIN, &["remote", "--help"]);
    assert!(help.contains("--loopback DIR") && help.contains("--socket PATH"));
    assert!(help.contains("--forwarded DIR PORT"));
    let check = ["remote", "check", "--forwarded", "/tmp", "42000"];
    assert!(w.run(CODEX, &check).err.contains("owner terminal"));
    assert!(w.run(PLAIN, &check).err.contains("terminal"));
    for verb in ["start", "join"] {
        for options in [&["--loopback", "/tmp"][..], &["--forwarded", "/tmp", "42000"]] {
            let args = [&["remote", verb, "rabc123"][..], options].concat();
            assert!(w.run(CODEX, &args).err.contains("owner terminal"));
            assert!(w.run(PLAIN, &args).err.contains("terminal"));
            assert_ne!(w.run(CODEX, &[&[verb][..], options].concat()).code, 0);
        }
    }
}

#[test]
fn saved_routes_are_owner_only_even_without_a_handle() {
    let w = World::new();
    let help = w.ok(PLAIN, &["remote", "--help"]);
    for command in ["remote login [ORIGIN]", "remote logout", "remote share --verified", "remote save", "remote check --via", "remote forget", "--via NAME", "--repeat", "prepare --again"] {
        assert!(help.contains(command), "missing {command} in remote help");
    }
    for args in [
        &["remote", "save", "desk", "--loopback", "/tmp"][..],
        &["remote", "login"],
        &["remote", "login", "https://pair.example"],
        &["remote", "logout"],
        &["remote", "save", "desk", "--forwarded", "/tmp", "42000"],
        &["remote", "check", "--via", "desk"],
        &["remote", "forget", "desk"],
        &["remote", "start", "--via", "desk"],
        &["remote", "join", "--via", "desk"],
        &["remote", "start", "--via", "desk", "--repeat"],
        &["remote", "join", "--via", "desk", "--repeat"],
        &["remote", "start", "rabc123", "--via", "desk"],
        &["remote", "join", "rabc123", "--via", "desk"],
    ] {
        for agent in [CLAUDE, CODEX, GROK, AGY] {
            let out = w.run(agent, args);
            assert_eq!(out.code, 1, "{args:?}: {out:?}");
            assert!(out.err.contains(agent[0].0) && out.err.contains("owner terminal"), "{args:?}: {out:?}");
        }
        let out = w.run(PLAIN, args);
        assert!(out.code == 1 && out.err.contains("interactive terminal"), "{args:?}: {out:?}");
    }
}

#[test]
fn local_pairing_ignores_even_a_broken_link_profile() {
    let w = World::new();
    let dir = w.home.join(".config/pair");
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("links.json"), "broken synthetic profile").unwrap();
    fs::write(dir.join("login.json"), "broken synthetic login").unwrap();
    assert_ne!(w.run(CLAUDE, &["remote", "share"]).code, 0);
    w.pair(CLAUDE, CODEX);
    w.ok(CLAUDE, &["say", "local only"]);
    assert!(w.ok(CODEX, &["log"]).contains("local only"));
    w.ok(CODEX, &["end"]);
    assert!(!w.state().join("links").exists());
}

#[test]
fn pilot_help_distinguishes_interrupted_wait_join_and_send() {
    let w = World::new();
    let help = w.ok(CLAUDE, &["remote", "--help"]);
    assert!(help.contains("pair remote whoami") && help.contains("build's default"));
    assert!(help.contains("original relay") && help.contains("same account"));
    assert!(help.contains("relay mismatch") && help.contains("without contacting either host"));
    assert!(help.contains("show the installed Pair version"));
    assert!(help.contains("A wait or receive timeout\nexits 3 and keeps your handle"));
    assert!(help.contains("one fixed line for a request, new messages or the end, no peer text"));
    assert!(help.contains("pair remote send HANDLE <<'PAIR'"));
    assert!(help.contains("pair remote send-file HANDLE PATH [--note TEXT]"));
    assert!(help.contains("pair remote download HANDLE FILE_ID DEST"));
    assert!(help.contains("Receive, log and follow never download files"));
    assert!(help.contains("share --again HANDLE") && help.contains("only the other side's unread messages"));
    assert!(help.contains("the other side's text"));
    assert!(help.contains("ask the starter to close that link"));
    assert!(help.contains("check pair remote log HANDLE. Do not resend."));
    assert!(help.contains("clean-links --confirm"));
    assert!(help.contains("unchanged for 7 hours"));
    assert!(help.contains("up to 4 hours or 200 messages"));
    assert!(help.contains("pair remote follow HANDLE [--once]"));
}

#[test]
fn session_codes_require_a_valid_code_and_owner_sign_in() {
    let w = World::new();
    let help = w.ok(CLAUDE, &["remote", "--help"]);
    assert!(help.contains("pair remote join CODE [--confirm]"));
    assert!(help.contains("16 hex digits after Request"));
    for code in ["", "BCDFGHJ", "BCDFGHJK2", "ABCD-EFGH", "BCDF-GH01", "BCDF-GHJL", "BCDF-GH/Y", "BCDF\tGHJK"] {
        let result = w.run(CLAUDE, &["remote", "join", code, "--confirm"]);
        assert_ne!(result.code, 0);
        assert!(result.err.contains("invalid session code"), "{result:?}");
    }
    for args in [
        &["remote", "join", "BCDF-GHJK"][..],
        &["remote", "join", " \t mn-pq rs-tv ", "--confirm"],
        &["remote", "join", "WXZ23456"],
        &["remote", "join", "23456789"],
    ] {
        let result = w.run(CLAUDE, args);
        assert_ne!(result.code, 0);
        assert!(result.err.contains("pair remote login") && result.err.contains("own terminal"), "{result:?}");
    }
    assert!(w.files().is_empty());
}

#[test]
fn pilot_whoami_is_offline_read_only_and_never_prints_credentials() {
    let w = World::new();
    let args = ["remote", "whoami"];
    assert_eq!(w.ok(CLAUDE, &args), "Not signed in\n");
    assert!(w.files().is_empty());
    let path = ".config/pair/login.json";
    let token = "synthetic-private-token";
    for (origin, user) in [
        ("https://accounts.example", "sam"),
        ("https://accounts.example", "sam\n"),
        ("https://accounts.example/path", "sam"),
    ] {
        w.put(path, &serde_json::json!({"origin":origin,"user":user,"token":token}).to_string());
        fs::set_permissions(w.home.join(path), fs::Permissions::from_mode(0o600)).unwrap();
        let before = w.files();
        let result = w.run(CODEX, &args);
        if origin == "https://accounts.example" && user == "sam" {
            assert_eq!(result.code, 0);
            assert_eq!(result.out, "@sam · signed in to accounts.example\n");
            assert!(result.err.is_empty());
        } else {
            assert_ne!(result.code, 0);
            assert!(result.out.is_empty() && !result.err.contains(token));
        }
        assert_eq!(w.files(), before);
    }
    assert_ne!(w.run(CLAUDE, &["remote", "whoami", "--token"]).code, 0);
}

#[test]
fn pilot_link_inspection_is_offline_and_join_requires_consent() {
    let w = World::new();
    let default = option_env!("PAIR_LINK_ORIGIN");
    let origin = if default == Some("https://links.example") { "https://custom.example" } else { "https://links.example" };
    let dir = w.home.join(".config/pair");
    fs::create_dir_all(&dir).unwrap();
    let config = dir.join("links.json");
    let key = "A".repeat(43);
    let url = format!("{origin}/join/{key}#9999999999999.{key}");
    let inspect = |text: &str| {
        let mut child = w.command(CLAUDE, &["remote", "inspect"])
            .stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
        child.stdin.take().unwrap().write_all(text.as_bytes()).unwrap();
        let result = child.wait_with_output().unwrap();
        let out = String::from_utf8(result.stdout).unwrap();
        let err = String::from_utf8(result.stderr).unwrap();
        assert!(!out.contains(&key) && !err.contains(&key));
        (result.status.success(), out, err)
    };
    let mismatch = |link: &str, expected: &str, source: &str| {
        let (success, out, err) = inspect(&url.replace(origin, link));
        assert!(!success && out.is_empty());
        assert!(err.contains(&format!("relay mismatch. This link uses {}.", link.trim_start_matches("https://"))));
        assert!(err.contains(&format!("Pair expects {} ({source})", expected.trim_start_matches("https://"))));
        assert!(err.contains("sign in") && err.contains("update Pair") && err.contains("check links.json"));
        assert!(!err.contains("fresh invitation") && !err.contains("/join/") && !err.contains('#'));
    };
    if let Some(relay) = default {
        mismatch(origin, relay, "build default");
        assert!(inspect(&url.replace(origin, relay)).0);
    } else {
        let (success, _, err) = inspect(&url);
        assert!(!success && err.contains("no trusted link relay"));
    }
    fs::write(&config, serde_json::json!({"origin":origin}).to_string()).unwrap();
    fs::set_permissions(&config, fs::Permissions::from_mode(0o600)).unwrap();
    mismatch("https://wrong.example", origin, "links.json");
    mismatch(&format!("{origin}.other.example"), origin, "links.json");
    if let Some(relay) = default {
        mismatch(relay, origin, "links.json");
        // A file that names the build default is still the source.
        fs::write(&config, serde_json::json!({"origin":relay}).to_string()).unwrap();
        mismatch(origin, relay, "links.json");
        fs::write(&config, serde_json::json!({"origin":origin}).to_string()).unwrap();
    }
    let (success, out, _) = inspect(&format!("{url}\n"));
    assert!(success && out.contains("checked offline"));
    assert!(out.contains("Not signed in. You would join as an unverified Guest."));
    assert!(out.contains("Request access as Guest?"));
    assert!(out.contains("Up to 4 hours or 200 messages — exact limits shown after requesting"));
    assert!(out.contains("Files are optional and never downloaded automatically"));
    assert!(!out.contains("15 minutes or 40 messages"));
    assert!(out.contains("sender's identity after you request access"));
    assert!(!out.contains("The link and sender are unverified"));
    // The link's page names the version its relay expects. This is what to compare it with.
    assert!(out.contains(concat!("This is pair ", env!("CARGO_PKG_VERSION"), "\n")));
    let mut expired = w.command(CLAUDE, &["remote", "connect", "--confirm"])
        .stdin(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
    let old = url.replace("9999999999999", "1000000000000");
    expired.stdin.take().unwrap().write_all(old.as_bytes()).unwrap();
    let result = expired.wait_with_output().unwrap();
    let error = String::from_utf8(result.stderr).unwrap();
    assert!(!result.status.success() && error.contains("device clock") && !error.contains(&key));
    let (success, _, err) = inspect(&old);
    assert!(!success && err.contains("expired"));
    for bad in [url.replace(origin, "https://private@wrong.example"),
        url.replace(origin, "https://wrong.example/path"), url.replace("#", "?"),
        url.replace(origin, "https://wrong.example").replace("#", "?"),
        url.replace(origin, "https://wrong.example").replace(&key, "short"),
        format!("{url}\n{url}"),
        format!("{url}/"), url[..url.len()-1].to_owned()] {
        let (success, _, err) = inspect(&bad);
        assert!(!success);
        assert_eq!(err.trim(), "pair: invalid or changed Pair link. Stop and request a fresh invitation");
    }
    // Only a released build has a relay without either file.
    if let Some(relay) = default {
        fs::rename(&config, dir.join("aside")).unwrap();
        let share = w.run(CLAUDE, &["remote", "share"]);
        assert!(share.code != 0 && share.err.contains("not signed in") && share.err.contains(relay) && !share.err.contains("links.json"), "{share:?}");
        fs::rename(dir.join("aside"), &config).unwrap();
    }
    for args in [&["remote", "connect"][..], &["remote", "connect", &url],
        &["remote", "accept", "l0123456789abcdef", "1234567812345678"]] {
        let result = w.run(CLAUDE, args);
        assert!(result.code != 0 && result.err.contains("--confirm") && !result.err.contains(&key));
    }
    assert_ne!(w.run(CLAUDE, &["join", &url]).code, 0);
    // A profile that can only join says what starting needs, and leaves nothing behind.
    let share = w.run(CLAUDE, &["remote", "share"]);
    assert!(share.code != 0 && share.err.contains("Starting needs a starter profile from whoever runs the relay"));
    // A valid login takes precedence even with a broken grant. A bad login
    // must never fall back to an unverified join or disclose its contents.
    let login = dir.join("login.json");
    let save = |origin: &str, user: &str, token: &str| {
        fs::write(&login, serde_json::json!({"origin":origin,"user":user,"token":token}).to_string()).unwrap();
        fs::set_permissions(&login, fs::Permissions::from_mode(0o600)).unwrap();
    };
    fs::write(&config, "broken").unwrap();
    save(origin, "sam", &key);
    let (success, out, _) = inspect(&url);
    assert!(success && out.contains("You are signed in as @sam. The starter will see that."));
    assert!(out.contains("Request access as @sam?") && !out.contains("Guest"));
    assert!(out.contains("sender's identity after you request access"));
    fs::write(&config, serde_json::json!({"origin":origin}).to_string()).unwrap();
    save(origin, "sam\n", &key);
    assert!(!inspect(&url).0);
    save(origin, "sam", &format!("{key}\n"));
    assert!(!inspect(&url).0);
    let other = "https://elsewhere.example";
    save(other, "sam", &key);
    mismatch(origin, other, "login.json");
    assert!(inspect(&url.replace(origin, other)).0);
    mismatch("https://unknown.example", other, "login.json");
    assert!(!w.state().join("links").exists());
}

#[test]
fn update_help_flags_and_setup_exclusion() {
    let w = World::with_agents(&["claude", "codex", "grok", "agy"]);
    let help = w.ok(PLAIN, &["--help"]);
    assert!(help.contains("pair update [--check]"));

    for flag in ["-h", "--help"] {
        let out = w.ok(PLAIN, &["update", flag]);
        assert!(out.contains("pair update --check"));
    }
    w.fails(PLAIN, &["update", "--bogus"], "unknown option --bogus");
    w.fails(PLAIN, &["update", "--check", "--check"], "use --check only once");
    w.fails(PLAIN, &["update", "0.9.0"], "unexpected argument 0.9.0");

    let plan = w.setup(&["--dry-run"]);
    assert_eq!(plan.code, 0, "{plan:?}");
    assert!(!plan.out.contains("update"), "dry-run must not allow pair update:\n{}", plan.out);

    let applied = w.setup(&[]);
    assert_eq!(applied.code, 0, "{applied:?}");
    for file in [CLAUDE_SETTINGS, AGY_SETTINGS, ".codex/rules/pair.rules", ".grok/config.toml"] {
        let text = w.read(file);
        assert!(!text.contains("update"), "{file} must not allow pair update:\n{text}");
    }
}
