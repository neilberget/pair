//! Run with cargo test --features link-local-tests --test cli remote::login.
//! Only a debug binary with that feature can trust this loopback origin.
use super::*;
use serde_json::{Value, json};
use std::{
    io::{BufRead, BufReader, Read},
    net::TcpListener,
};

fn answer(listener: &TcpListener, path: &str, status: u16, body: Value) -> Value {
    reply(
        listener,
        &format!("POST /oauth/{path}"),
        None,
        None,
        status,
        body,
    )
}

pub(super) fn reply(
    listener: &TcpListener,
    path: &str,
    bearer: Option<&str>,
    identity: Option<&str>,
    status: u16,
    body: Value,
) -> Value {
    let retry = if status == 429 {
        "Retry-After: 37\r\n"
    } else {
        ""
    };
    reply_headers(listener, path, bearer, identity, status, retry, body)
}

pub(super) fn reply_headers(
    listener: &TcpListener,
    path: &str,
    bearer: Option<&str>,
    identity: Option<&str>,
    status: u16,
    extra: &str,
    body: Value,
) -> Value {
    let Request {
        mut stream,
        target,
        bytes,
        ..
    } = request(listener, path, bearer, identity);
    assert_eq!(target, path);
    let text = body.to_string();
    write!(stream, "HTTP/1.1 {status} Test\r\n{extra}Content-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{text}", text.len()).unwrap();
    if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes).unwrap()
    }
}

pub(super) struct Request {
    pub stream: std::net::TcpStream,
    pub target: String,
    pub content_type: Option<String>,
    pub bytes: Vec<u8>,
}

pub(super) fn request(
    listener: &TcpListener,
    path: &str,
    bearer: Option<&str>,
    identity: Option<&str>,
) -> Request {
    let start = Instant::now();
    let stream = loop {
        match listener.accept() {
            Ok((stream, _)) => break stream,
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                assert!(
                    start.elapsed() < Duration::from_secs(12),
                    "no request for {path}"
                );
                thread::sleep(Duration::from_millis(10));
            }
            Err(e) => panic!("{e}"),
        }
    };
    stream.set_nonblocking(false).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(3)))
        .unwrap();
    let mut reader = BufReader::new(&stream);
    let mut lines = reader.by_ref().lines().map(Result::unwrap);
    let line = lines.next().unwrap();
    let target = line.strip_suffix(" HTTP/1.1").unwrap().to_owned();
    assert!(target.starts_with(path), "{target} instead of {path}");
    let mut content_type = None;
    let mut length = None;
    let mut auth = None;
    let mut account = None;
    let mut version = None;
    for line in lines.take_while(|s| !s.is_empty()) {
        let (header, value) = line.split_once(':').unwrap();
        let value = value.trim();
        match header.to_ascii_lowercase().as_str() {
            "authorization" => assert!(auth.replace(value.to_owned()).is_none()),
            "pair-identity" => assert!(account.replace(value.to_owned()).is_none()),
            "pair-version" => assert!(version.replace(value.to_owned()).is_none()),
            "origin" | "sec-fetch-site" => panic!("unexpected browser header {header}"),
            "content-type" => content_type = Some(value.to_owned()),
            "content-length" => length = Some(value.parse::<usize>().unwrap()),
            _ => (),
        }
    }
    assert_eq!(auth, bearer.map(|t| format!("Bearer {t}")));
    assert_eq!(account.as_deref(), identity);
    assert_eq!(version.as_deref(), Some(env!("CARGO_PKG_VERSION")));
    let mut bytes = vec![0; length.unwrap_or_default()];
    reader.read_exact(&mut bytes).unwrap();
    Request {
        stream,
        target,
        content_type,
        bytes,
    }
}

#[test]
fn device_login_polls_at_the_relays_pace_and_logout_always_removes_the_token() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let w = World::new();
    let (_master, slave) = terminal();
    let start = |args: &[&str]| {
        w.command(PLAIN, args)
            .stdin(slave.try_clone().unwrap())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap()
    };
    let finish = |child: Child| {
        let result = child.wait_with_output().unwrap();
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        let printed = String::from_utf8(result.stdout).unwrap();
        assert!(result.stderr.is_empty());
        for private in [
            "private-device",
            "private-token",
            "untrusted.example",
            "raw-error",
        ] {
            assert!(!printed.contains(private));
        }
        printed
    };
    let login = start(&["remote", "login", &origin]);
    let begin = Instant::now();
    let request = answer(
        &listener,
        "device",
        200,
        json!({
            "device_code":"private-device", "user_code":"ABCD-1234",
            "verification_uri":format!("{origin}/device"),
            "verification_uri_complete":"https://untrusted.example/device",
            "expires_in": 30, "interval":1
        }),
    );
    assert!((1..=32).contains(&request["label"].as_str().unwrap().len()));
    for (status, body) in [
        (400, json!({"error":"authorization_pending"})),
        (400, json!({"error":"slow_down"})),
        (200, json!({"access_token":"private-token","user":"sam"})),
    ] {
        assert_eq!(
            answer(&listener, "token", status, body),
            json!({"device_code":"private-device"})
        );
    }
    let printed = finish(login);
    assert!(begin.elapsed() >= Duration::from_secs(8));
    assert!(printed.contains(&format!("{origin}/device")) && printed.contains("ABCD-1234"));
    assert!(printed.contains("@sam"));
    assert_eq!(
        w.ok(CLAUDE, &["remote", "whoami"]),
        format!("@sam · signed in to {origin}\n")
    );
    let path = w.home.join(".config/pair/login.json");
    assert_eq!(mode(&path), 0o600);
    let saved = fs::read(&path).unwrap();
    assert_eq!(
        serde_json::from_slice::<Value>(&saved).unwrap(),
        json!({"origin":origin,"token":"private-token","user":"sam"})
    );
    for status in [200, 503] {
        if status == 503 {
            fs::write(&path, &saved).unwrap();
            fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        }
        let logout = start(&["remote", "logout"]);
        assert_eq!(
            answer(&listener, "revoke", status, json!({"error":"raw-error"})),
            json!({"token":"private-token"})
        );
        let printed = finish(logout);
        assert_eq!(printed.contains("relay confirmed"), status == 200);
        assert!(!path.exists());
        assert_eq!(w.ok(CLAUDE, &["remote", "whoami"]), "Not signed in\n");
    }
    // With no explicit origin the owner's profile wins over a build default.
    save(&w, "links", json!({"origin":origin}));
    let login = start(&["remote", "login"]);
    answer(&listener, "device", 403, json!({}));
    let result = login.wait_with_output().unwrap();
    assert!(!result.status.success());
    assert!(String::from_utf8_lossy(&result.stderr).contains("cannot start sign-in"));
    assert!(!path.exists());
}

pub(super) fn save(w: &World, name: &str, profile: Value) {
    let path = format!(".config/pair/{name}.json");
    w.put(&path, &profile.to_string());
    fs::set_permissions(w.home.join(path), fs::Permissions::from_mode(0o600)).unwrap();
}

// Use an agent that prints watch instructions rather than launching a watcher.
pub(super) fn agent(w: &World, args: &[&str], input: &str) -> Child {
    let mut child = w
        .command(CLAUDE, &["remote"])
        .args(args)
        .env("TZ", "UTC")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(input.as_bytes())
        .unwrap();
    child
}

pub(super) fn output(child: Child) -> String {
    let result = child.wait_with_output().unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    String::from_utf8(result.stdout).unwrap()
}

pub(super) fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64
}

#[test]
fn unsigned_share_and_bad_starter_records_give_starter_advice() {
    let relay = TcpListener::bind("127.0.0.1:0").unwrap();
    relay.set_nonblocking(true).unwrap();
    let origin = format!("http://{}", relay.local_addr().unwrap());
    let w = World::new();
    let key = "A".repeat(43);
    let expires = now_ms() + 600_000;
    let creator = format!("test.{expires}.{key}");
    save(&w, "links", json!({"origin":origin, "creator":creator}));
    let share = agent(&w, &["share"], "");
    let invite = reply(
        &relay,
        "POST /v2/invite",
        Some(&creator),
        None,
        201,
        json!({
            "phase":"open", "expires":expires, "token":format!("{key}.{key}"), "grant":format!("{expires}.{key}")
        }),
    );
    let text = output(share);
    assert!(text.contains("Not signed in. The guest will see an unverified starter."));
    let handle = text
        .strip_prefix("Shared ")
        .unwrap()
        .split_whitespace()
        .next()
        .unwrap();
    let path = w.state().join("links").join(format!("{handle}.json"));
    let record = fs::read_to_string(&path).unwrap();
    let id = invite["id"].as_str().unwrap();
    for (verb, route) in [
        ("status", format!("GET /v2/{id}")),
        ("end", format!("POST /v2/{id}/end")),
    ] {
        let child = agent(&w, &[verb, handle], "");
        reply(
            &relay,
            &route,
            Some(&format!("{key}.{key}")),
            None,
            503,
            json!({}),
        );
        let failure = child.wait_with_output().unwrap();
        assert!(!failure.status.success());
        assert!(String::from_utf8_lossy(&failure.stderr).contains("expires on its own"));
        assert_eq!(fs::read_to_string(&path).unwrap(), record);
    }
    fs::write(
        &path,
        record.replace(&origin, "https://user@another.example"),
    )
    .unwrap();
    for verb in ["status", "end"] {
        let result = w.run(CLAUDE, &["remote", verb, handle]);
        assert_ne!(result.code, 0);
        assert!(result.err.contains("starter") && result.err.contains("expires on its own"));
        assert!(!result.err.contains("request a fresh invitation") && !result.err.contains(&key));
        assert!(path.exists());
    }
}

#[test]
fn open_handles_keep_their_own_relay_and_credentials_after_switching_accounts() {
    let relay = TcpListener::bind("127.0.0.1:0").unwrap();
    relay.set_nonblocking(true).unwrap();
    let origin = format!("http://{}", relay.local_addr().unwrap());
    let starter = World::new();
    let guest = World::new();
    for w in [&starter, &guest] {
        save(
            w,
            "login",
            json!({"origin":origin, "user":"sam", "token":"first-login"}),
        );
    }
    let expires = now_ms() + 600_000;
    let key = "A".repeat(43);
    let grant = format!("{expires}.{key}");
    let a = format!("{key}.{key}");
    let b = format!("{}A.{key}", "B".repeat(42));
    let users = json!({"starter":"sam", "guest":"sam"});
    let share = agent(&starter, &["share", "--verified"], "");
    let invite = reply(
        &relay,
        "POST /v2/invite",
        Some("first-login"),
        None,
        201,
        json!({
            "token":a, "phase":"open", "expires":expires, "grant":grant,
            "users":{"starter":"sam"}, "verifiedOnly":true
        }),
    );
    assert_eq!(invite["verified"], true);
    assert_eq!(invite["limits"], true);
    let id = invite["id"].as_str().unwrap();
    let url = format!("{origin}/join/{id}#{grant}");
    let shared = output(share);
    assert!(shared.contains(&url) && !shared.contains("Not signed in"));
    // The relay accepts the opt-in but omits both fields on every response.
    let assumed = "15 minutes from approval · 40 messages total";
    assert!(shared.contains(assumed));
    let handle = shared.split_whitespace().nth(1).unwrap();
    // A syntactically valid URL cannot select a relay for either command.
    let untrusted = TcpListener::bind("127.0.0.1:0").unwrap();
    untrusted.set_nonblocking(true).unwrap();
    let other_origin = format!("http://{}", untrusted.local_addr().unwrap());
    let wrong = url.replace(&origin, &other_origin);
    for args in [&["inspect"][..], &["connect", "--confirm"]] {
        let result = agent(&guest, args, &wrong).wait_with_output().unwrap();
        assert!(!result.status.success() && result.stdout.is_empty());
        let error = String::from_utf8(result.stderr).unwrap();
        assert!(error.contains(&format!("This link uses {other_origin}.")));
        assert!(error.contains(&format!("Pair expects {origin} (login.json)")));
        for private in [id, &grant, "first-login", "@sam"] {
            assert!(!error.contains(private));
        }
        for listener in [&untrusted, &relay] {
            assert_eq!(
                listener.accept().unwrap_err().kind(),
                std::io::ErrorKind::WouldBlock
            );
        }
    }
    let connect = agent(&guest, &["connect", "--confirm"], &url);
    let join = reply(
        &relay,
        &format!("POST /v2/{id}/join"),
        Some(&grant),
        Some("first-login"),
        200,
        json!({
            "token":b,"phase":"pending","expires":expires,"users":users,"verifiedOnly":true
        }),
    );
    let joined = output(connect);
    assert_eq!(join["limits"], true);
    assert!(joined.contains(assumed));
    let other = joined.split_whitespace().nth(2).unwrap();
    let mut state = json!({
        "phase":"pending","expires":expires,"users":users,"verifiedOnly":true,
        "guest":{"key":join["key"], "name":join["name"]}, "guestProof":join["proof"], "messages":[]
    });

    // Neither a different sign-in nor an unreadable profile can reroute
    // a participant token or prevent an existing session from finishing.
    save(
        &starter,
        "login",
        json!({"origin":"https://new.example","user":"new","token":"new-login"}),
    );
    save(&guest, "login", json!({}));
    let again = starter.run(CLAUDE, &["remote", "share", "--again", handle]);
    assert_ne!(again.code, 0);
    assert!(again.err.contains(&origin) && again.err.contains("new.example"));
    assert!(again.err.contains(&format!("end {handle}")) && again.err.contains("share --verified"));
    let status = |token: &str, snapshot: &Value| {
        reply(
            &relay,
            &format!("GET /v2/{id}"),
            Some(token),
            None,
            200,
            snapshot.clone(),
        );
    };
    let post = |token: &str, action: &str, response| {
        reply(
            &relay,
            &format!("POST /v2/{id}/{action}"),
            Some(token),
            None,
            200,
            response,
        )
    };
    let watch = agent(&starter, &["watch", handle, "--once"], "");
    status(&a, &state);
    assert!(output(watch).contains("join request"));
    let check = agent(&starter, &["status", handle], "");
    status(&a, &state);
    let pending = output(check);
    assert!(pending.contains("0 of 40 messages") && pending.contains("15 minutes from approval"));
    let line = pending.lines().find(|s| s.starts_with("Request ")).unwrap();
    assert!(line.ends_with(&format!(
        "@sam · signed in to {origin} (same account as yours)"
    )));
    let request = line.split_whitespace().nth(1).unwrap();
    assert_eq!(request.len(), 16);
    assert!(request.bytes().all(|c| c.is_ascii_hexdigit()));
    assert!(joined.lines().any(|s| s == format!("Request {request}")));
    let accept = agent(&starter, &["accept", handle, request, "--confirm"], "");
    status(&a, &state);
    let until = now_ms() + 900_000;
    let accepted = post(&a, "accept", json!({"phase":"connected","expires":until}));
    let expected = format!(
        "until {:02}:{:02}",
        until / 3_600_000 % 24,
        until / 60_000 % 60
    );
    let connected = output(accept);
    assert!(connected.starts_with(&format!("connected · {handle}\n")));
    assert!(connected.contains(&expected));
    state["phase"] = json!("connected");
    state["starterProof"] = accepted["proof"].clone();
    state["expires"] = json!(until);
    let check = agent(&starter, &["status", handle], "");
    status(&a, &state);
    let connected = output(check);
    assert!(connected.contains(&format!(
        "Connected with @sam · signed in to {origin} (same account as yours)"
    )));
    assert!(!connected.contains("Request ") && !connected.contains("remote accept"));
    let wait = agent(&guest, &["wait", other], "");
    status(&b, &state);
    let waiting = output(wait);
    assert!(waiting.contains(&expected));
    assert!(waiting.contains("0 of 40 messages") && waiting.contains("15 minutes from approval"));
    assert!(waiting.contains(&format!("Starter · @sam · signed in to {origin}")));
    let too_far = agent(&guest, &["wait", other, "--after", "40"], "");
    status(&b, &state);
    let failure = too_far.wait_with_output().unwrap();
    assert!(!failure.status.success());
    assert!(String::from_utf8_lossy(&failure.stderr).contains("limit of 40"));
    let send = agent(&starter, &["send", handle], "hello");
    status(&a, &state);
    let sent = post(&a, "send", json!({"index":0}));
    assert!(output(send).contains("1 of 40 · stored by relay"));
    state["messages"] = json!([{"side":"starter","box":sent["box"]}]);
    let receive = agent(&guest, &["receive", other], "");
    status(&b, &state);
    post(&b, "read", json!({}));
    assert!(output(receive).contains("hello"));
    let log = agent(&starter, &["log", handle], "");
    status(&a, &state);
    assert!(output(log).contains("hello"));
    for (w, h, token) in [(&starter, handle, &a), (&guest, other, &b)] {
        let end = agent(w, &["end", h], "");
        post(token, "end", json!({"phase":"ended"}));
        assert!(output(end).contains("local keys removed"));
        assert!(!w.state().join("links").join(format!("{h}.json")).exists());
    }
}

#[test]
fn relay_upgrade_required_stops_cleanly_without_echoing_untrusted_text() {
    let relay = TcpListener::bind("127.0.0.1:0").unwrap();
    relay.set_nonblocking(true).unwrap();
    let origin = format!("http://{}", relay.local_addr().unwrap());
    let current = env!("CARGO_PKG_VERSION");
    let starter = World::new();
    let guest = World::new();
    let key = format!("CQ{}", "A".repeat(41));
    let expires = now_ms() + 600_000;
    let grant = format!("{expires}.{key}");
    let creator = format!("test.{grant}");
    save(
        &starter,
        "links",
        json!({"origin":origin,"creator":creator}),
    );
    save(&guest, "links", json!({"origin":origin}));

    // 426 on POST /v2/invite with valid Pair-Min-Version header.
    let share = agent(&starter, &["share"], "");
    reply_headers(
        &relay,
        "POST /v2/invite",
        Some(&creator),
        None,
        426,
        "Pair-Min-Version: 0.9.0\r\n",
        json!({"error":"Upgrade required","minVersion":"0.9.0"}),
    );
    let failure = share.wait_with_output().unwrap();
    assert!(!failure.status.success());
    let err = String::from_utf8(failure.stderr).unwrap();
    assert!(
        err.contains(&format!(
            "this relay requires pair 0.9.0 or later (you have {current}). Update Pair before trying again"
        )),
        "{err}"
    );
    assert_eq!(fs::read_dir(starter.state().join("links")).unwrap().count(), 0);

    // 426 on POST /v2/invite with missing or malformed Pair-Min-Version falls back safely.
    let fallback = format!(
        "this relay requires a newer version of pair (you have {current}). Update Pair before trying again"
    );
    for extra in ["", "Pair-Min-Version: v0.9.0; evil\r\n"] {
        let share = agent(&starter, &["share"], "");
        reply_headers(
            &relay,
            "POST /v2/invite",
            Some(&creator),
            None,
            426,
            extra,
            json!({"error":"untrusted-body-text"}),
        );
        let failure = share.wait_with_output().unwrap();
        assert!(!failure.status.success());
        let err = String::from_utf8(failure.stderr).unwrap();
        assert!(err.contains(&fallback), "{err}");
        assert!(!err.contains("untrusted-body-text") && !err.contains("evil"), "{err}");
    }

    // 426 on POST /v2/:id/join stops cleanly without claiming the join was unconfirmed.
    let url = format!("{origin}/join/{key}#{grant}");
    let connect = agent(&guest, &["connect", "--confirm"], &url);
    reply_headers(
        &relay,
        &format!("POST /v2/{key}/join"),
        Some(&grant),
        None,
        426,
        "Pair-Min-Version: 0.9.0-pilot.1\r\n",
        json!({"error":"Upgrade required","minVersion":"0.9.0-pilot.1"}),
    );
    let failure = connect.wait_with_output().unwrap();
    assert!(!failure.status.success());
    let err = String::from_utf8(failure.stderr).unwrap();
    assert!(
        err.contains(&format!(
            "this relay requires pair 0.9.0-pilot.1 or later (you have {current}). Update Pair before trying again"
        )),
        "{err}"
    );
    assert!(!err.contains("join unconfirmed"), "{err}");
    assert_eq!(fs::read_dir(guest.state().join("links")).unwrap().count(), 0);

    // 426 on POST /oauth/device stops login cleanly.
    let (_master, slave) = terminal();
    let login = starter
        .command(PLAIN, &["remote", "login", &origin])
        .stdin(slave)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    reply_headers(
        &relay,
        "POST /oauth/device",
        None,
        None,
        426,
        "Pair-Min-Version: 0.9.0\r\n",
        json!({"error":"Upgrade required","minVersion":"0.9.0"}),
    );
    let failure = login.wait_with_output().unwrap();
    assert!(!failure.status.success());
    let err = String::from_utf8(failure.stderr).unwrap();
    assert!(
        err.contains(&format!(
            "this relay requires pair 0.9.0 or later (you have {current}). Update Pair before trying again"
        )),
        "{err}"
    );
}
