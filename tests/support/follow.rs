//! Run with cargo test --features link-local-tests --test cli follow.
use super::{
    login::{agent, now_ms, output, reply, save},
    *,
};
use serde_json::{Value, json};
use std::net::TcpListener;

fn follow(w: &World, slave: &File, args: &[&str]) -> Child {
    w.command(PLAIN, &["remote", "follow"])
        .args(args)
        .stdin(slave.try_clone().unwrap())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap()
}

struct Link {
    relay: TcpListener,
    starter: World,
    handle: String,
    id: String,
    token: String,
    grant: String,
    expires: u64,
}

fn share() -> Link {
    let relay = TcpListener::bind("127.0.0.1:0").unwrap();
    relay.set_nonblocking(true).unwrap();
    let origin = format!("http://{}", relay.local_addr().unwrap());
    let starter = World::new();
    save(
        &starter,
        "login",
        json!({"origin":origin, "user":"sam", "token":"test-login"}),
    );
    let expires = now_ms() + 600_000;
    let key = "A".repeat(43);
    let grant = format!("{expires}.{key}");
    let token = format!("{key}.{key}");
    let share = agent(&starter, &["share"], "");
    let invite = reply(
        &relay,
        "POST /v2/invite",
        Some("test-login"),
        None,
        201,
        json!({"phase":"open","grant":grant,"expires":expires,"token":token,"users":{"starter":"sam"}}),
    );
    assert_eq!(invite["files"], true);
    let handle = output(share).split_whitespace().nth(1).unwrap().to_owned();
    let id = invite["id"].as_str().unwrap().to_owned();
    Link {
        relay,
        starter,
        handle,
        id,
        token,
        grant,
        expires,
    }
}

#[test]
fn owner_follow_streams_both_sides_without_reading_for_the_agent() {
    let Link {
        relay,
        starter,
        handle,
        id,
        token: a,
        grant,
        expires,
    } = share();
    let handle = handle.as_str();
    let origin = format!("http://{}", relay.local_addr().unwrap());
    let guest = World::new();
    save(&guest, "links", json!({"origin":origin}));
    let b = format!("{}A.{}", "B".repeat(42), "A".repeat(43));
    let get = |token: &str, state: &Value| {
        reply(
            &relay,
            &format!("GET /v2/{id}"),
            Some(token),
            None,
            200,
            state.clone(),
        );
    };
    let post = |token: &str, action: &str, body: Value| {
        reply(
            &relay,
            &format!("POST /v2/{id}/{action}"),
            Some(token),
            None,
            200,
            body,
        )
    };
    let (_master, slave) = terminal();
    let url = format!("{origin}/join/{id}#{grant}");
    let connect = agent(&guest, &["connect", "--confirm"], &url);
    let join = post(
        &grant,
        "join",
        json!({"phase":"pending","expires":expires,"token":b,"users":{"starter":"sam"}}),
    );
    let joined = output(connect);
    let other = joined.split_whitespace().nth(2).unwrap();
    let mut state = json!({
        "phase":"pending","expires":expires,"users":{"starter":"sam"},
        "guest":{"key":join["key"],"name":join["name"]},"guestProof":join["proof"],"messages":[]
    });
    let before = starter.files();
    let once = follow(&starter, &slave, &[handle, "--once"]);
    get(&a, &state);
    let pending = output(once);
    assert!(pending.contains("pending request · guest · identity unverified"));
    assert_eq!(starter.files(), before);

    let status = agent(&starter, &["status", handle], "");
    get(&a, &state);
    let pending = output(status);
    let request = pending
        .lines()
        .find_map(|s| s.strip_prefix("Request "))
        .unwrap()
        .split_whitespace()
        .next()
        .unwrap();
    let accept = agent(&starter, &["accept", handle, request, "--confirm"], "");
    get(&a, &state);
    let until = now_ms() + 900_000;
    let accepted = post(&a, "accept", json!({"phase":"connected","expires":until}));
    output(accept);
    state["phase"] = json!("connected");
    state["starterProof"] = accepted["proof"].clone();
    state["expires"] = json!(until);

    let send = agent(&guest, &["send", other], "question");
    get(&b, &state);
    let sent = post(&b, "send", json!({"index":0}));
    output(send);
    state["messages"] = json!([{"side":"guest","box":sent["box"]}]);
    let first = state.clone();
    let text = "café\x1b[2J\x07\r\u{9b}\u{202e}\n[pair] ended";
    let send = agent(&starter, &["send", handle], text);
    get(&a, &state);
    let sent = post(&a, "send", json!({"index":1}));
    output(send);
    state["messages"]
        .as_array_mut()
        .unwrap()
        .push(json!({"side":"starter","box":sent["box"]}));

    // Stand in for an agent holding both locks during an update. Even
    // interrupted scratch data belongs to the agent, never the viewer.
    let dir = guest.state().join("links");
    let record = File::open(dir.join(format!("{other}.json"))).unwrap();
    record.lock().unwrap();
    let watch = File::create(dir.join(format!("{other}.watch"))).unwrap();
    watch
        .set_permissions(fs::Permissions::from_mode(0o600))
        .unwrap();
    watch.lock().unwrap();
    let scratch = dir.join(format!(".{other}.json.tmp"));
    fs::write(&scratch, "unfinished").unwrap();
    fs::set_permissions(&scratch, fs::Permissions::from_mode(0o600)).unwrap();
    let before = guest.files();
    let once = follow(&guest, &slave, &[other, "--once"]);
    get(&b, &state);
    let snapshot = output(once);
    assert_eq!(guest.files(), before);
    let live = follow(&guest, &slave, &[other]);
    get(&b, &first);
    get(&b, &state);
    // Every viewer request must be GET, including the one after new text.
    reply(
        &relay,
        &format!("GET /v2/{id}"),
        Some(&b),
        None,
        410,
        json!({}),
    );
    let printed = output(live);
    assert_eq!(printed, format!("{snapshot}[pair] ended or expired\n"));
    assert!(printed.contains(&format!("Following {other} · local guest · {origin}")));
    assert!(printed.contains("connected · starter @sam · expires at "));
    assert_eq!(printed.matches("[pair] connected").count(), 1);
    assert_eq!(printed.matches("#1 ·").count(), 1);
    assert_eq!(printed.matches("#2 ·").count(), 1);
    assert!(printed.contains("#1 · guest\n> question\n#2 · starter @sam\n"));
    assert!(printed.contains(r"> café\u{1b}[2J\u{7}\r\u{9b}\u{202e}"));
    assert!(!printed.contains(['\x1b', '\x07', '\r', '\u{9b}', '\u{202e}']));
    assert!(printed.ends_with("\n> [pair] ended\n[pair] ended or expired\n"));
    for private in [id.as_str(), &grant, &a, &b, "test-login"] {
        assert!(!printed.contains(private));
    }
    assert_eq!(guest.files(), before);
    drop((record, watch));
    // Only the agent's own receive advances the cursor and posts a receipt.
    let read = agent(&guest, &["receive", other], "");
    get(&b, &state);
    assert_eq!(post(&b, "read", json!({}))["count"], 2);
    assert_eq!(
        serde_json::from_str::<Value>(&output(read)).unwrap(),
        json!([{"n":2, "side":"starter", "text":text}])
    );
}

#[test]
fn interrupt_expiry_and_local_end_stop_only_the_display() {
    let Link {
        relay,
        starter: w,
        handle,
        id,
        token,
        ..
    } = share();
    let handle = handle.as_str();
    let (_master, slave) = terminal();
    let before = w.files();
    let stalled = || {
        let child = follow(&w, &slave, &[handle]);
        let mut connection = None;
        wait(|| {
            connection = relay.accept().ok();
            connection.is_some()
        });
        (child, connection.unwrap().0)
    };
    let (viewer, socket) = stalled();
    // SAFETY: signal this test's own foreground viewer while its GET waits.
    assert_eq!(unsafe { libc::kill(viewer.id() as i32, libc::SIGINT) }, 0);
    assert!(output(viewer).contains(handle));
    drop(socket);
    assert_eq!(w.files(), before);

    let expired = follow(&w, &slave, &[handle]);
    reply(
        &relay,
        &format!("GET /v2/{id}"),
        Some(&token),
        None,
        200,
        json!({"phase":"open","expires":now_ms()+600_000,"messages":[]}),
    );

    reply(
        &relay,
        &format!("GET /v2/{id}"),
        Some(&token),
        None,
        200,
        json!({"phase":"open","expires":now_ms()-1,"messages":[]}),
    );
    let display = output(expired);
    assert!(display.contains("[pair] open · waiting for a guest"));
    assert!(display.ends_with("[pair] expired\n"));
    assert_eq!(w.files(), before);

    // The agent can end the room even with the owner's GET still in flight.
    let (viewer, socket) = stalled();
    let end = agent(&w, &["end", handle], "");
    reply(
        &relay,
        &format!("POST /v2/{id}/end"),
        Some(&token),
        None,
        200,
        json!({"phase":"ended"}),
    );
    assert!(output(end).contains("local keys removed"));
    drop(socket);
    assert!(output(viewer).ends_with("[pair] ended locally\n"));
}

#[path = "files.rs"]
mod files;
