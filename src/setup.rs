//! `pair setup`: give each agent the skill, and let it run the everyday commands
//! without asking. It edits other programs' settings, so it only adds, only what
//! it shows first, leaves alone whatever it does not understand or did not write,
//! and records what it added so that `--undo` takes back exactly that.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, OpenOptions, Permissions};
use std::io::{ErrorKind, Write};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

use serde::de::{MapAccess, SeqAccess, Visitor};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::agents::{self, Agent, Setup, fill};
use crate::store::{self, at};
use crate::{Args, Result, env};

/// Leave remote authorization, the budget, setup, update and bare pair to the user.
const VERBS: [&str; 8] = ["start", "join", "say", "listen", "log", "status", "end", "agents"];

const SKILL: &str = include_str!("../skill/pair/SKILL.md");
const MARK: &str = "Installed by `pair setup`";

#[derive(Serialize, Deserialize, Default)]
struct Added {
    /// Files that are all pair's own, and what it wrote in them.
    files: BTreeMap<PathBuf, String>,
    /// Rules added to a settings file.
    rules: BTreeMap<PathBuf, (Spot, Vec<String>)>,
}

/// Where in a settings file the list of allowed commands is.
#[derive(Serialize, Deserialize, Clone)]
struct Spot {
    list: String,
    /// Otherwise JSON. Not told from the real file's name, which a link may hide.
    toml: bool,
}

impl Added {
    fn path() -> Result<PathBuf> {
        Ok(store::root()?.join("setup.json"))
    }

    fn load() -> Result<Added> {
        let path = Added::path()?;
        read(&path)?.map_or(Ok(Added::default()), |text| store::parse(&path, text.as_bytes()))
    }

    /// Write a file that is all pair's own, and remember it.
    fn own(&mut self, file: &Path, old: Option<&str>, new: &str) -> Result {
        let before = self.files.insert(file.into(), new.into());
        self.save()?;
        write(file, old, new, false).inspect_err(|_| {
            match before {
                Some(b) => self.files.insert(file.into(), b),
                None => self.files.remove(file),
            };
            let _ = self.save();
        })
    }

    fn save(&self) -> Result {
        let path = Added::path()?;
        if self.files.is_empty() && self.rules.is_empty() {
            return match fs::remove_file(&path) {
                Err(e) if e.kind() != ErrorKind::NotFound => at(&path, Err(e)),
                _ => Ok(()),
            };
        }
        store::make_root()?;
        let text = serde_json::to_string_pretty(self).map_err(|e| e.to_string())?;
        let tmp = beside(&path, "new", &text, 0o600)?;
        at(&path, fs::rename(&tmp, &path))
    }
}

/// What to do about one file.
enum Step {
    Write { new: String, old: Option<String> },
    Same,
    Leave(String),
}

pub fn run(mut args: Args) -> Result {
    let dry = args.flag("--dry-run");
    let undoing = args.flag("--undo");
    if let Some(bad) = args.rest.iter().find(|a| a.starts_with('-')) {
        return Err(format!("unknown option {bad}"));
    }
    // Two at once would each forget what the other added.
    let _lock = if dry { None } else { Some(store::registry_lock()?) };
    if !undoing {
        return add(dry, &args.rest);
    }
    if !args.rest.is_empty() {
        return Err("--undo takes back everything setup added; it cannot do that for one agent".into());
    }
    undo(dry)
}

fn add(dry: bool, only: &[String]) -> Result {
    let chosen: Vec<Agent> = if only.is_empty() {
        agents::all()?.into_iter().filter(|a| a.setup.is_some() && a.installed()).collect()
    } else {
        only.iter().map(|id| agents::named(id)).collect::<Result<_>>()?
    };
    if chosen.is_empty() {
        return Err("found no agent on this computer that pair knows how to set up. See `pair agents`".into());
    }
    let program = this_is_the_pair_agents_will_run()?;
    let mut added = Added::load()?;
    let (mut changes, mut left, mut restart) = (0, 0, vec![]);
    let mut report = |what: &str, step: &Step, lines: &[String]| {
        let (verb, why) = match step {
            Step::Write { old: None, .. } => (if dry { "add" } else { "added" }, String::new()),
            Step::Write { .. } => (if dry { "change" } else { "changed" }, String::new()),
            Step::Same => ("already done", String::new()),
            Step::Leave(why) => ("LEFT ALONE", format!(": {why}")),
        };
        changes += matches!(step, Step::Write { .. }) as i32;
        left += matches!(step, Step::Leave(_)) as i32;
        out!("  {what}\n    {verb}{why}");
        match step {
            Step::Same => {}
            // The same eight for every agent: one line says it.
            Step::Write { .. } if lines.len() == VERBS.len() => {
                out!("      {}", lines[0].replace(VERBS[0], "COMMAND"));
            }
            _ => lines.iter().for_each(|l| out!("      {l}")),
        }
    };
    let ruled = chosen.iter().any(|a| a.setup.as_ref().is_some_and(|s| s.rules().is_some()));
    if ruled {
        out!("Let agents run these pair commands without asking: {}\n", VERBS.join(", "));
    }
    let mut seen = vec![];
    // Below, changes are recorded before they are made: undo copes with one
    // that never arrived, but could not know of one that was not recorded.
    for a in &chosen {
        let Some(s) = &a.setup else {
            out!("{}\n  nothing to do: its entry in agents.toml has no [agent.setup]", a.name);
            continue;
        };
        out!("{}", a.name);
        let home = home(s)?;

        let folder = resolve(&home, &s.skills)?;
        let same_folder = real(&folder)?;
        if seen.contains(&same_folder) {
            out!("  skill: {} (shared, see above)", tilde(&folder));
        } else {
            let file = same_folder.join("pair/SKILL.md");
            let step = own_file(&file, &skill(), &added)?;
            if !dry && let Step::Write { new, old } = &step {
                added.own(&file, old.as_deref(), new)?;
            }
            report(&format!("skill: {}", tilde(&file)), &step, &[]);
            seen.push(same_folder);
        }

        let Some((rules_file, rule)) = s.rules() else {
            out!("  rules: none to write. {} keeps no list of allowed commands in a file", a.name);
            continue;
        };
        // Worked on and recorded by its real path: a link may point elsewhere by
        // the time of undo. Shown, as it may be in a dotfiles folder others use.
        let named = resolve(&home, rules_file)?;
        let file = real(&named)?;
        let shown = match tilde(&named) {
            n if n == tilde(&file) => n,
            n => format!("{n} -> {}", tilde(&file)),
        };
        let rules: Vec<_> = VERBS.iter().map(|v| fill(rule, &[("verb", v)])).collect();
        match &s.at {
            None => {
                let quoted = Value::from(program.display().to_string()).to_string();
                let head = s.head.as_deref().map_or(String::new(), |h| fill(h, &[("path", &quoted)]) + "\n");
                let text = format!("# {MARK}; `pair setup --undo` removes it.\n{head}{}\n", rules.join("\n"));
                let step = match named.is_symlink() {
                    true => Step::Leave(format!("it is a link to {}", tilde(&file))),
                    false => own_file(&file, &text, &added)?,
                };
                if !dry && let Step::Write { new, old } = &step {
                    added.own(&file, old.as_deref(), new)?;
                    restart.push(a.name.as_str());
                }
                report(&format!("rules: {shown}"), &step, &rules);
                if !head.is_empty() && !matches!(step, Step::Same) {
                    out!("      {}", head.trim_end());
                }
            }
            Some(place) => {
                let spot = Spot { list: place.clone(), toml: rules_file.ends_with(".toml") };
                let old = read(&file)?;
                let plan = missing(old.as_deref(), &spot, &rules).and_then(|m| {
                    Ok((with_rules(old.as_deref(), &spot, &m, &[])?, m))
                });
                let (step, lines) = match plan {
                    Err(why) => (Step::Leave(format!("{why}. To do it by hand, add to {place}")), rules),
                    Ok((_, m)) if m.is_empty() => (Step::Same, m),
                    Ok((new, m)) => (Step::Write { new, old }, m),
                };
                if !dry && let Step::Write { new, old } = &step {
                    let before = added.rules.get(&file).cloned();
                    let mut all = before.clone().map_or(vec![], |(_, rules)| rules);
                    all.retain(|r| !lines.contains(r));
                    all.extend_from_slice(&lines);
                    added.rules.insert(file.clone(), (spot, all));
                    added.save()?;
                    if let Err(e) = write(&file, old.as_deref(), new, true) {
                        match before {
                            Some(b) => added.rules.insert(file, b),
                            None => added.rules.remove(&file),
                        };
                        added.save()?;
                        return Err(e);
                    }
                    if s.restart {
                        restart.push(a.name.as_str());
                    }
                }
                report(&format!("rules: {shown}, in {place}"), &step, &lines);
            }
        }
        for c in conflicts(&file, s.at.as_deref(), rules_file, rule)? {
            out!("  note: you also have {c}, which wins, so it may still ask or refuse");
        }
    }
    if ruled {
        out!(
            "\nWith these rules an agent can, without asking you: open another agent and give it a task, and\n\
             exchange messages with it. The other agent works under its own permissions, and what it reads may go\n\
             to its AI provider. In a remote test, say can send text to another computer you approve.\n\
             The rules exclude pair remote, pair more and pair setup."
        );
    }
    match (dry, changes) {
        (_, 0) if left == 0 => out!("\nEverything is in place."),
        (_, 0) => out!("\nNothing to change, apart from what was left alone."),
        (true, _) => out!("\nNothing has been changed yet. To do this, run the same command without --dry-run."),
        (false, _) => {
            out!("\nDone. `pair setup --undo` takes it back.");
            if !restart.is_empty() {
                out!("Sessions already open in {} need a restart to notice.", restart.join(", "));
            }
            let opens: Vec<_> = chosen.iter().filter(|a| a.open("").is_some()).collect();
            match opens.iter().find(|a| a.id == "codex").or(opens.first()) {
                Some(other) => out!(
                    "\nTo try it, say this to an agent in a new session:\n  Pair with {} and have it review my last commit.\nOr use the shortcut `/pair new {}` (in Codex, `$pair new`).",
                    other.name,
                    other.id,
                ),
                None => out!(
                    "\nTo try it, start a pair in another session and give {} the line it prints for its partner.",
                    chosen[0].name
                ),
            }
        }
    }
    Ok(())
}

fn undo(dry: bool) -> Result {
    let mut added = Added::load()?;
    if added.files.is_empty() && added.rules.is_empty() {
        out!("pair setup has not added anything.");
        return Ok(());
    }
    for (file, text) in added.files.clone() {
        if moved(&file) {
            continue;
        }
        let now = read(&file)?;
        let ours = now.as_ref() == Some(&text);
        match now {
            None => out!("already gone: {}", tilde(&file)),
            Some(_) if ours => out!("remove {}", tilde(&file)),
            Some(_) => out!("leave {}: it was changed since. Remove it yourself if you do not want it", tilde(&file)),
        }
        if dry {
            continue;
        }
        if ours {
            at(&file, fs::remove_file(&file))?;
            if file.ends_with("pair/SKILL.md") {
                // Only goes when empty.
                let _ = file.parent().map(fs::remove_dir);
            }
        }
        added.files.remove(&file);
        added.save()?;
    }
    for (file, (spot, rules)) in added.rules.clone() {
        let place = &spot.list;
        if moved(&file) {
            continue;
        }
        let old = read(&file)?;
        let there: Vec<_> = match list(old.as_deref(), &spot) {
            Ok(l) => rules.into_iter().filter(|r| l.contains(r)).collect(),
            Err(why) => {
                out!("leave {}: {why}. Remove these from {place} by hand:", tilde(&file));
                rules.iter().for_each(|r| out!("  {r}"));
                continue;
            }
        };
        out!("remove from {}, in {place}", tilde(&file));
        there.iter().for_each(|r| out!("  {r}"));
        if dry {
            continue;
        }
        if !there.is_empty() {
            write(&file, old.as_deref(), &with_rules(old.as_deref(), &spot, &[], &there)?, false)?;
        }
        added.rules.remove(&file);
        added.save()?;
    }
    out!("{}", if dry { "\nNothing has been changed yet." } else { "\nDone. The pair command itself is still installed." });
    Ok(())
}

/// Whether a link now leads somewhere else than where setup wrote.
fn moved(file: &Path) -> bool {
    let moved = !real(file).is_ok_and(|r| r == file);
    if moved {
        out!("leave {}: a link now leads somewhere else from there", tilde(file));
    }
    moved
}

fn skill() -> String {
    // After the front matter, which has to come first.
    let end = SKILL[3..].find("\n---\n").map_or(0, |i| i + 3 + 5);
    let (front, body) = SKILL.split_at(end);
    format!("{front}\n<!-- {MARK}; `pair setup --undo` removes it. Changed copies are left alone. -->\n{body}")
}

/// A file that is all pair's own: written only where there is nothing, or
/// exactly what an earlier version wrote.
fn own_file(file: &Path, text: &str, added: &Added) -> Result<Step> {
    // A link, such as one to a checkout of pair, is somebody's own arrangement.
    let linked = [Some(file), file.parent().filter(|p| p.ends_with("pair"))]
        .into_iter()
        .flatten()
        .find(|p| p.is_symlink());
    if let Some(link) = linked {
        let to = fs::read_link(link).unwrap_or_default();
        return Ok(Step::Leave(format!("it is a link to {}", to.display())));
    }
    Ok(match read(file)? {
        Some(old) if old == text => Step::Same,
        Some(old) if added.files.get(file) != Some(&old) => {
            Step::Leave("there is one that setup did not write, or that was changed since".into())
        }
        old => Step::Write { new: text.into(), old },
    })
}

/// The rules allow whatever is called `pair`, so it has to be this program.
fn this_is_the_pair_agents_will_run() -> Result<PathBuf> {
    let me = std::env::current_exe().and_then(fs::canonicalize).map_err(|e| e.to_string())?;
    let path = std::env::var_os("PATH").unwrap_or_default();
    let found = std::env::split_paths(&path).map(|d| d.join("pair")).find(|p| p.is_file());
    match found {
        Some(p) if fs::canonicalize(&p).is_ok_and(|p| p == me) => at(&p, std::path::absolute(&p)),
        Some(p) => Err(format!(
            "`pair` is another program here: {}. This one is {}. Nothing was changed, because the rules \
             would allow that other program",
            p.display(),
            me.display()
        )),
        None => Err(format!(
            "agents could not find `pair`: {} is not a folder on your PATH. Add it, then run this again",
            me.parent().unwrap_or(&me).display()
        )),
    }
}

fn user_home() -> Result<PathBuf> {
    env("HOME").map(PathBuf::from).ok_or_else(|| "HOME is not set".into())
}

fn home(s: &Setup) -> Result<PathBuf> {
    match s.home_env.as_deref().and_then(env) {
        Some(dir) => Ok(dir.into()),
        None => resolve(Path::new("/"), &s.home),
    }
}

fn resolve(base: &Path, path: &str) -> Result<PathBuf> {
    Ok(match path.strip_prefix("~/") {
        Some(rest) => user_home()?.join(rest),
        None => base.join(path),
    })
}

/// The absolute path with every link followed, also when the end of it is not
/// there yet.
fn real(path: &Path) -> Result<PathBuf> {
    let path = at(path, std::path::absolute(path))?;
    match (fs::canonicalize(&path), path.parent(), path.file_name()) {
        (Ok(p), ..) => Ok(p),
        (Err(e), Some(dir), Some(name)) if e.kind() == ErrorKind::NotFound && !path.is_symlink() => {
            Ok(real(dir)?.join(name))
        }
        (Err(_), ..) if path.is_symlink() => {
            Err(format!("{} is a link to something that is not there", path.display()))
        }
        (Err(e), ..) => at(&path, Err(e)),
    }
}

fn tilde(path: &Path) -> String {
    let home = user_home().ok();
    let homes = [home.clone(), home.and_then(|h| fs::canonicalize(h).ok())];
    match homes.iter().flatten().find_map(|h| path.strip_prefix(h).ok()) {
        Some(rest) => format!("~/{}", rest.display()),
        None => path.display().to_string(),
    }
}

fn read(path: &Path) -> Result<Option<String>> {
    if path.exists() && !path.is_file() {
        return Err(format!("{} is not a file", path.display()));
    }
    match fs::read_to_string(path) {
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        r => at(path, r).map(Some),
    }
}

/// Replace a file in one step, keeping its mode. `old` is what it held when the
/// change was worked out.
fn write(path: &Path, old: Option<&str>, new: &str, backup: bool) -> Result {
    if let Some(dir) = path.parent() {
        at(dir, fs::create_dir_all(dir))?;
    }
    let mode = match old {
        Some(_) => at(path, fs::metadata(path))?.permissions().mode() & 0o7777,
        None => 0o600,
    };
    if let Some(old) = old.filter(|_| backup) {
        beside(path, "before-pair", old, mode)?;
    }
    let tmp = beside(path, "pair-new", new, mode)?;
    let done = match read(path) {
        Ok(now) if now.as_deref() == old => at(path, fs::rename(&tmp, path)),
        Ok(_) => Err(format!("{} changed while pair was working on it. Run it again", tilde(path))),
        Err(e) => Err(e),
    };
    if done.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    done
}

/// Write a new file next to `path`, under a name that is still free.
fn beside(path: &Path, what: &str, text: &str, mode: u32) -> Result<PathBuf> {
    for n in 1.. {
        let mut name = path.file_name().unwrap_or_default().to_os_string();
        name.push(format!(".{what}{}", if n == 1 { String::new() } else { format!("-{n}") }));
        let file = path.with_file_name(name);
        let mut f = match OpenOptions::new().write(true).create_new(true).mode(0o600).open(&file) {
            Err(e) if e.kind() == ErrorKind::AlreadyExists => continue,
            f => at(&file, f)?,
        };
        at(&file, f.write_all(text.as_bytes()).and_then(|()| f.sync_all()))?;
        at(&file, fs::set_permissions(&file, Permissions::from_mode(mode)))?;
        return Ok(file);
    }
    unreachable!()
}

/// JSON may name a key twice, and most readers then keep only the last. Writing
/// such a file back would lose the others.
struct NoRepeats;

impl<'de> Deserialize<'de> for NoRepeats {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> std::result::Result<Self, D::Error> {
        d.deserialize_any(NoRepeats)
    }
}

impl<'de> Visitor<'de> for NoRepeats {
    type Value = NoRepeats;

    fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str("JSON")
    }
    fn visit_bool<E>(self, _: bool) -> std::result::Result<Self, E> {
        Ok(self)
    }
    fn visit_i64<E>(self, _: i64) -> std::result::Result<Self, E> {
        Ok(self)
    }
    fn visit_u64<E>(self, _: u64) -> std::result::Result<Self, E> {
        Ok(self)
    }
    fn visit_f64<E>(self, _: f64) -> std::result::Result<Self, E> {
        Ok(self)
    }
    fn visit_str<E>(self, _: &str) -> std::result::Result<Self, E> {
        Ok(self)
    }
    fn visit_unit<E>(self) -> std::result::Result<Self, E> {
        Ok(self)
    }
    fn visit_seq<A: SeqAccess<'de>>(self, mut a: A) -> std::result::Result<Self, A::Error> {
        while a.next_element::<NoRepeats>()?.is_some() {}
        Ok(self)
    }
    fn visit_map<A: MapAccess<'de>>(self, mut a: A) -> std::result::Result<Self, A::Error> {
        let mut seen = BTreeSet::new();
        while let Some((key, NoRepeats)) = a.next_entry::<String, _>()? {
            if !seen.insert(key) {
                return Err(serde::de::Error::custom("repeated key"));
            }
        }
        Ok(self)
    }
}

/// All the settings, or why they cannot be used.
fn parse(text: &str, toml: bool) -> Result<Value> {
    if toml {
        return toml::from_str(text).map_err(|_| "it is not valid TOML".into());
    }
    if text.trim().is_empty() {
        return Ok(Value::Object(Default::default()));
    }
    let root = serde_json::from_str(text).map_err(|_| "it is not plain JSON".to_string())?;
    serde_json::from_str::<NoRepeats>(text).map_err(|_| "it has the same key twice".to_string())?;
    Ok(root)
}

/// The rules that are there. Missing parts make it empty.
fn list(text: Option<&str>, spot: &Spot) -> Result<Vec<String>> {
    let place = &spot.list;
    let root = parse(text.unwrap_or_default(), spot.toml)?;
    let mut here = &root;
    for key in place.split('.') {
        let table = here.as_object().ok_or(format!("{place} is not where it should be"))?;
        match table.get(key) {
            Some(v) => here = v,
            None => return Ok(vec![]),
        }
    }
    let rules = here.as_array().and_then(|a| a.iter().map(|v| v.as_str().map(String::from)).collect());
    rules.ok_or(format!("{place} is not a list of rules"))
}

fn missing(text: Option<&str>, spot: &Spot, rules: &[String]) -> Result<Vec<String>> {
    let have = list(text, spot)?;
    Ok(rules.iter().filter(|r| !have.contains(r)).cloned().collect())
}

/// The settings with some rules added and others taken out, all else as it was.
fn with_rules(text: Option<&str>, spot: &Spot, add: &[String], drop: &[String]) -> Result<String> {
    let text = text.unwrap_or_default();
    let (parent, key) = spot.list.split_once('.').ok_or("`at` in agents.toml needs the form table.list")?;
    let odd = || format!("{} is not where it should be", spot.list);

    // What it has to come to. The text below is only used if it does.
    let mut want = parse(text, spot.toml)?;
    let rules = want
        .as_object_mut()
        .map(|o| o.entry(parent).or_insert_with(|| Value::Object(Default::default())))
        .and_then(Value::as_object_mut)
        .map(|o| o.entry(key).or_insert_with(|| Value::Array(vec![])))
        .and_then(Value::as_array_mut)
        .ok_or_else(odd)?;
    for d in drop {
        if let Some(i) = rules.iter().rposition(|v| v == d) {
            rules.remove(i);
        }
    }
    rules.extend(add.iter().cloned().map(Value::String));

    let new = if spot.toml {
        edit_toml(text, parent, key, add, drop).ok_or_else(odd)?
    } else {
        // Indented the way it was.
        let indent = text.lines().find_map(|l| {
            let space = &l[..l.len() - l.trim_start().len()];
            (!space.is_empty()).then_some(space)
        });
        let mut out = vec![];
        let style = serde_json::ser::PrettyFormatter::with_indent(indent.unwrap_or("  ").as_bytes());
        want.serialize(&mut serde_json::Serializer::with_formatter(&mut out, style)).map_err(|e| e.to_string())?;
        let end = if text.is_empty() || text.ends_with('\n') { "\n" } else { "" };
        String::from_utf8_lossy(&out).into_owned() + end
    };
    match parse(&new, spot.toml) {
        Ok(got) if got == want => Ok(new),
        _ => Err("pair could not change it safely".into()),
    }
}

fn edit_toml(text: &str, parent: &str, key: &str, add: &[String], drop: &[String]) -> Option<String> {
    let mut doc: toml_edit::DocumentMut = text.parse().ok()?;
    if !doc.contains_key(parent) && !text.trim().is_empty() {
        // A new section goes at the end, below any comments there.
        return Some(format!("{}\n\n{}", text.trim_end(), edit_toml("", parent, key, add, drop)?));
    }
    let table = doc.entry(parent).or_insert(toml_edit::table()).as_table_like_mut()?;
    let list = table.entry(key).or_insert(toml_edit::value(toml_edit::Array::new())).as_array_mut()?;
    // A comment hangs on what follows it: hand it on.
    let mut comments = String::new();
    for d in drop {
        if let Some(i) = (0..list.len()).rfind(|&i| list.get(i).and_then(|v| v.as_str()) == Some(d)) {
            let gone = list.remove(i);
            let before = gone.decor().prefix().and_then(|p| p.as_str()).unwrap_or_default();
            if before.contains('#') {
                comments += before.trim_end();
            }
        }
    }
    let mut trailing = list.trailing().as_str().unwrap_or_default().to_string();
    if !comments.is_empty() {
        let end = if trailing.starts_with('\n') { "" } else { "\n" };
        trailing = comments + end + &trailing;
        list.set_trailing(trailing.as_str());
    }
    for (i, rule) in add.iter().enumerate() {
        let before = if i == 0 { trailing.trim_end() } else { "" };
        list.push_formatted(toml_edit::Value::from(rule.as_str()).decorated(format!("{before}\n  "), ""));
    }
    if !add.is_empty() {
        list.set_trailing_comma(true);
        list.set_trailing("\n");
    }
    Some(doc.to_string())
}

/// The user's own rules that ask about or refuse what setup allows.
fn conflicts(file: &Path, at: Option<&str>, rules_file: &str, rule: &str) -> Result<Vec<String>> {
    let mut found = vec![];
    let Some(place) = at else {
        let entries = file.parent().and_then(|dir| fs::read_dir(dir).ok()).into_iter().flatten();
        for path in entries.flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|e| e == "rules")) {
            let text = read(&path)?.unwrap_or_default();
            let lines: Vec<_> = text.lines().filter(|l| !l.trim_start().starts_with('#')).collect();
            for rule in lines.join("\n").split("prefix_rule(").skip(1) {
                let has = |word: &str| rule.contains(&format!("\"{word}\"")) || rule.contains(&format!("'{word}'"));
                if has("pair") && (has("prompt") || has("forbidden")) {
                    found.push(format!("a stricter rule for pair in {}", tilde(&path)));
                }
            }
        }
        return Ok(found);
    };
    let tool = rule.split('(').next().unwrap_or_default();
    let text = read(file)?;
    for kind in ["ask", "deny"] {
        let place = place.replace("allow", kind);
        let spot = Spot { list: place.clone(), toml: rules_file.ends_with(".toml") };
        for rule in list(text.as_deref(), &spot).unwrap_or_default() {
            let inner = rule.strip_prefix(tool).map(|r| r.trim_matches(['(', ')']));
            if inner.is_some_and(|i| matches!(i, "" | "*") || i == "pair" || i.starts_with("pair ") || i.starts_with("pair:")) {
                found.push(format!("{rule} in {place}"));
            }
        }
    }
    Ok(found)
}
