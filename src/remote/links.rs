//! Private synthetic link pilot. Never route remote text into a local pair,
//! queue, shell or permission prompt. Only an explicit log prints peer text.
mod api;
mod crypto;
mod local;
mod notice;

use crate::Result;
use api::{Api, RelayError};
use crypto::{Channel, key};
use local::Record;
use ring::digest::{SHA256, digest};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    io::{self, BufRead, IsTerminal, Read},
    thread::sleep,
    time::{Duration, Instant},
};

const GUEST: &str = "guest";
const STARTER: &str = "starter";
const ALIAS: &str = "Guest";
const INVALID: &str = "invalid or changed Pair link. Stop and request a fresh invitation";
const CONSENT: &str = "ask your own user first. Access requires an explicit --confirm";
const EXPIRED: &str = "link appears expired. Check your device clock and ask for a fresh link";
const CLOCK: &str = "link time differs from the relay. Check your device clock before trying again";
const USAGE: &str = "invalid link command. See pair remote --help";
const LIMIT: usize = 40;
// What `wait` exits with when nothing came in time. 1 is an error and 2 bad usage.
const TIMED_OUT: i32 = 3;

fn check(ok: bool) -> Result {
    ok.then_some(()).ok_or_else(|| INVALID.into())
}

fn now() -> u64 {
    (crate::store::now() * 1000.) as u64
}

// Owner-only maintenance. Do not require a working profile, a live
// agent session or a connection to the relay to remove abandoned keys.
pub(super) fn clean(remove: bool) -> Result {
    let count = local::stale(remove)?;
    if remove {
        out!("Removed {count} old local link records. No relay contact.");
    } else {
        out!("{count} local link records unchanged for at least 30 minutes. Nothing removed.");
        if count > 0 {
            out!(
                "Check your clock, then use pair remote clean-links --confirm to remove old keys."
            );
        }
    }
    Ok(())
}

fn fingerprint(value: &str) -> String {
    digest(&SHA256, value.as_bytes()).as_ref()[..8]
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn input(limit: usize) -> Result<String> {
    let mut text = String::new();
    let stdin = io::stdin();
    let mut stream = stdin.lock().take(limit as u64 + 1);
    if stdin.is_terminal() {
        stream.read_line(&mut text)
    } else {
        stream.read_to_string(&mut text)
    }
    .map_err(|_| "expected UTF-8 text on standard input")?;
    if text.len() > limit || text.trim().is_empty() {
        return Err(format!("provide 1 to {limit} bytes on standard input"));
    }
    Ok(text)
}

fn deadline(grant: &str) -> Result<u64> {
    let (ms, mac) = grant.split_once('.').ok_or(INVALID)?;
    check(
        key(mac)
            && ms.len() == 13
            && !ms.starts_with('0')
            && ms.bytes().all(|b| b.is_ascii_digit()),
    )?;
    ms.parse().map_err(|_| INVALID.into())
}

fn invitation<'a>(origin: &str, text: &'a str) -> Result<(&'a str, &'a str)> {
    let (id, grant) = text
        .strip_prefix(origin)
        .and_then(|s| s.strip_prefix("/join/"))
        .and_then(|s| s.split_once('#'))
        .ok_or(INVALID)?;
    check(key(id))?;
    deadline(grant)?;
    Ok((id, grant))
}

fn creator(token: &str) -> Result {
    let (subject, signed) = token.split_once('.').ok_or(INVALID)?;
    check(
        (1..=32).contains(&subject.len())
            && subject
                .bytes()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-'),
    )?;
    if deadline(signed)? <= now() {
        return Err("your share permission appears expired. Check your clock or request a fresh starter profile".into());
    }
    Ok(())
}

#[derive(Serialize, Deserialize, PartialEq)]
struct Guest {
    key: String,
    name: String,
}

#[derive(Serialize, Deserialize)]
struct Session {
    owner: (String, String),
    url: String,
    side: String,
    secret: String,
    token: String,
    // Guest pins its own identity at join. Starter pins one specific decision
    // before posting acceptance. A relay's phase alone never authorizes text.
    approved: Option<Guest>,
    // Remember only authenticated box hashes. Rollbacks or rewritten history
    // must not authorize a send at an already-used message index.
    seen: Vec<String>,
    notified: bool,
    #[serde(default)]
    notice: Option<notice::Outcome>,
    // How many messages the last log printed, and how many a notice has
    // already announced. A watcher speaks only of later peer messages.
    #[serde(default)]
    shown: usize,
    #[serde(default)]
    told: usize,
}

#[derive(Deserialize)]
struct Issued {
    token: String,
    phase: String,
    expires: u64,
    grant: Option<String>,
}

impl Issued {
    fn url(&self, origin: &str, public: &str, link: Option<&str>) -> Result<String> {
        let time = now();
        if self.expires <= time || (link.is_none() && self.expires - time > 660_000) {
            return Err(CLOCK.into());
        }
        if let Some(url) = link {
            let (_, grant) = invitation(origin, url)?;
            check(self.phase == "pending" && self.expires == deadline(grant)?)?;
            Ok(url.to_owned())
        } else {
            let grant = self.grant.as_deref().ok_or(INVALID)?;
            check(self.phase == "open" && self.expires == deadline(grant)?)?;
            Ok(format!("{origin}/join/{public}#{grant}"))
        }
    }
}

#[derive(Deserialize)]
struct Envelope {
    side: String,
    #[serde(rename = "box")]
    ciphertext: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Status {
    phase: String,
    expires: u64,
    guest: Option<Guest>,
    guest_proof: Option<String>,
    starter_proof: Option<String>,
    messages: Vec<Envelope>,
}

fn identity() -> Result<(String, String)> {
    let me = super::identity()?.ok_or("use the original agent session for the pilot")?;
    Ok((me.agent.id, me.session))
}

fn start(profile: local::Profile, link: Option<String>) -> Result {
    let owner = identity()?;
    let (secret, public) = crypto::generate()?;
    let handle = format!("l{}", fingerprint(&public));
    let api = Api::new(profile.origin);
    let (side, path, token, body, approved) = if let Some(url) = link.as_deref() {
        let (id, grant) = invitation(&api.origin, url)?;
        if deadline(grant)? <= now() {
            return Err(EXPIRED.into());
        }
        let channel = Channel::new(url, GUEST, &secret, id, &public, ALIAS)?;
        let guest = Guest {
            key: public.clone(),
            name: ALIAS.into(),
        };
        (
            GUEST,
            format!("{id}/join"),
            grant,
            json!({"name":ALIAS, "key":public, "proof":channel.proof()?}),
            Some(guest),
        )
    } else {
        let credential = profile
            .creator
            .as_deref()
            .ok_or("this computer can join a remote session but not start one. Starting needs a starter profile from whoever runs the relay, saved as ~/.config/pair/links.json")?;
        creator(credential)?;
        (
            STARTER,
            "invite".into(),
            credential,
            json!({"id":public}),
            None,
        )
    };
    let file = Record::create(&handle)?;
    let result = (|| {
        let issued: Issued = match api.call(&path, token, Some(body)) {
            Ok(reply) => reply,
            Err(RelayError::Unavailable | RelayError::Invalid) if side == GUEST => {
                return Err("join unconfirmed. Do not rejoin. Please ask the starter for a fresh link after closing this one".into());
            }
            Err(RelayError::Conflict) if side == GUEST => {
                return Err("link already claimed. Please ask the starter for a fresh link".into());
            }
            Err(e) => return Err(e.into()),
        };
        check(api::participant(&issued.token))?;
        let withdraw = |token: &str| {
            let id = path.strip_suffix("/join").unwrap_or(&public);
            let _ = api.call::<Value>(&format!("{id}/end"), token, Some(json!({})));
        };
        let url = issued
            .url(&api.origin, &public, link.as_deref())
            .inspect_err(|_| withdraw(&issued.token))?;
        let s = Session {
            owner,
            url,
            token: issued.token,
            side: side.into(),
            secret,
            approved,
            seen: vec![],
            notified: false,
            notice: None,
            shown: 0,
            told: 0,
        };
        file.save(&s).inspect_err(|_| withdraw(&s.token))?;
        Ok(s)
    })();
    match result {
        Err(e) => {
            file.remove()?;
            Err(e)
        }
        Ok(s) => {
            drop(file);
            if side == STARTER {
                out!("Shared {handle} · one request · expires in about 10 minutes");
                out!(
                    "Give your user this whole line to send to their partner, who pastes it into their own coding agent:"
                );
                out!(
                    "I would like to join a remote pair session. Please read the instructions at {} and follow them.",
                    s.url
                );
                if notice::instructions(&handle, notice::Kind::Request).is_err() {
                    out!("No background notice available. Check pair remote status {handle}");
                }
            } else {
                out!("pending · {handle} · waiting for starter approval. Do not join again.");
                out!("Check with pair remote wait {handle}");
                if notice::instructions(&handle, notice::Kind::Message).is_err() {
                    out!("No background notice available. Use pair remote wait {handle} --after N");
                }
            }
            Ok(())
        }
    }
}

struct Verified {
    request: Option<String>,
    pipe: Option<Channel>,
    log: Vec<Value>,
}

impl Session {
    fn verify(&mut self, id: &str, state: &Status) -> Result<Verified> {
        if state.expires <= now() {
            return Err(CLOCK.into());
        }
        check(state.messages.len() <= LIMIT)?;
        let mut verified = Verified {
            request: None,
            pipe: None,
            log: vec![],
        };
        if state.phase == "open" {
            check(
                self.side == STARTER
                    && self.approved.is_none()
                    && state.guest.is_none()
                    && state.messages.is_empty()
                    && self.seen.is_empty(),
            )?;
            return Ok(verified);
        }
        let guest = state.guest.as_ref().ok_or(INVALID)?;
        check(guest.name == ALIAS && self.approved.as_ref().is_none_or(|pin| pin == guest))?;
        let pipe = Channel::new(
            &self.url,
            &self.side,
            &self.secret,
            id,
            &guest.key,
            &guest.name,
        )?;
        let proof = state.guest_proof.as_deref().ok_or(INVALID)?;
        pipe.verify(GUEST, proof)?;
        match state.phase.as_str() {
            "pending" => {
                check(state.messages.is_empty() && self.seen.is_empty())?;
                if self.side == STARTER {
                    verified.request = Some(fingerprint(proof));
                    verified.pipe = Some(pipe);
                }
            }
            "connected" => {
                check(self.approved.as_ref() == Some(guest))?;
                pipe.verify(STARTER, state.starter_proof.as_deref().ok_or(INVALID)?)?;
                check(state.messages.len() >= self.seen.len())?;
                for (i, entry) in state.messages.iter().enumerate() {
                    let text = pipe.open(&entry.side, i, &entry.ciphertext)?;
                    let hash = box_hash(&entry.ciphertext);
                    if let Some(pin) = self.seen.get(i) {
                        check(*pin == hash)?;
                    } else {
                        self.seen.push(hash);
                    }
                    verified.log.push(json!({"side":entry.side,"text":text}));
                }
                verified.pipe = Some(pipe);
            }
            _ => return Err(INVALID.into()),
        }
        Ok(verified)
    }
}

fn box_hash(data: &str) -> String {
    use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
    URL_SAFE_NO_PAD.encode(digest(&SHA256, data.as_bytes()))
}

enum Action<'a> {
    Status,
    Wait(Option<usize>),
    Watch,
    Accept(&'a str),
    Send(String),
    Log,
    End,
}

fn existing(handle: &str, action: Action<'_>) -> Result {
    let owner = identity()?;
    let api = Api::new(api::profile()?.origin);
    let watching = matches!(action, Action::Watch);
    let started = Instant::now();
    let mut backoff = Duration::from_secs(1);
    let mut retries = [1, 2, 4].into_iter();
    let mut timed_out = false;
    loop {
        let file = Record::open(handle)?;
        let mut s: Session = file.read()?;
        if s.owner != owner {
            return Err("this link belongs to another agent session".into());
        }
        check(api::participant(&s.token) && matches!(s.side.as_str(), STARTER | GUEST))?;
        let (id, _) = invitation(&api.origin, &s.url)?;
        let id = id.to_owned();
        let own_key = if s.side == STARTER {
            &id
        } else {
            &s.approved.as_ref().ok_or(INVALID)?.key
        };
        check(handle == format!("l{}", fingerprint(own_key)))?;
        // A starter without a decision watches for the one request. After
        // that, and for a guest, a watcher speaks of new peer messages.
        let messages = watching && (s.side == GUEST || s.approved.is_some());
        if watching && !messages && s.notified {
            return Ok(());
        }
        // An invitation lasts ten minutes and a session fifteen more.
        let until = started
            + Duration::from_secs(match (watching, messages) {
                (false, _) => 30,
                (true, false) => 600,
                (true, true) => 1560,
            });
        if matches!(action, Action::End) {
            let closed = api.call::<Value>(&format!("{id}/end"), &s.token, Some(json!({})));
            match closed {
                Ok(reply) => check(reply["phase"] == "ended")?,
                Err(RelayError::Closed) => (),
                Err(RelayError::Refused) => return Err(
                    "access refused. Closure unconfirmed. Keep the keys for now. The owner can later run pair remote clean-links".into()
                ),
                Err(e) => return Err(e.into()),
            }
            file.remove()?;
            out!("ended · local keys removed");
            return Ok(());
        }

        // A temporary failure should not silently end the only watcher.
        // Back off only for polling reads, with the local record unlocked.
        let state: Status = match api.call(&id, &s.token, None) {
            Err(RelayError::Unavailable | RelayError::Busy)
                if matches!(action, Action::Watch | Action::Wait(_))
                    && Instant::now() + backoff < until =>
            {
                drop(file);
                sleep(backoff);
                backoff = (2 * backoff).min(Duration::from_secs(8));
                continue;
            }
            Err(RelayError::Closed) if messages => {
                drop(file);
                // Fixed text and no retry: the session is over either way.
                notice::deliver(handle, notice::Kind::Closed)?;
                return Ok(());
            }
            result => result?,
        };
        backoff = Duration::from_secs(1);
        let before = s.seen.len();
        let verified = s.verify(&id, &state)?;
        let count = verified.log.len();
        if count != before {
            file.save(&s)?;
        }
        if messages {
            let from = s.shown.max(s.told);
            let fresh = verified.log.iter().skip(from).any(|m| m["side"] != s.side.as_str());
            if fresh {
                // Claim before delivery, as for a request: a slow or uncertain
                // queue must never lead another watcher to repeat this notice.
                let before = s.told;
                s.told = count;
                file.save(&s)?;
                drop(file);
                if notice::deliver(handle, notice::Kind::Message).is_err() {
                    // No child was started. Let a later watcher announce it.
                    let file = Record::open(handle)?;
                    let mut current: Session = file.read()?;
                    check(current.owner == owner && current.token == s.token)?;
                    current.told = before;
                    file.save(&current)?;
                    return Err(format!("notice not started. Check pair remote log {handle}"));
                }
                return Ok(());
            }
            if Instant::now() >= until {
                return Ok(());
            }
            drop(file);
            sleep(Duration::from_secs(2));
            continue;
        }
        if watching {
            if verified.request.is_some() {
                // Claim before delivery. A slow or uncertain local queue
                // must never lead a second watcher to retry this request.
                s.notified = true;
                s.notice = Some(notice::Outcome::Unconfirmed);
                file.save(&s)?;
                drop(file);
                let outcome = notice::deliver(handle, notice::Kind::Request);
                // Never overwrite an approval or message received during
                // the handoff. Reopen and update only this same session.
                let file = Record::open(handle)?;
                let mut current: Session = file.read()?;
                check(current.owner == owner && current.token == s.token)?;
                match outcome {
                    Ok(result) => {
                        current.notice = Some(result);
                        file.save(&current)?;
                        if matches!(result, notice::Outcome::Unconfirmed) {
                            return Err(result.description().into());
                        }
                        return Ok(());
                    }
                    Err(_) => {
                        // No child was started, so another attempt is safe.
                        current.notified = false;
                        let retry = retries
                            .next()
                            .map(Duration::from_secs)
                            .filter(|delay| Instant::now() + *delay < until);
                        if let Some(delay) = retry {
                            current.notice = Some(notice::Outcome::Retrying);
                            file.save(&current)?;
                            drop(file);
                            sleep(delay);
                            continue;
                        }
                        current.notice = Some(notice::Outcome::Failed);
                        file.save(&current)?;
                        return Err(format!(
                            "notice not started. Check pair remote status {handle}"
                        ));
                    }
                }
            }
            if Instant::now() >= until {
                return Ok(());
            }
            drop(file);
            sleep(Duration::from_secs(2));
            continue;
        }
        if let Action::Wait(after) = action {
            // A message of our own after the N seen is not what we wait for.
            let ready = match after {
                Some(n) => verified.log.iter().skip(n).any(|m| m["side"] != s.side.as_str()),
                None => verified.request.is_some() || state.phase == "connected",
            };
            if !ready && Instant::now() < until {
                // Don't keep the session locked while the user decides.
                drop(file);
                sleep(Duration::from_secs(1));
                continue;
            }
            timed_out = !ready;
            if timed_out {
                out!("Wait timed out. Keep this handle and wait again.");
            }
        }
        match action {
            Action::Status | Action::Wait(_) => {
                out!("{} · {handle} · {count} of {LIMIT} messages", state.phase);
                let left = state.expires.saturating_sub(now()).div_ceil(1000);
                if state.phase == "pending" {
                    out!("About {left}s left to approve");
                } else if state.phase == "connected" {
                    out!("About {left}s left in this session");
                }
                if let Some(request) = verified.request {
                    if let Some(outcome) = s.notice {
                        out!("{}", outcome.description());
                    }
                    out!("Request {request} · Guest · identity unverified");
                    out!(
                        "If your user approves this request, run pair remote accept {handle} {request} --confirm"
                    );
                }
            }
            Action::Accept(request) => {
                if verified.request.as_deref() != Some(request) {
                    return Err("no matching pending guest request".into());
                }
                let proof = verified.pipe.ok_or(INVALID)?.proof()?;
                let guest = state.guest.ok_or(INVALID)?;
                let body = json!({"key":guest.key, "proof":proof});
                s.approved = Some(guest);
                file.save(&s)?;
                let result: Value = api.call(&format!("{id}/accept"), &s.token, Some(body))?;
                check(result["phase"] == "connected")?;
                out!("connected · {handle}");
                if notice::instructions(handle, notice::Kind::Message).is_err() {
                    out!("No background notice available. Use pair remote wait {handle} --after N");
                }
            }
            Action::Log => {
                // A notice was given for what is read now, so its watcher has
                // ended. A queued agent cannot start the next one itself.
                let announced = s.told > s.shown;
                s.shown = count;
                file.save(&s)?;
                out!("{}", Value::Array(verified.log));
                if announced && state.phase == "connected" {
                    notice::again(handle);
                }
            }
            Action::Send(ref text) => {
                if state.phase != "connected" {
                    return Err("both users must approve before sending".into());
                }
                if count >= LIMIT {
                    return Err("link message limit reached".into());
                }
                let encrypted = verified.pipe.ok_or(INVALID)?.seal(count, text)?;
                let body = json!({"index":count,"box":encrypted});
                match api.call::<Value>(&format!("{id}/send"), &s.token, Some(body)) {
                    Ok(result) if result["index"].as_u64() == Some(count as u64) => {
                        s.seen.push(box_hash(&encrypted));
                    }
                    Err(RelayError::Unavailable | RelayError::Invalid) | Ok(_) => {
                        // A lost reply can follow a committed POST. Read once, never
                        // repost. A new count alone could be the peer's message.
                        let stored = api.call::<Status>(&id, &s.token, None);
                        let confirmed = stored.is_ok_and(|snapshot| {
                            snapshot.messages.get(count).is_some_and(|entry| {
                                entry.side == s.side && entry.ciphertext == encrypted
                            }) && s.verify(&id, &snapshot).is_ok()
                        });
                        if !confirmed {
                            return Err(format!(
                                "send unconfirmed. Do not resend. Check pair remote log {handle}"
                            ));
                        }
                    }
                    Err(error) => return Err(error.into()),
                }
                file.save(&s)
                    .map_err(|_| "sent but could not save the receipt. Do not resend")?;
                out!(
                    "sent · {} of {LIMIT} · stored by relay. Leave open until read.",
                    count + 1
                );
            }
            Action::Watch | Action::End => unreachable!(),
        }
        if timed_out {
            // Not a failure, and not the message a script was waiting for.
            std::process::exit(TIMED_OUT);
        }
        return Ok(());
    }
}

pub(super) fn run(verb: &str, args: &[String]) -> Result {
    match (verb, args) {
        ("share", []) => start(api::profile()?, None),
        ("inspect", []) | ("connect", [..]) if (verb == "inspect" || args == ["--confirm"]) => {
            let profile = api::profile()?;
            let text = input(512)?;
            let url = text.strip_suffix('\n').unwrap_or(&text);
            let url = url.strip_suffix('\r').unwrap_or(url);
            let (_, grant) = invitation(&profile.origin, url)?;
            let left = deadline(grant)?.saturating_sub(now()) / 1000;
            if left == 0 {
                return Err(EXPIRED.into());
            }
            if verb == "inspect" {
                out!(
                    "Trusted relay {} · about {left}s left · checked offline",
                    profile.origin
                );
                // The link's page names the version its relay expects.
                out!("This is pair {}", env!("CARGO_PKG_VERSION"));
                out!(
                    "No request sent. The link and sender are unverified. Only join an expected synthetic test."
                );
                out!(
                    "Request access as Guest? Text only, 15 minutes or 40 messages. Ask before connecting."
                );
                Ok(())
            } else {
                start(profile, Some(url.to_owned()))
            }
        }
        ("accept", [id, request, flag]) if flag == "--confirm" => {
            existing(id, Action::Accept(request))
        }
        ("connect" | "accept", _) => Err(CONSENT.into()),
        ("watch", [id]) => existing(id, Action::Watch),
        ("status", [id]) => existing(id, Action::Status),
        ("wait", [id]) => existing(id, Action::Wait(None)),
        ("wait", [id, flag, n]) if flag == "--after" => {
            let n = n
                .parse::<usize>()
                .ok()
                .filter(|n| *n < LIMIT)
                .ok_or(USAGE)?;
            existing(id, Action::Wait(Some(n)))
        }
        ("send", [id]) => existing(id, Action::Send(input(4096)?)),
        ("log", [id]) => existing(id, Action::Log),
        ("end", [id]) => existing(id, Action::End),
        _ => Err(USAGE.into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_fresh_link_with_an_impossible_lifetime_points_to_the_clock() {
        for expires in [now() - 1000, now() + 720_000] {
            let issued = Issued {
                phase: "open".into(),
                token: String::new(),
                expires,
                grant: Some(format!("{expires}.{}", "A".repeat(43))),
            };
            assert_eq!(
                issued
                    .url("https://pair.example", "public", None)
                    .unwrap_err(),
                CLOCK
            );
        }
    }

    #[test]
    fn connected_requires_prior_local_approval_and_an_unchanged_log() {
        let (secret, id) = crypto::generate().unwrap();
        let (other, key) = crypto::generate().unwrap();
        let url = format!(
            "https://pair.example/join/{id}#1234567890123.{}",
            "A".repeat(43)
        );
        let a = Channel::new(&url, STARTER, &secret, &id, &key, ALIAS).unwrap();
        let b = Channel::new(&url, GUEST, &other, &id, &key, ALIAS).unwrap();
        let guest = || Guest {
            name: ALIAS.into(),
            key: key.clone(),
        };
        let mut session = Session {
            owner: ("example".into(), "trial".into()),
            side: STARTER.into(),
            secret,
            url,
            token: String::new(),
            approved: None,
            seen: vec![],
            notified: false,
            notice: None,
            shown: 0,
            told: 0,
        };
        let mut state = Status {
            phase: "pending".into(),
            guest: Some(guest()),
            expires: now() + 300000,
            guest_proof: Some(b.proof().unwrap()),
            starter_proof: None,
            messages: vec![],
        };
        let pending = session.verify(&id, &state).unwrap();
        assert!(pending.request.is_some());
        state.phase = "connected".into();
        state.starter_proof = Some(a.proof().unwrap());
        assert!(session.verify(&id, &state).is_err());
        session.approved = Some(guest());
        state.messages.push(Envelope {
            side: GUEST.into(),
            ciphertext: b.seal(0, "first").unwrap(),
        });
        let log = session.verify(&id, &state).unwrap().log;
        assert_eq!(log[0]["text"], "first");
        state.messages[0].ciphertext = b.seal(0, "rewritten").unwrap();
        assert!(session.verify(&id, &state).is_err());
        state.messages.clear();
        assert!(session.verify(&id, &state).is_err());
        state.phase = "pending".into();
        assert!(session.verify(&id, &state).is_err());
    }
}
