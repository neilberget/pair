//! Which agents there are, and which one is running this command.
//! Everything specific to one agent belongs in `agents.toml`, not in code.

use std::path::PathBuf;

use serde::Deserialize;

use crate::{Result, env, process};

#[derive(Deserialize, Clone, Copy, PartialEq, Debug)]
#[serde(rename_all = "lowercase")]
pub enum Wake {
    Push,
    Lines,
    Exit,
}

#[derive(Deserialize, Clone, Debug)]
#[serde(deny_unknown_fields)]
pub struct Agent {
    pub id: String,
    pub name: String,
    session_env: Option<String>,
    program: Option<String>,
    #[serde(default)]
    folders: Vec<String>,
    #[serde(default)]
    open: Vec<String>,
    pub wake: Wake,
    #[serde(default)]
    push: Vec<String>,
    listen: Option<String>,
    #[serde(default)]
    shared_shell: bool,
    /// It hears nothing between turns, so it waits within one.
    #[serde(default)]
    pub sleeps: bool,
    pub setup: Option<Setup>,
}

#[derive(Deserialize, Clone, Debug)]
#[serde(deny_unknown_fields)]
pub struct Setup {
    pub home: String,
    pub home_env: Option<String>,
    pub skills: String,
    rules: Option<String>,
    pub at: Option<String>,
    rule: Option<String>,
    pub head: Option<String>,
    #[serde(default)]
    pub restart: bool,
}

impl Setup {
    /// The file with its permission rules and how it writes one, if it has any.
    pub fn rules(&self) -> Option<(&str, &str)> {
        self.rules.as_deref().zip(self.rule.as_deref())
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
    #[serde(default)]
    agent: Vec<Agent>,
}

const LISTEN: &str = "Run `{command}`, in the background if you can. It ends when {partner} writes, \
                      and prints the message. Run it again for the next one.";

pub fn fill(template: &str, values: &[(&str, &str)]) -> String {
    // One pass, so a value that itself contains "{message}" is left alone.
    let (mut out, mut rest) = (String::new(), template);
    while let Some(open) = rest.find('{') {
        out.push_str(&rest[..open]);
        rest = &rest[open..];
        match values.iter().find(|(k, _)| rest[1..].starts_with(&format!("{k}}}"))) {
            Some((k, v)) => {
                out.push_str(v);
                rest = &rest[k.len() + 2..];
            }
            None => {
                out.push('{');
                rest = &rest[1..];
            }
        }
    }
    out + rest
}

impl Agent {
    /// An agent nobody has described: it can always wait for a command to end.
    fn unknown(name: &str) -> Agent {
        Agent {
            id: name.into(),
            name: name.into(),
            session_env: None,
            program: None,
            folders: vec![],
            open: vec![],
            wake: Wake::Exit,
            push: vec![],
            listen: None,
            shared_shell: false,
            sleeps: false,
            setup: None,
        }
    }

    fn check(&self) -> Result {
        let bad = |why: &str| Err(format!("agent `{}`: {why}", self.id));
        if self.id.is_empty() || !self.id.chars().all(|c| c.is_alphanumeric() || "-_".contains(c)) {
            return bad("the id may only have letters, digits, - and _");
        }
        if self.wake == Wake::Push && (self.push.is_empty() || self.session_env.is_none()) {
            return bad("wake = \"push\" also needs push and session_env");
        }
        if let Some(s) = &self.setup
            && (s.rules.is_some() != s.rule.is_some() || s.at.is_some() && s.rules.is_none())
        {
            return bad("in setup, rules and rule go together, and at needs both");
        }
        Ok(())
    }

    /// The command that opens this agent with a first message.
    pub fn open(&self, prompt: &str) -> Option<Vec<String>> {
        let argv: Vec<_> = self.open.iter().map(|a| fill(a, &[("prompt", prompt)])).collect();
        (!argv.is_empty()).then_some(argv)
    }

    pub fn push(&self, session: &str, message: &str) -> Vec<String> {
        let values = [("session", session), ("message", message)];
        self.push.iter().map(|a| fill(a, &values)).collect()
    }

    pub fn listen(&self, command: &str, partner: &str, session: &str) -> String {
        let text = self.listen.as_deref().unwrap_or(LISTEN);
        fill(text, &[("command", command), ("partner", partner), ("session", &crate::quote(session))])
    }

    fn program(&self) -> &str {
        self.program.as_deref().unwrap_or(&self.id)
    }

    /// The folders that show it is on this computer are there, if it has any.
    fn at_home(&self) -> bool {
        let home = env("HOME").map(PathBuf::from).unwrap_or_default();
        self.folders.iter().all(|f| home.join(f.trim_start_matches("~/")).is_dir())
    }

    /// The variable that names its session, and the session this command is in.
    /// Other programs may set the same variable where the agent is not.
    pub fn session(&self) -> Option<(&str, String)> {
        let key = self.session_env.as_deref()?;
        let session = env(key)?;
        self.at_home().then_some((key, session))
    }

    /// Whether it is on this computer.
    pub fn installed(&self) -> bool {
        if self.session().is_some() {
            return true;
        }
        if !self.folders.is_empty() {
            return self.at_home();
        }
        let path = std::env::var_os("PATH").unwrap_or_default();
        std::env::split_paths(&path).any(|dir| dir.join(self.program()).is_file())
    }
}

/// Built-in agents, with the user's own first.
pub fn all() -> Result<Vec<Agent>> {
    let read = |text: &str, from: &str| {
        toml::from_str::<File>(text).map(|f| f.agent).map_err(|e| format!("{from}: {e}"))
    };
    let mut agents = vec![];
    if let Some(home) = env("HOME") {
        let path = format!("{home}/.config/pair/agents.toml");
        match std::fs::read_to_string(&path) {
            Ok(text) => agents = read(&text, &path)?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(format!("{path}: {e}")),
        }
    }
    for a in read(include_str!("agents.toml"), "built-in agents")? {
        if !agents.iter().any(|own| own.id == a.id) {
            agents.push(a);
        }
    }
    agents.iter().try_for_each(Agent::check)?;
    Ok(agents)
}

pub fn named(id: &str) -> Result<Agent> {
    let agents = all()?;
    let ids: Vec<_> = agents.iter().map(|a| a.id.as_str()).collect();
    let known = ids.join(", ");
    agents
        .iter()
        .find(|a| a.id == id)
        .cloned()
        .ok_or_else(|| format!("no agent `{id}`. Known: {known}. Add others in ~/.config/pair/agents.toml"))
}

/// The agent a member of a pair runs, even one only known by its `--as` name.
pub fn of_member(id: &str) -> Result<Agent> {
    Ok(all()?.into_iter().find(|a| a.id == id).unwrap_or_else(|| Agent::unknown(id)))
}

/// The session running this command.
pub struct Me {
    pub agent: Agent,
    pub session: String,
    pub terminal: Option<String>,
    /// Set when the session had to be named with `--as`.
    pub named: bool,
}

pub fn me(named_as: Option<&str>) -> Result<Option<Me>> {
    let agents = all()?;
    let here = |a: &Agent| a.session().map(|(_, session)| session);
    let found = match named_as {
        Some(id) => agents.iter().find(|a| a.id == id),
        None => {
            let hits: Vec<_> = agents.iter().filter(|a| here(a).is_some()).collect();
            match hits.len() {
                0 => return Ok(None),
                1 => Some(hits[0]),
                // One agent was started from another's shell.
                _ => nearest(&hits).or(Some(hits[0])),
            }
        }
    };
    let agent = match (found, named_as) {
        (Some(a), _) => a.clone(),
        (None, id) => Agent::unknown(id.unwrap_or_default()),
    };
    agent.check()?;
    Ok(Some(match here(&agent) {
        Some(session) => {
            let terminal = if agent.shared_shell { None } else { terminal() };
            Me { agent, session, terminal, named: false }
        }
        None if agent.wake == Wake::Push => {
            return Err(format!("this is not a {} session: it has no session ID", agent.name));
        }
        None => Me { session: format!("as:{}", agent.id), agent, terminal: None, named: true },
    }))
}

/// The terminal pane, which stays the same when a session's ID changes.
/// Innermost first: tmux can run inside the others.
fn terminal() -> Option<String> {
    if let (Some(server), Some(pane)) = (env("TMUX"), env("TMUX_PANE")) {
        return Some(format!("tmux:{server}:{pane}"));
    }
    ["REX_BLOCK", "TERM_SESSION_ID"].iter().find_map(|v| env(v).map(|id| format!("{v}:{id}")))
}

/// The closest agent among the processes this command was started from.
fn nearest<'a>(agents: &[&'a Agent]) -> Option<&'a Agent> {
    let all = process::all();
    process::ancestry(&all)
        .iter()
        .find_map(|p| agents.iter().find(|a| p.program == a.program()).copied())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn built_in_agents_are_valid() {
        let agents = all().unwrap();
        assert!(agents.len() >= 4);
        for a in agents {
            // Only an app opens Grok Bot.
            let open = a.open("hi");
            assert_eq!(open.is_none(), a.id == "grokbot", "{}", a.id);
            assert!(open.is_none_or(|o| o.contains(&"hi".to_string())), "{}", a.id);
        }
    }

    #[test]
    fn values_are_not_filled_twice() {
        let a = named("codex").unwrap();
        assert_eq!(a.push("s1", "say {session} {x}")[3], "--message=say {session} {x}");
    }
}
