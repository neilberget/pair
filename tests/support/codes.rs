//! Exercise both code roles against a scripted loopback relay. Unexpected
//! POSTs (including a second join or an early invite) fail the next step.
use super::{
    login::{agent, now_ms, output, reply, reply_headers, save},
    *,
};
use serde_json::{Value, json};
use std::net::TcpListener;

const JOIN: &[&str] = &["join", "  bc-df ghJK "];
const CONFIRM: &[&str] = &["join", "BCDF-GHJK", "--confirm"];
const LOGIN: &str = "synthetic-login";

struct Relay {
    listener: TcpListener,
    origin: String,
    expires: u64,
    grant: String,
    token: String,
}

impl Relay {
    fn new() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let key = "A".repeat(43);
        let expires = now_ms() + 600_000;
        Self {
            listener,
            origin,
            expires,
            grant: format!("{expires}.{key}"),
            token: format!("{key}.{key}"),
        }
    }

    fn signed_in(&self, user: &str) -> World {
        let world = World::new();
        save(
            &world,
            "login",
            json!({"origin":self.origin, "user":user, "token":LOGIN}),
        );
        world
    }

    fn offer(&self) -> Value {
        json!({"code":"BCDF-GHJK","by":"ana","for":null,"role":"starter","expires":self.expires})
    }

    fn guest(&self, id: &str, starter: &str) -> Value {
        let mut offer = self.offer();
        offer["role"] = json!("guest");
        offer["starter"] = json!(starter);
        offer["link"] = json!(format!("{}/join/{id}#{}", self.origin, self.grant));
        offer
    }

    fn lookup(&self, status: u16, response: Value) {
        assert_eq!(
            reply(
                &self.listener,
                "GET /codes/BCDFGHJK",
                Some(LOGIN),
                None,
                status,
                response
            ),
            Value::Null
        );
    }

    fn invite(&self, user: &str) -> String {
        let body = reply(
            &self.listener,
            "POST /v2/invite",
            Some(LOGIN),
            None,
            201,
            json!({
                "phase":"open","grant":self.grant,"token":self.token,"expires":self.expires,
                "verifiedOnly":true,"users":{"starter":user},"sessionTtlMs":1_800_000,"maxMessages":75
            }),
        );
        let id = body["id"].as_str().unwrap();
        assert_eq!(id.len(), 43);
        assert_eq!(body, json!({"id":id,"verified":true,"limits":true,"files":true}));
        id.into()
    }

    fn attach(&self, id: &str, status: u16, response: Value) {
        assert_eq!(
            reply(
                &self.listener,
                "POST /codes/BCDFGHJK",
                Some(LOGIN),
                None,
                status,
                response
            ),
            json!({"id":id})
        );
    }

    fn end(&self, id: &str, status: u16) {
        assert_eq!(
            reply(
                &self.listener,
                &format!("POST /v2/{id}/end"),
                Some(&self.token),
                None,
                status,
                json!({"phase":"ended"})
            ),
            json!({})
        );
    }

    fn join(&self, id: &str, starter: &str, guest: &str) -> Value {
        let body = reply(
            &self.listener,
            &format!("POST /v2/{id}/join"),
            Some(&self.grant),
            Some(LOGIN),
            200,
            json!({
                "phase":"pending","token":self.token,"expires":self.expires,"verifiedOnly":true,
                "users":{"starter":starter,"guest":guest},"sessionTtlMs":1_800_000,"maxMessages":75
            }),
        );
        assert_eq!(body["limits"], true);
        assert_eq!(body["files"], true);
        assert_eq!(body["name"], "Guest");
        body
    }

    fn quiet(&self) {
        assert_eq!(
            self.listener.accept().unwrap_err().kind(),
            std::io::ErrorKind::WouldBlock
        );
    }
}

fn failed(child: Child, expected: &str) -> String {
    let result = child.wait_with_output().unwrap();
    let error = String::from_utf8(result.stderr).unwrap();
    assert!(!result.status.success() && result.stdout.is_empty());
    assert!(error.contains(expected), "{error}");
    for secret in [LOGIN, "/join/", "raw-error"] {
        assert!(!error.contains(secret));
    }
    error
}

fn preview(child: Child, relay: &Relay) {
    let text = output(child);
    for part in [
        "created by @ana",
        "for @sam",
        &relay.origin,
        "4 hours or 200 messages",
        "pair remote join BCDF-GHJK --confirm",
    ] {
        assert!(text.contains(part), "{text}");
    }
    assert!(!text.contains("watch") && !text.contains("/join/"));
    relay.quiet();
}

#[test]
fn own_code_starts_a_verified_room_and_both_people_see_the_same_request() {
    let relay = Relay::new();
    let starter = relay.signed_in("ana");
    let guest = relay.signed_in("sam");
    let mut offer = relay.offer();
    offer["for"] = json!("sam");
    let start = agent(&starter, JOIN, "");
    relay.lookup(200, offer.clone());
    let id = relay.invite("ana");
    relay.attach(&id, 200, offer);
    let shared = output(start);
    let handle = shared.split_whitespace().nth(1).unwrap();
    assert!(shared.starts_with("Shared l") && shared.contains("as @ana · signed-in guests only"));
    assert!(
        shared.contains("expires at")
            && shared.contains("30 minutes from approval · 75 messages total")
    );
    assert!(shared.contains("The other side runs: pair remote join BCDF-GHJK"));
    assert!(shared.contains(&format!("pair remote watch {handle}")));
    for hidden in ["/join/", "share --again", LOGIN, &relay.grant, &id] {
        assert!(!shared.contains(hidden));
    }
    let mut offer = relay.guest(&id, "ana");
    offer["for"] = json!("sam");
    // Even explicit confirmation cannot request access from the waiting session.
    let repeat = agent(&starter, CONFIRM, "");
    relay.lookup(200, offer.clone());
    assert!(failed(repeat, "already waiting").contains(handle));
    relay.quiet();

    let lookup = agent(&guest, JOIN, "");
    relay.lookup(200, offer.clone());
    preview(lookup, &relay);
    assert!(!guest.state().join("links").exists());
    let connect = agent(&guest, CONFIRM, "");
    relay.lookup(200, offer);
    let join = relay.join(&id, "ana", "sam");
    let pending = output(connect);
    assert!(pending.contains(&format!("Starter · @ana · signed in to {}", relay.origin)));
    assert!(pending.contains("30 minutes from approval · 75 messages total"));
    assert!(pending.contains("pair remote wait") && pending.contains("pair remote watch"));
    let request = pending
        .lines()
        .find_map(|s| s.strip_prefix("Request "))
        .unwrap();
    assert_eq!(request.len(), 16);
    assert!(request.bytes().all(|c| c.is_ascii_hexdigit()));
    for hidden in [
        LOGIN,
        "/join/",
        &relay.grant,
        join["proof"].as_str().unwrap(),
    ] {
        assert!(!pending.contains(hidden));
    }
    let status = agent(&starter, &["status", handle], "");
    reply(
        &relay.listener,
        &format!("GET /v2/{id}"),
        Some(&relay.token),
        None,
        200,
        json!({
            "phase":"pending","expires":relay.expires,"verifiedOnly":true,
            "users":{"starter":"ana","guest":"sam"},"messages":[],
            "guest":{"name":join["name"],"key":join["key"]},"guestProof":join["proof"]
        }),
    );
    assert!(output(status).contains(&format!(
        "Request {request} · @sam · signed in to {}",
        relay.origin
    )));
}

#[test]
fn another_creators_code_requires_consent_even_to_start() {
    let relay = Relay::new();
    let w = relay.signed_in("sam");
    let mut offer = relay.offer();
    offer["for"] = json!("sam");
    let check = agent(&w, JOIN, "");
    relay.lookup(200, offer.clone());
    preview(check, &relay);
    assert!(!w.state().join("links").exists());
    let start = agent(&w, CONFIRM, "");
    relay.lookup(200, offer.clone());
    let id = relay.invite("sam");
    relay.attach(&id, 200, offer);
    assert!(output(start).contains("as @sam · signed-in guests only"));
}

// A different room's well-formed public key for a simulated race winner.
fn other_id() -> String {
    format!("CQ{}", "A".repeat(41))
}

#[test]
fn own_code_joins_automatically_only_if_the_waiting_starter_is_also_me() {
    let relay = Relay::new();
    let w = relay.signed_in("ana");
    let id = other_id();
    let check = agent(&w, JOIN, "");
    relay.lookup(200, relay.guest(&id, "sam"));
    let text = output(check);
    assert!(text.contains("Started by @sam") && text.contains("--confirm"));
    assert!(!w.state().join("links").exists());
    relay.quiet();

    let check = agent(&w, JOIN, "");
    let mut offer = relay.guest(&id, "ana");
    offer["by"] = json!("sam");
    relay.lookup(200, offer);
    let text = output(check);
    assert!(text.contains("created by @sam") && text.contains("--confirm"));
    relay.quiet();

    let join = agent(&w, JOIN, "");
    relay.lookup(200, relay.guest(&id, "ana"));
    relay.join(&id, "ana", "ana");
    assert!(output(join).contains("Starter · @ana"));
}

#[test]
fn another_session_in_the_same_home_can_join_the_waiting_room() {
    let relay = Relay::new();
    let w = relay.signed_in("ana");
    let start = agent(&w, JOIN, "");
    relay.lookup(200, relay.offer());
    let id = relay.invite("ana");
    relay.attach(&id, 200, relay.offer());
    let shared = output(start);
    let handle = shared.split_whitespace().nth(1).unwrap();

    let other = w
        .command(GROK, &["remote", "join", "BCDF-GHJK"])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    relay.lookup(200, relay.guest(&id, "ana"));
    relay.join(&id, "ana", "ana");
    let pending = output(other);
    assert!(pending.contains("Starter · @ana") && pending.contains("Request "));
    assert!(!pending.contains(handle));
    assert_eq!(fs::read_dir(w.state().join("links")).unwrap().count(), 2);
}

#[test]
fn attach_race_ends_only_the_losing_room_then_rechecks_consent() {
    for (winner, args, should_join) in [
        ("sam", JOIN, false),
        ("sam", CONFIRM, true),
        ("ana", JOIN, true),
    ] {
        let relay = Relay::new();
        let w = relay.signed_in("ana");
        let id = other_id();
        let start = agent(&w, args, "");
        relay.lookup(200, relay.offer());
        let loser = relay.invite("ana");
        let mut race = relay.guest(&id, winner);
        race["error"] = json!("started");
        relay.attach(&loser, 409, race);
        relay.end(&loser, 200);
        if should_join {
            relay.join(&id, winner, "ana");
        }
        let text = output(start);
        assert!(!text.contains("Shared") && !text.contains("/join/"));
        if should_join {
            assert!(text.contains(&format!("Starter · @{winner}")) && text.contains("Request "));
        } else {
            assert!(
                text.contains("Started by @sam")
                    && text.contains("pair remote join BCDF-GHJK --confirm")
            );
            assert!(!text.contains("watch"));
        }
        assert_eq!(
            fs::read_dir(w.state().join("links")).unwrap().count(),
            usize::from(should_join)
        );
        relay.quiet();
    }
}

#[test]
fn failed_closure_keeps_the_starter_handle_and_stops_even_with_consent() {
    let relay = Relay::new();
    let w = relay.signed_in("ana");
    let start = agent(&w, CONFIRM, "");
    relay.lookup(200, relay.offer());
    let loser = relay.invite("ana");
    let mut race = relay.guest(&other_id(), "sam");
    race["error"] = json!("started");
    relay.attach(&loser, 409, race);
    relay.end(&loser, 503);
    let err = failed(start, "Closure unconfirmed");
    let handle = err.split_once("pair remote end ").unwrap().1.trim();
    assert!(
        w.state()
            .join("links")
            .join(format!("{handle}.json"))
            .exists()
    );
    relay.quiet();
}

#[test]
fn an_inconsistent_attach_reply_cannot_publish_a_room_or_switch_to_guest() {
    let relay = Relay::new();
    let w = relay.signed_in("ana");
    let mut different = relay.offer();
    different["by"] = json!("sam");
    let mut missing_link = relay.offer();
    missing_link["error"] = json!("started");
    for (status, body) in [
        (200, different),
        (200, relay.guest(&other_id(), "ana")),
        (409, missing_link),
    ] {
        let start = agent(&w, CONFIRM, "");
        relay.lookup(200, relay.offer());
        let id = relay.invite("ana");
        relay.attach(&id, status, body);
        relay.end(&id, 200);
        failed(start, "invalid session code response");
        assert_eq!(fs::read_dir(w.state().join("links")).unwrap().count(), 0);
        relay.quiet();
    }
}

#[test]
fn lookup_and_attach_errors_are_actionable_and_leave_no_room() {
    let relay = Relay::new();
    let w = relay.signed_in("ana");
    for (status, kind, expected) in [
        (409, "busy", "request is already waiting"),
        (409, "waiting", "already waiting for a guest"),
        (404, "not_found", "code not found"),
        (401, "invalid_token", "pair remote login"),
        (429, "too_many_attempts", "in 37 seconds"),
        (503, "unavailable", "temporarily unavailable"),
        (405, "method_not_allowed", "does not support session codes"),
        (400, "invalid_request", "refused to attach"),
        (409, "started", "invalid session code response"),
    ] {
        let body = json!({"error":kind, "description":"raw-error"});
        let get = agent(&w, JOIN, "");
        relay.lookup(status, body.clone());
        failed(get, expected);
        relay.quiet();

        let attach = agent(&w, JOIN, "");
        relay.lookup(200, relay.offer());
        let id = relay.invite("ana");
        relay.attach(&id, status, body);
        relay.end(&id, 200);
        failed(attach, expected);
        assert_eq!(fs::read_dir(w.state().join("links")).unwrap().count(), 0);
        relay.quiet();
    }
}

#[test]
fn malformed_relay_data_cannot_change_the_code_show_arbitrary_text_or_redirect_a_join() {
    let relay = Relay::new();
    let other = Relay::new();
    let w = relay.signed_in("ana");
    let id = other_id();
    let other_url = other.guest(&id, "ana")["link"].clone();
    for (field, value) in [
        ("link", other_url),
        ("link", json!(format!("{}/join/{id}#bad", relay.origin))),
        ("code", json!("BCDF-GHJ2")),
        ("by", json!("ana\nraw-error")),
        ("for", json!("raw-error/")),
        ("starter", json!("ana\nraw-error")),
        ("starter", Value::Null),
        ("role", json!("unknown")),
    ] {
        let mut offer = relay.guest(&id, "ana");
        offer[field] = value;
        for args in [JOIN, CONFIRM] {
            let join = agent(&w, args, "");
            relay.lookup(200, offer.clone());
            failed(join, "invalid");
            relay.quiet();
            other.quiet();
        }
    }
    assert!(!w.state().join("links").exists());
}

#[test]
fn a_code_join_rejects_an_unexpected_starter_and_withdraws_the_request() {
    let relay = Relay::new();
    let w = relay.signed_in("ana");
    let id = other_id();
    let connect = agent(&w, JOIN, "");
    relay.lookup(200, relay.guest(&id, "ana"));
    relay.join(&id, "sam", "ana");
    relay.end(&id, 200);
    failed(connect, "invalid or changed");
    assert_eq!(fs::read_dir(w.state().join("links")).unwrap().count(), 0);
}

#[test]
fn code_lookup_and_attach_handle_upgrade_required_cleanly() {
    let relay = Relay::new();
    let w = relay.signed_in("ana");
    let current = env!("CARGO_PKG_VERSION");

    // 426 on GET /codes/:code with valid Pair-Min-Version header.
    let get = agent(&w, JOIN, "");
    reply_headers(
        &relay.listener,
        "GET /codes/BCDFGHJK",
        Some(LOGIN),
        None,
        426,
        "Pair-Min-Version: 0.9.0\r\n",
        json!({"error":"Upgrade required","minVersion":"0.9.0","description":"raw-error"}),
    );
    failed(
        get,
        &format!(
            "this relay requires pair 0.9.0 or later (you have {current}). Update Pair before trying again"
        ),
    );
    relay.quiet();

    // 426 on GET /codes/:code with malformed Pair-Min-Version falls back without echoing untrusted text.
    let get = agent(&w, JOIN, "");
    reply_headers(
        &relay.listener,
        "GET /codes/BCDFGHJK",
        Some(LOGIN),
        None,
        426,
        "Pair-Min-Version: v0.9.0\r\n",
        json!({"error":"raw-error"}),
    );
    failed(
        get,
        &format!(
            "this relay requires a newer version of pair (you have {current}). Update Pair before trying again"
        ),
    );
    relay.quiet();

    // 426 on POST /codes/:code closes the newly opened room and leaves no local state.
    let attach = agent(&w, JOIN, "");
    relay.lookup(200, relay.offer());
    let id = relay.invite("ana");
    reply_headers(
        &relay.listener,
        "POST /codes/BCDFGHJK",
        Some(LOGIN),
        None,
        426,
        "Pair-Min-Version: 0.9.0\r\n",
        json!({"error":"raw-error"}),
    );
    relay.end(&id, 200);
    failed(
        attach,
        &format!(
            "this relay requires pair 0.9.0 or later (you have {current}). Update Pair before trying again"
        ),
    );
    assert_eq!(fs::read_dir(w.state().join("links")).unwrap().count(), 0);
    relay.quiet();
}
