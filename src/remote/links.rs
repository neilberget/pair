//! Private synthetic link pilot. Never route remote text into a local pair,
//! queue, shell or permission prompt. Only log, receive and the owner terminal
//! view (follow) print peer text.
mod api;
mod codes;
mod crypto;
mod files;
pub(super) mod follow;
mod local;
pub(super) mod login;
mod notice;

use crate::Result;
use api::{Api, RelayError};
pub(super) use codes::join_code;
use crypto::{Channel, key};
use local::Record;
use ring::digest::{SHA256, digest};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    ffi::CStr,
    io::{self, BufRead, IsTerminal, Read},
    thread::sleep,
    time::{Duration, Instant},
};

const GUEST: &str = "guest";
const STARTER: &str = "starter";
const ALIAS: &str = "Guest";
const INVALID: &str = "invalid or changed Pair link";
const INVALID_INVITATION: &str =
    "invalid or changed Pair link. Stop and request a fresh invitation";
const INVALID_STARTER: &str = "invalid or changed starter link. Check the local handle. If you cannot reach the relay, the link expires on its own";
const CONSENT: &str = "ask your own user first. Access requires an explicit --confirm";
const NO_PROFILE: &str = "this computer can join a remote session. Starting needs a starter profile from whoever runs the relay, saved as ~/.config/pair/links.json, or a sign-in with pair remote login in your own terminal";
const CLOCK: &str = "link time differs from the relay. Check your device clock before trying again";
const USAGE: &str = "invalid link command. See pair remote --help";
// Hard bounds shared with the link relay. An individual room can be smaller.
const MAX_MESSAGES: usize = 200;
const MAX_LINK_MS: u64 = 2 * 3_600_000;
const MAX_SESSION_MS: u64 = 4 * 3_600_000;
const CLOCK_SLACK_MS: u64 = 60_000;
// What `wait` and `receive` exit with when nothing came in time. 1 is an error
// and 2 bad usage.
const TIMED_OUT: i32 = 3;
// How long after connecting, sending or reading a watcher keeps quiet. An
// agent in the middle of an exchange reads for itself, and a notice then
// would only arrive after the fact.
const QUIET: u64 = 5000;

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
    let records = if count == 1 { "record" } else { "records" };
    if remove {
        out!("Removed {count} old local link {records}. No relay contact.");
    } else {
        out!("{count} local link {records} unchanged for at least 7 hours. Nothing removed.");
        if count > 0 {
            out!(
                "Check your clock, then use pair remote clean-links --confirm to remove old keys."
            );
        }
    }
    Ok(())
}

// The time of day on this computer, for a person to read.
fn clock(ms: u64) -> String {
    // The width of the C type differs between systems, so it is not named.
    let seconds = (ms / 1000) as _;
    // SAFETY: an all-zero tm is a valid value for localtime_r to fill in.
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    // SAFETY: both pointers are valid for the length of the call.
    if unsafe { libc::localtime_r(&seconds, &mut tm) }.is_null() {
        return format!("{:02}:{:02} UTC", ms / 3_600_000 % 24, ms / 60_000 % 60);
    }
    let zone = if tm.tm_zone.is_null() {
        ""
    } else {
        // SAFETY: localtime_r set a NUL-terminated name that outlives this call.
        unsafe { CStr::from_ptr(tm.tm_zone) }.to_str().unwrap_or("")
    };
    format!("{:02}:{:02} {zone}", tm.tm_hour, tm.tm_min).trim_end().to_owned()
}

fn minutes(ms: u64) -> String {
    match (ms + 30_000) / 60_000 {
        0 => "under a minute".into(),
        1 => "1 minute".into(),
        n if n < 120 => format!("{n} minutes"),
        n if n < 2880 => format!("{} hours", n / 60),
        n => format!("{} days", n / 1440),
    }
}

fn expired(at: u64) -> String {
    let ago = now().saturating_sub(at);
    // A time of day says nothing about another day.
    let when = if ago < 12 * 3_600_000 {
        format!("at {}, ", clock(at))
    } else {
        String::new()
    };
    format!(
        "this link expired {when}{} ago. Ask the sender for a fresh one. If that seems wrong, check your device clock",
        minutes(ago)
    )
}

fn fingerprint(value: &str) -> String {
    digest(&SHA256, value.as_bytes()).as_ref()[..8]
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn handle_for(public: &str) -> String {
    format!("l{}", fingerprint(public))
}

// Bind a pending request to the guest's key and account on both sides.
// Keep the original fingerprint for unnamed guests.
fn request_fingerprint(proof: &str, guest: Option<&str>) -> String {
    match guest {
        Some(name) => fingerprint(&format!("{proof} @{name}")),
        None => fingerprint(proof),
    }
}

fn stdin(most: usize) -> Result<String> {
    let mut text = String::new();
    let stdin = io::stdin();
    let mut stream = stdin.lock().take(most as u64 + 1);
    if stdin.is_terminal() {
        stream.read_line(&mut text)
    } else {
        stream.read_to_string(&mut text)
    }
    .map_err(|_| "expected UTF-8 text on standard input")?;
    Ok(text)
}

fn input(limit: usize) -> Result<String> {
    let text = stdin(limit)?;
    if text.len() > limit || text.trim().is_empty() {
        return Err(format!("provide 1 to {limit} bytes on standard input"));
    }
    Ok(text)
}

// What stands between the markers of a here-document is the message. The
// line end the shell adds after it is not.
fn message() -> Result<String> {
    const MOST: usize = 4096;
    let mut text = stdin(MOST + 2)?;
    if text.ends_with('\n') {
        text.pop();
        if text.ends_with('\r') {
            text.pop();
        }
    }
    if text.len() > MOST {
        return Err(format!(
            "over {MOST} bytes on standard input. Send long text in several messages"
        ));
    }
    if text.trim().is_empty() {
        return Err(format!("provide 1 to {MOST} bytes on standard input"));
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

// Check the entire link before reporting a different host. A well-formed
// host in a pasted link is safe to display, never a destination to trust.
fn parse_link(text: &str) -> Result<(&str, &str, &str)> {
    let (origin, rest) = text.split_once("/join/").ok_or(INVALID)?;
    api::validate_origin(origin).map_err(|_| INVALID)?;
    let (id, grant) = rest.split_once('#').ok_or(INVALID)?;
    check(key(id))?;
    deadline(grant)?;
    Ok((origin, id, grant))
}

fn invitation<'a>(expected: &str, text: &'a str) -> Result<(&'a str, &'a str)> {
    let (origin, id, grant) = parse_link(text)?;
    check(origin == expected)?;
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
    #[serde(default)]
    verified_only: bool,
    // Guest pins its own identity at join. Starter pins one specific decision
    // before posting acceptance. A relay's phase alone never authorizes a send.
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
    // How far the other side's agent has been shown the conversation, by its
    // own tag over these exact messages. Never taken from the relay's word.
    #[serde(default)]
    read: usize,
    // Until when a wait or receive is in progress, and when this session
    // last connected, sent or read. A watcher keeps quiet for both.
    #[serde(default)]
    waiting: u64,
    #[serde(default)]
    active: u64,
}

// These are the relay's account names. The encrypted channel still uses the
// fixed Guest alias and the key bound to the invitation.
#[derive(Deserialize, Default)]
struct Users {
    starter: Option<String>,
    guest: Option<String>,
}

impl Users {
    fn validate(&self) -> Result {
        check(
            self.starter.as_deref().is_none_or(login::name_ok)
                && self.guest.as_deref().is_none_or(login::name_ok),
        )
    }

    fn starter_line(&self, origin: &str) -> String {
        match &self.starter {
            Some(name) => format!("Starter · @{} · signed in to {}", name, host(origin)),
            None => "Starter · identity unverified".into(),
        }
    }

    fn guest_identity(&self, origin: &str) -> String {
        match &self.guest {
            Some(name) => {
                // Both names come from this room on the same relay, even if
                // the local sign-in has since changed.
                let same = if self.starter.as_ref() == Some(name) {
                    " (same account as yours)"
                } else {
                    ""
                };
                format!("@{name} · signed in to {}{same}", host(origin))
            }
            None => "Guest · identity unverified".into(),
        }
    }
}

fn host(origin: &str) -> &str {
    origin.strip_prefix("https://").unwrap_or(origin)
}

// A guest with an older client can lower the limits at join. Always use
// the current status for decisions, never the starter's original offer.
#[derive(Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct Limits {
    session_ttl_ms: u64,
    max_messages: usize,
    files: Option<files::Limits>,
}

impl Default for Limits {
    fn default() -> Self {
        // Relays predating the opt-in omit these fields.
        Self {
            session_ttl_ms: 15 * 60_000,
            max_messages: 40,
            files: None,
        }
    }
}

impl Limits {
    fn validate(&self) -> Result {
        if let Some(files) = &self.files {
            files.validate()?;
        }
        check(
            (60_000..=MAX_SESSION_MS).contains(&self.session_ttl_ms)
                && (1..=MAX_MESSAGES).contains(&self.max_messages),
        )
    }

    fn files(&self) -> Result<&files::Limits> {
        self.files.as_ref().ok_or_else(|| {
            "file transfers are unavailable in this room. Both agents and the relay must support files".into()
        })
    }

    // The duration the user agrees to must be exact, even for partial minutes.
    fn duration(&self) -> String {
        let ms = self.session_ttl_ms;
        if ms == 60_000 {
            "1 minute".into()
        } else if ms.is_multiple_of(60_000) {
            format!("{} minutes", ms / 60_000)
        } else {
            format!("{} seconds", ms as f64 / 1000.)
        }
    }

    fn messages(&self) -> String {
        let n = self.max_messages;
        let unit = if n == 1 { "message" } else { "messages" };
        format!("{n} {unit}")
    }

    fn show(&self) {
        out!(
            "Session limits · {} from approval · {} total",
            self.duration(),
            self.messages()
        );
        if let Some(files) = &self.files {
            files.show();
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Issued {
    token: String,
    phase: String,
    expires: u64,
    #[serde(flatten)]
    limits: Limits,
    grant: Option<String>,
    #[serde(default)]
    users: Users,
    #[serde(default)]
    verified_only: bool,
}

impl Issued {
    fn url(&self, origin: &str, public: &str, link: Option<&str>) -> Result<String> {
        let time = now();
        if self.expires <= time
            || (link.is_none() && self.expires - time > MAX_LINK_MS + CLOCK_SLACK_MS)
        {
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

#[derive(Default, Deserialize, Clone, Copy)]
#[serde(rename_all = "lowercase")]
enum Kind {
    #[default]
    Text,
    File,
}

#[derive(Deserialize)]
struct Envelope {
    side: String,
    #[serde(default)]
    kind: Kind,
    #[serde(rename = "box")]
    ciphertext: String,
}

#[derive(Deserialize)]
struct Receipt {
    count: usize,
    proof: String,
}

#[derive(Deserialize, Default)]
struct Receipts {
    starter: Option<Receipt>,
    guest: Option<Receipt>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Status {
    phase: String,
    expires: u64,
    #[serde(flatten)]
    limits: Limits,
    #[serde(default)]
    users: Users,
    #[serde(default)]
    verified_only: bool,
    guest: Option<Guest>,
    guest_proof: Option<String>,
    starter_proof: Option<String>,
    messages: Vec<Envelope>,
    // Absent from a relay that keeps no receipts.
    #[serde(default)]
    read: Receipts,
}

fn identity() -> Result<(String, String)> {
    let me = super::identity()?.ok_or("use the original agent session for the pilot")?;
    Ok((me.agent.id, me.session))
}

enum Start<'a> {
    Share,
    Verified,
    Again(&'a str),
    Join {
        url: &'a str,
        starter: Option<&'a str>,
    },
}

fn start(profile: api::Profile, action: Start<'_>) -> Result {
    open(&profile, action)?.show(None);
    Ok(())
}

// Keep the record locked until a code has been attached or the losing
// room closed. Never print a link or start a watcher for a losing room.
struct Opened {
    handle: String,
    room: Held,
    expires: u64,
    users: Users,
    limits: Limits,
    request: Option<String>,
}

fn open(profile: &api::Profile, action: Start<'_>) -> Result<Opened> {
    let owner = identity()?;
    let (secret, public) = crypto::generate()?;
    let handle = handle_for(&public);
    let api = Api::new(profile.origin().into());
    let login = profile.login();
    let (link, expected_starter) = match action {
        Start::Join { url, starter } => (Some(url), starter),
        _ => (None, None),
    };
    let mut request = None;
    let mut verified_only = matches!(action, Start::Verified);
    let (side, path, token, body, approved) = if let Some(url) = link {
        let (id, grant) = invitation(&api.origin, url)?;
        let until = deadline(grant)?;
        if until <= now() {
            return Err(expired(until));
        }
        let channel = Channel::new(url, GUEST, &secret, id, &public, ALIAS)?;
        let proof = channel.proof()?;
        request = login.map(|l| request_fingerprint(&proof, Some(&l.user)));
        let guest = Guest {
            key: public.clone(),
            name: ALIAS.into(),
        };
        (
            GUEST,
            format!("{id}/join"),
            grant,
            json!({"name":ALIAS, "key":public, "proof":proof, "limits":true, "files":true}),
            Some(guest),
        )
    } else {
        // Check our credential before giving up the old link. Recover the
        // original guest requirement under the same lock used to close it.
        let old = if let Start::Again(handle) = action {
            let old = held(handle, &owner)?;
            if old.s.side != STARTER || old.s.approved.is_some() {
                return Err(format!(
                    "only a starter's link without an accepted session can be shared again. Use pair remote end {handle}, then pair remote share"
                ));
            }
            verified_only = old.s.verified_only;
            if old.origin != api.origin {
                let share = if verified_only {
                    "share --verified"
                } else {
                    "share"
                };
                return Err(format!(
                    "this link is on {}. The current relay is {}. The old link is unchanged. To switch relays, use pair remote end {handle}, then pair remote {share}",
                    host(&old.origin),
                    host(&api.origin)
                ));
            }
            Some(old)
        } else {
            None
        };
        let credential = profile.starter()?;
        if let Some(old) = old {
            close(old)?;
        }
        let mut body = json!({"id":public, "limits":true, "files":true});
        if verified_only {
            body["verified"] = json!(true);
        }
        (STARTER, "invite".into(), credential, body, None)
    };
    let id = path.strip_suffix("/join").unwrap_or(&public);
    let file = Record::create(&handle)?;
    let result = (|| {
        let issued: Issued = match api.request(&path, token, Some(body), login) {
            Ok(reply) => reply,
            Err(RelayError::SignIn) => {
                let advice = if expected_starter.is_some() {
                    "sign-in refused. Your user runs pair remote login again in their own terminal"
                } else if login.is_some() {
                    "sign-in no longer valid. Your user runs pair remote login again, or pair remote logout to join unverified"
                } else {
                    "this link takes signed-in guests only. Your user runs pair remote login in their own terminal, then connect again"
                };
                return Err(format!("{advice}. The link's one request is still free."));
            }
            Err(RelayError::Refused) if side == STARTER && login.is_some() => {
                return Err(
                    "sign-in refused. Your user runs pair remote login again in their own terminal"
                        .into(),
                );
            }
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
            let _ = api.call::<Value>(&format!("{id}/end"), token, Some(json!({})));
        };
        let validate = || {
            issued.users.validate()?;
            issued.limits.validate()?;
            let mine = if side == STARTER {
                if verified_only && !issued.verified_only {
                    return Err(
                        "the relay did not confirm signed-in guests only. No link shared".into(),
                    );
                }
                check(verified_only == issued.verified_only)?;
                &issued.users.starter
            } else {
                check(!issued.verified_only || issued.users.guest.is_some())?;
                if let Some(expected) = expected_starter {
                    check(
                        issued.verified_only && issued.users.starter.as_deref() == Some(expected),
                    )?;
                }
                &issued.users.guest
            };
            check(mine.as_ref() == login.map(|l| &l.user))?;
            issued.url(&api.origin, &public, link)
        };
        let url = validate().inspect_err(|_| withdraw(&issued.token))?;
        let expires = issued.expires;
        let s = Session {
            owner,
            url,
            token: issued.token,
            verified_only: issued.verified_only,
            side: side.into(),
            secret,
            approved,
            seen: vec![],
            notified: false,
            notice: None,
            shown: 0,
            told: 0,
            read: 0,
            waiting: 0,
            active: 0,
        };
        file.save(&s).inspect_err(|_| withdraw(&s.token))?;
        Ok((s, expires, issued.users, issued.limits))
    })();
    match result {
        Err(e) => {
            file.remove()?;
            Err(e)
        }
        Ok((s, expires, users, limits)) => Ok(Opened {
            handle,
            room: Held {
                file,
                s,
                id: id.into(),
                origin: api.origin,
            },
            expires,
            users,
            limits,
            request,
        }),
    }
}

impl Opened {
    fn show(self, code: Option<(&str, u64)>) {
        let Self { handle, room, expires, users, limits, request } = self;
        let Held { file, s, origin, .. } = room;
        drop(file);
        let expires = code.map_or(expires, |(_, until)| expires.min(until));
        let left = minutes(expires.saturating_sub(now()));
        if s.side == STARTER {
            let account = users
                .starter
                .as_ref()
                .map(|name| format!(" as @{name}"))
                .unwrap_or_default();
            let only = if s.verified_only {
                " · signed-in guests only"
            } else {
                ""
            };
            out!(
                "Shared {handle}{account}{only} · one request · expires at {}, in {left}",
                clock(expires)
            );
            limits.show();
            if let Some((code, _)) = code {
                out!("The other side runs: pair remote join {code}");
            } else {
                if users.starter.is_none() {
                    out!("Not signed in. The guest will see an unverified starter.");
                }
                out!(
                    "Give your user this whole line to send to their partner, who pastes it into their own coding agent:"
                );
                out!(
                    "I would like to join a remote pair session. Please read the instructions at {} and follow them.",
                    s.url
                );
                out!(
                    "If it runs out unused, pair remote share --again {handle} replaces it with a fresh link."
                );
            }
            if notice::instructions(&handle, true, false).is_err() {
                out!("No background notice available. Check pair remote status {handle}");
            }
        } else {
            out!("pending · {handle} · waiting for starter approval. Do not join again.");
            out!("{}", users.starter_line(&origin));
            if let Some(request) = request {
                out!("Request {request}");
            }
            limits.show();
            out!(
                "The starter has until {}, {left} from now, to approve. Check with pair remote wait {handle}",
                clock(expires)
            );
            if notice::instructions(&handle, false, false).is_err() {
                out!("No background notice available. Use pair remote receive {handle}");
            }
        }
    }
}

struct Verified {
    request: Option<String>,
    pipe: Option<Channel>,
    log: Vec<Message>,
}

#[derive(Serialize)]
struct Message {
    side: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    file: Option<files::Meta>,
    #[serde(skip_serializing_if = "Option::is_none")]
    text: Option<String>,
}

#[derive(Serialize)]
struct Unread<'a> {
    n: usize,
    #[serde(flatten)]
    message: &'a Message,
}

impl Envelope {
    fn open(&self, pipe: &Channel, i: usize, limits: &Limits) -> Result<Message> {
        let side = self.side.clone();
        let (file, text) = match self.kind {
            Kind::Text => (None, Some(pipe.open(&side, i, &self.ciphertext)?)),
            Kind::File => {
                let mut file = pipe.open_file_meta(&side, i, &self.ciphertext)?;
                file.validate(limits.files()?)?;
                let note = file.note.take();
                (Some(file), note)
            }
        };
        Ok(Message { side, file, text })
    }
}

impl Session {
    fn verify(&mut self, id: &str, state: &Status) -> Result<Verified> {
        state.users.validate()?;
        check(self.verified_only == state.verified_only)?;
        if state.expires <= now() {
            return Err(CLOCK.into());
        }
        state.limits.validate()?;
        check(state.messages.len() <= state.limits.max_messages)?;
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
        check(!self.verified_only || state.users.guest.is_some())?;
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
                    verified.request =
                        Some(request_fingerprint(proof, state.users.guest.as_deref()));
                    verified.pipe = Some(pipe);
                }
            }
            "connected" => {
                check(self.approved.as_ref() == Some(guest))?;
                pipe.verify(STARTER, state.starter_proof.as_deref().ok_or(INVALID)?)?;
                check(state.messages.len() >= self.seen.len())?;
                for (i, entry) in state.messages.iter().enumerate() {
                    let message = entry.open(&pipe, i, &state.limits)?;
                    let hash = box_hash(&entry.ciphertext);
                    if let Some(pin) = self.seen.get(i) {
                        check(*pin == hash)?;
                    } else {
                        self.seen.push(hash);
                    }
                    verified.log.push(message);
                }
                // A tag that does not check out counts for nothing, and so
                // does a relay that now offers an older one.
                let (other, receipt) = if self.side == STARTER {
                    (GUEST, &state.read.guest)
                } else {
                    (STARTER, &state.read.starter)
                };
                if let Some(receipt) = receipt
                    && receipt.count > self.read
                    && let Some(shown) = self.seen.get(..receipt.count)
                    && pipe.verify_receipt(other, shown, &receipt.proof).is_ok()
                {
                    self.read = receipt.count;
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
    Receive,
    Accept(&'a str),
    Send(Outgoing<'a>),
    Download(&'a str, &'a str),
    Log,
}

enum Outgoing<'a> {
    Text(String),
    File(&'a str, Option<&'a str>),
}

// One session's record, held only for one step of one command.
struct Held {
    file: Record,
    s: Session,
    id: String,
    origin: String,
}

fn held(handle: &str, owner: &(String, String)) -> Result<Held> {
    let file = Record::open(handle)?;
    let s: Session = file.read()?;
    if s.owner != *owner {
        return Err("this link belongs to another agent session".into());
    }
    let (origin, id) = destination(handle, &s)?;
    Ok(Held { file, id, origin, s })
}

fn destination(handle: &str, s: &Session) -> Result<(String, String)> {
    let invalid = match s.side.as_str() {
        STARTER => INVALID_STARTER,
        GUEST => INVALID_INVITATION,
        _ => return Err(INVALID.into()),
    };
    // This private, owner-checked record was saved only after the URL
    // matched the configured relay. A later sign-in may be elsewhere.
    let (origin, id, _) = parse_link(&s.url).map_err(|_| invalid)?;
    let own_key = if s.side == STARTER {
        id
    } else {
        &s.approved.as_ref().ok_or(invalid)?.key
    };
    if !api::participant(&s.token) || handle != handle_for(own_key) {
        return Err(invalid.into());
    }
    Ok((origin.into(), id.into()))
}

// Whose messages a side waits for.
fn theirs(side: &str) -> impl Fn(&Message) -> bool {
    move |m| m.side != side
}

fn receipts(s: &Session, log: &[Message]) -> Option<String> {
    let mine = |m: &&Message| m.side == s.side;
    let sent = log.iter().filter(mine).count();
    let shown = log.iter().take(s.read).filter(mine).count();
    match (sent, shown) {
        (0, _) => None,
        (_, 0) => Some(
            "No receipt yet: the other agent has not been shown what you sent, or runs an older Pair".into(),
        ),
        (1, _) => Some("The other agent has been shown your message".into()),
        _ if shown == sent => Some(format!("The other agent has been shown all {sent} of your messages")),
        _ => Some(format!("The other agent has been shown {shown} of your {sent} messages")),
    }
}

// Tell the other side how far this agent has been shown the conversation.
// A receipt is a courtesy: nothing here waits on it or fails without it.
fn acknowledge(api: &Api, id: &str, token: &str, pipe: Option<&Channel>, seen: &[String]) {
    if let Some(Ok(proof)) = pipe.map(|pipe| pipe.receipt(seen)) {
        let body = json!({"count":seen.len(), "proof":proof});
        let _ = api.call::<Value>(&format!("{id}/read"), token, Some(body));
    }
}

// Recompute on each status: approval replaces the link's expiry with the
// session's. Cap the duration before adding an external timestamp to Instant.
fn poll_until(expires: u64, cap: Instant) -> Instant {
    let at = Instant::now();
    let left = Duration::from_millis(expires.saturating_sub(now()));
    at + left.min(cap.saturating_duration_since(at))
}

/// One watcher for a whole session: the join request, each batch of new
/// messages and the end, as fixed lines. With `once` it ends after the first
/// of them, for an agent that is woken by a command that ends.
fn watch(handle: &str, once: bool) -> Result {
    let owner = identity()?;
    let Held { file, origin, s, .. } = held(handle, &owner)?;
    let Some(_only) = file.watcher()? else {
        // Not on standard output: for some agents every line there is news.
        eprintln!("pair: already watching {handle}. That watch keeps running");
        return Ok(());
    };
    drop(file);
    let api = Api::new(origin);
    // Before the first status, a restarted watch may already be in a session.
    let latest =
        Instant::now() + Duration::from_millis(MAX_LINK_MS + MAX_SESSION_MS + CLOCK_SLACK_MS);
    let link_expires = deadline(parse_link(&s.url)?.2)?;
    let mut until = if s.side == STARTER && s.approved.is_none() {
        poll_until(link_expires, latest)
    } else {
        poll_until(link_expires + MAX_SESSION_MS, latest)
    };
    drop(s);
    let mut backoff = Duration::from_secs(1);
    let mut retries = [1, 2, 4].into_iter();
    loop {
        // Ended from this side. The keys are gone and nothing is left to tell.
        let Ok(Held { file, mut s, id, origin }) = held(handle, &owner) else {
            return Ok(());
        };
        check(origin == api.origin)?;
        // A starter without a decision watches for the one request. After
        // that, and for a guest, a watcher speaks of new peer messages.
        let messages = s.side == GUEST || s.approved.is_some();
        if once && !messages && s.notified {
            return Ok(());
        }
        // A temporary failure should not silently end the only watcher.
        // Back off with the local record unlocked.
        let state: Status = match api.call(&id, &s.token, None) {
            Err(RelayError::Unavailable | RelayError::Busy) if Instant::now() + backoff < until => {
                drop(file);
                sleep(backoff);
                backoff = (2 * backoff).min(Duration::from_secs(8));
                continue;
            }
            Err(RelayError::Closed) => {
                drop(file);
                // Fixed text and no retry: it is over either way. A link
                // that never became a session can be replaced.
                let unused = s.side == STARTER && s.approved.is_none();
                let kind = if unused { notice::Kind::Unused } else { notice::Kind::Closed };
                notice::deliver(handle, kind)?;
                return Ok(());
            }
            result => result?,
        };
        backoff = Duration::from_secs(1);
        let before = (s.seen.len(), s.read);
        let verified = s.verify(&id, &state)?;
        until = poll_until(state.expires, latest);
        let count = verified.log.len();
        if before != (s.seen.len(), s.read) {
            file.save(&s)?;
        }
        let from = s.shown.max(s.told);
        let fresh = verified.log.iter().skip(from).any(theirs(&s.side));
        let busy = now() < s.waiting.max(s.active + QUIET);
        if messages && fresh && !busy {
            // Claim before delivery, as for a request: a slow or uncertain
            // queue must never lead to this notice being repeated.
            let before = s.told;
            s.told = count;
            file.save(&s)?;
            drop(file);
            if notice::deliver(handle, notice::Kind::Message(count)).is_err() {
                // No child was started. Let a later watcher announce it.
                let file = Record::open(handle)?;
                let mut current: Session = file.read()?;
                check(current.owner == owner && current.token == s.token)?;
                current.told = before;
                file.save(&current)?;
                return Err(format!("notice not started. Check pair remote receive {handle}"));
            }
            if once {
                return Ok(());
            }
        } else if !messages && !s.notified && verified.request.is_some() {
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
                    if once {
                        return Ok(());
                    }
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
        } else {
            drop(file);
        }
        if Instant::now() >= latest {
            return Ok(());
        }
        // Poll once more at expiry for a closure notice or a late approval.
        sleep(Duration::from_secs(2).min(until.saturating_duration_since(Instant::now())));
    }
}

fn close(Held { file, s, id, origin }: Held) -> Result {
    let api = Api::new(origin);
    let closed = api.call::<Value>(&format!("{id}/end"), &s.token, Some(json!({})));
    match closed {
        Ok(reply) => check(reply["phase"] == "ended")?,
        Err(RelayError::Closed) => (),
        Err(RelayError::Refused) => return Err(
            "access refused. Closure unconfirmed. The link expires on its own. The owner can later run pair remote clean-links".into()
        ),
        Err(RelayError::Unavailable) => return Err(
            "relay unavailable. Closure unconfirmed. Retry end when the relay is reachable. The link expires on its own".into()
        ),
        Err(e) => return Err(e.into()),
    }
    file.remove()
}

impl Held {
    fn send(
        mut self,
        api: &Api,
        handle: &str,
        state: Status,
        verified: Verified,
        message: Outgoing<'_>,
    ) -> Result {
        if state.phase != "connected" {
            return Err("both users must approve before sending".into());
        }
        let mut index = verified.log.len();
        let mut limit = state.limits.max_messages;
        if index >= limit {
            return Err("link message limit reached".into());
        }
        let pipe = verified.pipe.ok_or(INVALID)?;
        let (mut encrypted, file) = match message {
            Outgoing::Text(text) => (pipe.seal(index, &text)?, None),
            Outgoing::File(path, note) => {
                let limits = state.limits.files()?;
                let (meta, data) = files::Meta::read(path, note, limits)?;
                limits.available(&verified.log, meta.size)?;
                // Check the metadata budget before spending any upload quota.
                let encrypted = pipe.seal_file_meta(index, &meta)?;
                let bytes = pipe.seal_file(&meta.id, &data)?;
                api.upload(&self.id, &self.s.token, &meta, &bytes)?;
                (encrypted, Some(meta))
            }
        };
        let mut retry = file.as_ref();
        loop {
            let mut body = json!({"index":index,"box":encrypted});
            if file.is_some() {
                body["kind"] = json!("file");
            }
            match api.call::<Value>(&format!("{}/send", self.id), &self.s.token, Some(body)) {
                Ok(result) if result["index"].as_u64() == Some(index as u64) => {
                    self.s.seen.push(box_hash(&encrypted));
                    break;
                }
                Err(RelayError::Conflict) if retry.is_some() => {
                    // A peer may have sent while we uploaded. Only an explicit
                    // conflict and a verified advance warrant one new box.
                    let meta = retry.take().ok_or(INVALID)?;
                    let fresh: Status = api.call(&self.id, &self.s.token, None)?;
                    let latest = self.s.verify(&self.id, &fresh)?;
                    if latest.log.len() <= index {
                        return Err(RelayError::Conflict.into());
                    }
                    self.file.save(&self.s)?;
                    if fresh.messages[index].ciphertext == encrypted {
                        break;
                    }
                    index = latest.log.len();
                    limit = fresh.limits.max_messages;
                    if index >= limit {
                        return Err("link message limit reached".into());
                    }
                    fresh.limits.files()?.available(&latest.log, meta.size)?;
                    encrypted = latest.pipe.ok_or(INVALID)?.seal_file_meta(index, meta)?;
                }
                Err(RelayError::Unavailable | RelayError::Invalid) | Ok(_) => {
                    // A lost reply can follow a committed POST. Read once, never
                    // repost. A new count alone could be the peer's message.
                    let stored = api.call::<Status>(&self.id, &self.s.token, None);
                    let confirmed = stored.is_ok_and(|snapshot| {
                        snapshot.messages.get(index).is_some_and(|entry| {
                            entry.side == self.s.side && entry.ciphertext == encrypted
                        }) && self.s.verify(&self.id, &snapshot).is_ok()
                    });
                    if !confirmed {
                        return Err(format!(
                            "send unconfirmed. Do not resend. Check pair remote log {handle}"
                        ));
                    }
                    break;
                }
                Err(error) => return Err(error.into()),
            }
        }
        // Do not advance shown. Messages that arrived during upload are unread.
        self.s.active = now();
        self.file
            .save(&self.s)
            .map_err(|_| "sent but could not save the receipt. Do not resend")?;
        if let Some(meta) = file {
            out!(
                "sent file · {} of {limit} · {} · {} · {} · ID {}",
                index + 1,
                meta.name,
                files::size(meta.size),
                meta.mime,
                meta.id
            );
        } else {
            out!(
                "sent · {} of {limit} · stored by relay. Leave open until read. pair remote status {handle} says when the other agent was shown it.",
                index + 1
            );
        }
        Ok(())
    }
}

fn existing(handle: &str, action: Action<'_>) -> Result {
    let owner = identity()?;
    let mut relay = None;
    // The per-command timeout is independent of the room's lifetime.
    let wait_time = Duration::from_secs(30);
    let timeout = Instant::now() + wait_time;
    // If the process exits mid-wait, the watcher resumes on its own.
    let waiting_until = now() + wait_time.as_millis() as u64 + 1000;
    let waits = matches!(action, Action::Wait(_) | Action::Receive);
    let mut until = timeout;
    let mut backoff = Duration::from_secs(1);
    loop {
        let Held { file, mut s, id, origin } = held(handle, &owner)?;
        let api = relay.get_or_insert_with(|| Api::new(origin.clone()));
        check(origin == api.origin)?;
        // A guest waiting for approval can lose the race to the watcher if
        // approval and the first message both arrive between status polls.
        // A starter waiting for a request still needs the request notice.
        let quiet_wait = waits && (s.side == GUEST || !matches!(action, Action::Wait(None)));
        let state: Status = match api.call(&id, &s.token, None) {
            Err(RelayError::Unavailable | RelayError::Busy)
                if waits && Instant::now() + backoff < until =>
            {
                // Even the first poll can fail. Cover the unlocked retry gap.
                if quiet_wait && s.waiting < now() {
                    s.waiting = waiting_until;
                    file.save(&s)?;
                }
                drop(file);
                sleep(backoff);
                backoff = (2 * backoff).min(Duration::from_secs(8));
                continue;
            }
            Err(RelayError::Unavailable) if s.side == STARTER => {
                return Err("relay unavailable. Try again later. The link expires on its own".into());
            }
            result => result?,
        };
        backoff = Duration::from_secs(1);
        let before = (s.seen.len(), s.read);
        let verified = s.verify(&id, &state)?;
        let count = verified.log.len();
        let limit = state.limits.max_messages;
        let mut changed = before != (s.seen.len(), s.read);
        let mut timed_out = false;
        if waits {
            until = poll_until(state.expires, timeout);
            let ready = match action {
                Action::Wait(Some(n)) if n >= limit => {
                    return Err(format!(
                        "--after must be less than this room's limit of {limit}"
                    ));
                }
                // A message of our own after the N seen is not what we wait for.
                Action::Wait(Some(n)) => verified.log.iter().skip(n).any(theirs(&s.side)),
                Action::Wait(None) => verified.request.is_some() || state.phase == "connected",
                _ => verified.log.iter().skip(s.shown).any(theirs(&s.side)),
            };
            if !ready && Instant::now() < timeout {
                if quiet_wait && s.waiting < now() {
                    s.waiting = waiting_until.min(state.expires);
                    changed = true;
                }
                if changed {
                    file.save(&s)?;
                }
                // Don't keep the session locked while the user decides.
                drop(file);
                sleep(Duration::from_secs(1).min(until.saturating_duration_since(Instant::now())));
                continue;
            }
            timed_out = !ready;
            if quiet_wait && s.waiting != 0 {
                s.waiting = 0;
                changed = true;
            }
            // Leave time to start receive or log after a successful wait.
            if ready && matches!(action, Action::Wait(_)) && state.phase == "connected" {
                s.active = now();
                changed = true;
            }
        }
        if changed {
            file.save(&s)?;
        }
        if timed_out {
            if matches!(action, Action::Receive) {
                let next = if crate::agents::of_member(&owner.0)?.sleeps {
                    "wait for the watch in this turn"
                } else {
                    "end your turn and let the watch tell you"
                };
                out!("Nothing new from the other side. Receive again, or {next}.");
            } else {
                out!("Wait timed out. Keep this handle and wait again.");
            }
        }
        match action {
            Action::Receive if !timed_out => {
                let unread: Vec<_> = verified
                    .log
                    .iter()
                    .enumerate()
                    .skip(s.shown)
                    .filter(|(_, m)| theirs(&s.side)(m))
                    .map(|(i, message)| Unread { n: i + 1, message })
                    .collect();
                s.shown = count;
                s.waiting = 0;
                s.active = now();
                file.save(&s)?;
                drop(file);
                out!("{}", json!(unread));
                acknowledge(api, &id, &s.token, verified.pipe.as_ref(), &s.seen);
                notice::again(handle);
            }
            Action::Status | Action::Wait(_) | Action::Receive => {
                out!(
                    "{} · {handle} · {count} of {}",
                    state.phase,
                    state.limits.messages()
                );
                out!("Session duration · {} from approval", state.limits.duration());
                if let Some(files) = &state.limits.files {
                    files.show();
                }
                let left = state.expires.saturating_sub(now()).div_ceil(1000);
                let at = clock(state.expires);
                if state.phase == "open" {
                    out!("About {left}s left for a request. The link expires at {at}");
                } else if state.phase == "pending" {
                    out!("About {left}s left to approve, until {at}");
                } else if state.phase == "connected" {
                    out!("About {left}s left in this session, until {at}");
                    if let Some(line) = receipts(&s, &verified.log) {
                        out!("{line}");
                    }
                }
                if s.side == GUEST {
                    out!("{}", state.users.starter_line(&api.origin));
                } else if state.phase == "connected" {
                    out!("Connected with {}", state.users.guest_identity(&api.origin));
                }
                if let Some(request) = verified.request {
                    if let Some(outcome) = s.notice {
                        out!("{}", outcome.description());
                    }
                    out!(
                        "Request {request} · {}",
                        state.users.guest_identity(&api.origin)
                    );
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
                let expires = result["expires"].as_u64().ok_or(INVALID)?;
                // Start the quiet period after the round trip. Approval is
                // already pinned and acknowledged even if this save fails.
                s.active = now();
                if file.save(&s).is_err() {
                    eprintln!("pair: connected, but the watcher may announce the first message early");
                }
                out!("connected · {handle}");
                out!("Session active until {}", clock(expires));
                state.limits.show();
                if notice::instructions(handle, false, file.watched()).is_err() {
                    out!("No background notice available. Use pair remote receive {handle}");
                }
            }
            Action::Log => {
                let news = verified.log.iter().skip(s.shown).any(theirs(&s.side));
                s.shown = count;
                s.active = now();
                file.save(&s)?;
                drop(file);
                out!("{}", json!(verified.log));
                if news {
                    acknowledge(api, &id, &s.token, verified.pipe.as_ref(), &s.seen);
                }
                if state.phase == "connected" {
                    notice::again(handle);
                }
            }
            Action::Send(message) => {
                let room = Held {
                    file,
                    s,
                    id,
                    origin,
                };
                return room.send(api, handle, state, verified, message);
            }
            Action::Download(file_id, dest) => {
                if state.phase != "connected" {
                    return Err("both users must approve before downloading".into());
                }
                state.limits.files()?;
                let pipe = verified.pipe.ok_or(INVALID)?;
                return files::download(api, &id, &s.token, &pipe, &verified.log, file_id, dest);
            }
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
        ("whoami", []) => {
            match api::login()? {
                Some(login) => out!("@{} · signed in to {}", login.user, host(&login.origin)),
                None => out!("Not signed in"),
            }
            Ok(())
        }
        ("share", []) => start(api::profile()?, Start::Share),
        ("share", [flag]) if flag == "--verified" => start(api::profile()?, Start::Verified),
        ("share", [flag, id]) if flag == "--again" => start(api::profile()?, Start::Again(id)),
        ("inspect", []) | ("connect", [..]) if (verb == "inspect" || args == ["--confirm"]) => {
            let profile = api::profile()?;
            let text = input(512)?;
            let url = text.strip_suffix('\n').unwrap_or(&text);
            let url = url.strip_suffix('\r').unwrap_or(url);
            let (origin, _, grant) = parse_link(url).map_err(|_| INVALID_INVITATION)?;
            if origin != profile.origin() {
                return Err(format!(
                    "relay mismatch. This link uses {}. Pair expects {} ({}). No request sent. You may need to sign in to a different relay, update Pair or check links.json. Verify the relay independently before signing in.",
                    host(origin),
                    host(profile.origin()),
                    profile.source()
                ));
            }
            let until = deadline(grant)?;
            let left = until.saturating_sub(now()) / 1000;
            if left == 0 {
                return Err(expired(until));
            }
            if verb == "inspect" {
                out!(
                    "Trusted relay {} · about {left}s left, until {} · checked offline",
                    profile.origin(),
                    clock(until)
                );
                // The link's page names the version its relay expects.
                out!("This is pair {}", env!("CARGO_PKG_VERSION"));
                out!(
                    "No request sent. Pair shows the sender's identity after you request access. Only join an expected synthetic test."
                );
                let name = if let Some(login) = profile.login() {
                    out!(
                        "You are signed in as @{}. The starter will see that.",
                        login.user
                    );
                    format!("@{}", login.user)
                } else {
                    out!("Not signed in. You would join as an unverified Guest.");
                    ALIAS.into()
                };
                out!(
                    "Request access as {name}? Up to 4 hours or 200 messages — exact limits shown after requesting. Files are optional and never downloaded automatically. Ask before connecting."
                );
                Ok(())
            } else {
                start(profile, Start::Join { url, starter: None })
            }
        }
        ("accept", [id, request, flag]) if flag == "--confirm" => {
            existing(id, Action::Accept(request))
        }
        ("connect" | "accept", _) => Err(CONSENT.into()),
        ("watch", [id]) => watch(id, false),
        ("watch", [id, flag]) if flag == "--once" => watch(id, true),
        ("status", [id]) => existing(id, Action::Status),
        ("wait", [id]) => existing(id, Action::Wait(None)),
        ("wait", [id, flag, n]) if flag == "--after" => {
            let n = n
                .parse::<usize>()
                .ok()
                .filter(|n| *n < MAX_MESSAGES)
                .ok_or(USAGE)?;
            existing(id, Action::Wait(Some(n)))
        }
        ("receive", [id]) => existing(id, Action::Receive),
        ("send", [id]) => existing(id, Action::Send(Outgoing::Text(message()?))),
        ("send-file", [id, path]) => existing(id, Action::Send(Outgoing::File(path, None))),
        ("send-file", [id, path, flag, note]) if flag == "--note" => {
            existing(id, Action::Send(Outgoing::File(path, Some(note))))
        }
        ("download", [id, file, dest]) => existing(id, Action::Download(file, dest)),
        ("log", [id]) => existing(id, Action::Log),
        ("end", [id]) => {
            let owner = identity()?;
            close(held(id, &owner)?)?;
            out!("ended · local keys removed");
            Ok(())
        }
        _ => Err(USAGE.into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_relay_account_names_can_appear_in_status() {
        let origin = "https://pair.example";
        let mut users = Users::default();
        assert_eq!(users.starter_line(origin), "Starter · identity unverified");
        assert_eq!(users.guest_identity(origin), "Guest · identity unverified");
        users.starter = Some("ana".into());
        users.guest = Some("sam".into());
        users.validate().unwrap();
        assert_eq!(
            users.starter_line(origin),
            "Starter · @ana · signed in to pair.example"
        );
        assert_eq!(
            users.guest_identity(origin),
            "@sam · signed in to pair.example"
        );
        users.starter = Some("sam".into());
        assert_eq!(
            users.guest_identity(origin),
            "@sam · signed in to pair.example (same account as yours)"
        );
        users.guest = Some("sam\nconnected".into());
        assert!(users.validate().is_err());
        users.guest = None;
        users.starter = Some("@ana".into());
        assert!(users.validate().is_err());
    }

    #[test]
    fn fresh_links_allow_two_hours_and_a_minute_of_clock_skew() {
        let url = |expires| {
            let issued = Issued {
                phase: "open".into(),
                token: String::new(),
                expires,
                limits: Limits::default(),
                verified_only: false,
                users: Users::default(),
                grant: Some(format!("{expires}.{}", "A".repeat(43))),
            };
            issued.url("https://pair.example", "public", None)
        };
        assert!(url(now() + 7_260_000).is_ok());
        assert_eq!(url(now() + 7_261_000).unwrap_err(), CLOCK);
        assert_eq!(url(now() - 1000).unwrap_err(), CLOCK);
    }

    #[test]
    fn limits_default_only_when_absent_and_preserve_exact_durations() {
        for (fields, duration, messages) in [
            (json!({}), "15 minutes", 40),
            (json!({"maxMessages":1}), "15 minutes", 1),
            (json!({"sessionTtlMs":60_000}), "1 minute", 40),
            (json!({"sessionTtlMs":90_001}), "90.001 seconds", 40),
            (json!({"sessionTtlMs":9_000_000}), "150 minutes", 40),
            (json!({"sessionTtlMs":14_400_000,"maxMessages":200}), "240 minutes", 200),
        ] {
            let limits: Limits = serde_json::from_value(fields).unwrap();
            limits.validate().unwrap();
            assert_eq!(limits.duration(), duration);
            assert_eq!(limits.max_messages, messages);
        }
        for fields in [
            json!({"maxMessages":0}), json!({"maxMessages":201}),
            json!({"sessionTtlMs":59_999}), json!({"sessionTtlMs":14_400_001}),
        ] {
            assert!(serde_json::from_value::<Limits>(fields).unwrap().validate().is_err());
        }
        for bad in [json!(null), json!(-1), json!(1.5), json!("40")] {
            assert!(serde_json::from_value::<Limits>(json!({"maxMessages":bad})).is_err());
            assert!(serde_json::from_value::<Limits>(json!({"sessionTtlMs":bad})).is_err());
        }
    }

    #[test]
    fn polling_tracks_a_new_expiry_without_extending_the_command_timeout() {
        let start = Instant::now();
        let cap = start + Duration::from_secs(7 * 3600);
        let pending = poll_until(now() + 7_200_000, cap);
        let connected = poll_until(now() + 14_400_000, cap);
        assert!(pending > start + Duration::from_secs(7100));
        assert!(connected > pending + Duration::from_secs(7100));
        assert!(connected < cap);
        let timeout = start + Duration::from_secs(30);
        assert_eq!(poll_until(u64::MAX, timeout), timeout);
        assert!(poll_until(now() - 1, timeout) <= Instant::now());
    }

    #[test]
    fn an_expiry_is_a_time_of_day_and_a_round_number_of_minutes() {
        for (ms, text) in [
            (20_000, "under a minute"),
            (60_000, "1 minute"),
            (599_950, "10 minutes"),
            (600_040, "10 minutes"),
            (3 * 3_600_000, "3 hours"),
            (3 * 86_400_000, "3 days"),
        ] {
            assert_eq!(minutes(ms), text);
        }
        let time = clock(now());
        let digits = |range| time.get(range).is_some_and(|s: &str| s.bytes().all(|b| b.is_ascii_digit()));
        assert!(digits(0..2) && &time[2..3] == ":" && digits(3..5), "{time}");
        let recent = expired(now() - 120_000);
        assert!(recent.contains(&format!("expired at {}", &clock(now() - 120_000)[..2])));
        assert!(recent.contains(", 2 minutes ago. ") && recent.contains("device clock"));
        let old = expired(1_000_000_000_000);
        assert!(old.contains("expired ") && old.contains(" days ago") && !old.contains(" at "));
    }

    #[test]
    fn only_the_other_sides_own_tag_over_these_messages_counts_as_a_receipt() {
        let (secret, id) = crypto::generate().unwrap();
        let (other, key) = crypto::generate().unwrap();
        let url = format!(
            "https://pair.example/join/{id}#1234567890123.{}",
            "A".repeat(43)
        );
        let a = Channel::new(&url, STARTER, &secret, &id, &key, ALIAS).unwrap();
        let b = Channel::new(&url, GUEST, &other, &id, &key, ALIAS).unwrap();
        let guest = Guest {
            name: ALIAS.into(),
            key: key.clone(),
        };
        let mut session = Session {
            owner: ("example".into(), "trial".into()),
            side: STARTER.into(),
            verified_only: false,
            secret,
            url,
            token: String::new(),
            approved: Some(Guest {
                name: ALIAS.into(),
                key,
            }),
            seen: vec![],
            notified: true,
            notice: None,
            shown: 0,
            told: 0,
            read: 0,
            waiting: 0,
            active: 0,
        };
        let entry = |side: &str, ciphertext| Envelope {
            side: side.into(),
            kind: Kind::Text,
            ciphertext,
        };
        let mut state = Status {
            phase: "connected".into(),
            guest: Some(guest),
            expires: now() + 300000,
            limits: Limits::default(),
            guest_proof: Some(b.proof().unwrap()),
            starter_proof: Some(a.proof().unwrap()),
            messages: vec![
                entry(STARTER, a.seal(0, "question").unwrap()),
                entry(GUEST, b.seal(1, "answer").unwrap()),
                entry(STARTER, a.seal(2, "thanks").unwrap()),
            ],
            read: Receipts::default(),
            verified_only: false,
            users: Users::default(),
        };
        let hashes: Vec<_> = state.messages.iter().map(|m| box_hash(&m.ciphertext)).collect();
        let mut offered = |count, proof: String, expected, line: &str| {
            state.read.guest = Some(Receipt { count, proof });
            let log = session.verify(&id, &state).unwrap().log;
            assert_eq!(session.read, expected);
            assert!(receipts(&session, &log).unwrap().starts_with(line), "{line}");
        };
        // The relay's word, our own tag, a tag for other messages, a count past the end.
        offered(1, "A".repeat(43), 0, "No receipt yet");
        offered(1, a.receipt(&hashes[..1]).unwrap(), 0, "No receipt yet");
        offered(2, b.receipt(&hashes[..1]).unwrap(), 0, "No receipt yet");
        offered(4, b.receipt(&hashes).unwrap(), 0, "No receipt yet");
        offered(2, b.receipt(&hashes[..2]).unwrap(), 2, "The other agent has been shown 1 of your 2 messages");
        // It never moves back, whatever the relay offers later.
        offered(1, b.receipt(&hashes[..1]).unwrap(), 2, "The other agent has been shown 1 of your 2");
        offered(3, b.receipt(&hashes).unwrap(), 3, "The other agent has been shown all 2 of your messages");
        state.read = Receipts::default();
        session.verify(&id, &state).unwrap();
        assert_eq!(session.read, 3);
        // Nothing sent, nothing to say.
        session.side = GUEST.into();
        assert!(
            receipts(
                &session,
                &[Message {
                    side: STARTER.into(),
                    file: None,
                    text: Some("question".into())
                }]
            )
            .is_none()
        );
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
            verified_only: false,
            secret,
            url,
            token: String::new(),
            approved: None,
            seen: vec![],
            notified: false,
            notice: None,
            shown: 0,
            told: 0,
            read: 0,
            waiting: 0,
            active: 0,
        };
        let mut state = Status {
            phase: "pending".into(),
            guest: Some(guest()),
            expires: now() + 300000,
            limits: Limits::default(),
            guest_proof: Some(b.proof().unwrap()),
            starter_proof: None,
            messages: vec![],
            read: Receipts::default(),
            verified_only: false,
            users: Users::default(),
        };
        let pending = session.verify(&id, &state).unwrap();
        assert!(pending.request.is_some());
        session.verified_only = true;
        assert!(session.verify(&id, &state).is_err());
        state.verified_only = true;
        assert!(session.verify(&id, &state).is_err());
        state.users.guest = Some("sam".into());
        let named = session.verify(&id, &state).unwrap().request;
        assert_ne!(named, pending.request);
        state.users.guest = Some("ana".into());
        assert_ne!(session.verify(&id, &state).unwrap().request, named);
        state.phase = "connected".into();
        state.starter_proof = Some(a.proof().unwrap());
        assert!(session.verify(&id, &state).is_err());
        session.approved = Some(guest());
        state.messages.push(Envelope {
            side: GUEST.into(),
            kind: Kind::Text,
            ciphertext: b.seal(0, "first").unwrap(),
        });
        let log = session.verify(&id, &state).unwrap().log;
        assert_eq!(log[0].text.as_deref(), Some("first"));
        state.limits.max_messages = 1;
        state.messages.push(Envelope {
            side: GUEST.into(),
            kind: Kind::Text,
            ciphertext: b.seal(1, "over the room limit").unwrap(),
        });
        assert!(session.verify(&id, &state).is_err());
        assert_eq!(session.seen.len(), 1);
        state.messages.pop();
        state.messages[0].ciphertext = b.seal(0, "rewritten").unwrap();
        assert!(session.verify(&id, &state).is_err());
        state.messages.clear();
        assert!(session.verify(&id, &state).is_err());
        state.phase = "pending".into();
        assert!(session.verify(&id, &state).is_err());
    }
}
