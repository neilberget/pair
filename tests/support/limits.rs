//! Two real clients, a loopback relay and a transcript larger than 256 KiB.
use super::{
    login::{agent, now_ms, output, reply, save},
    *,
};
use serde_json::{Value, json};
use std::net::TcpListener;

#[test]
fn room_limits_cover_replacement_links_long_sessions_and_full_size_messages() {
    let relay = TcpListener::bind("127.0.0.1:0").unwrap();
    relay.set_nonblocking(true).unwrap();
    let origin = format!("http://{}", relay.local_addr().unwrap());
    let starter = World::new();
    let guest = World::new();
    let key = "A".repeat(43);
    let expires = now_ms() + 7_200_000;
    let grant = format!("{expires}.{key}");
    let creator = format!("test.{grant}");
    let a = format!("{key}.{key}");
    let b = format!("{}A.{key}", "B".repeat(42));
    save(
        &starter,
        "links",
        json!({"origin":origin,"creator":creator}),
    );
    save(&guest, "links", json!({"origin":origin}));
    let invite = |child| {
        let body = reply(
            &relay,
            "POST /v2/invite",
            Some(&creator),
            None,
            201,
            json!({
                "phase":"open","token":a,"grant":grant,"expires":expires,
                "sessionTtlMs":9_000_000,"maxMessages":50
            }),
        );
        assert_eq!(body["limits"], true);
        let shared = output(child);
        assert!(shared.contains("150 minutes from approval · 50 messages total"));
        let handle = shared.split_whitespace().nth(1).unwrap().to_owned();
        (handle, body["id"].as_str().unwrap().to_owned())
    };
    let (old, first) = invite(agent(&starter, &["share"], ""));
    let again = agent(&starter, &["share", "--again", &old], "");
    reply(
        &relay,
        &format!("POST /v2/{first}/end"),
        Some(&a),
        None,
        200,
        json!({"phase":"ended"}),
    );
    let (handle, id) = invite(again);
    assert_ne!(first, id);
    let post = |token: &str, action: &str, body| {
        reply(
            &relay,
            &format!("POST /v2/{id}/{action}"),
            Some(token),
            None,
            200,
            body,
        )
    };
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
    let url = format!("{origin}/join/{id}#{grant}");
    let connect = agent(&guest, &["connect", "--confirm"], &url);
    let join = post(
        &grant,
        "join",
        json!({
            "phase":"pending","token":b,"expires":expires,
            "sessionTtlMs":9_000_000,"maxMessages":50
        }),
    );
    assert_eq!(join["limits"], true);
    let joined = output(connect);
    assert!(joined.contains("150 minutes from approval · 50 messages total"));
    let other = joined.split_whitespace().nth(2).unwrap();
    let mut state = json!({
        "phase":"pending","expires":expires,"sessionTtlMs":9_000_000,"maxMessages":50,
        "guest":{"key":join["key"],"name":join["name"]},"guestProof":join["proof"],"messages":[]
    });

    // An older guest can lower both limits. The starter must show what
    // status says even if it differs from the initial offer.
    let mut lowered = state.clone();
    lowered["sessionTtlMs"] = json!(900_000);
    lowered["maxMessages"] = json!(40);
    let status = agent(&starter, &["status", &handle], "");
    get(&a, &lowered);
    let pending = output(status);
    assert!(pending.contains("0 of 40 messages") && pending.contains("15 minutes from approval"));

    let status = agent(&starter, &["status", &handle], "");
    get(&a, &state);
    let pending = output(status);
    assert!(pending.contains("0 of 50 messages") && pending.contains("150 minutes from approval"));
    let request = pending
        .lines()
        .find_map(|s| s.strip_prefix("Request "))
        .unwrap()
        .split_whitespace()
        .next()
        .unwrap();
    let accept = agent(&starter, &["accept", &handle, request, "--confirm"], "");
    get(&a, &state);
    let until = now_ms() + 9_000_000;
    let accepted = post(&a, "accept", json!({"phase":"connected","expires":until}));
    assert!(output(accept).contains("150 minutes from approval · 50 messages total"));
    state["phase"] = json!("connected");
    state["starterProof"] = accepted["proof"].clone();
    state["expires"] = json!(until);

    let text = "x".repeat(4096);
    for index in 0..50 {
        let send = agent(&starter, &["send", &handle], &text);
        get(&a, &state);
        let sent = post(&a, "send", json!({"index":index}));
        assert_eq!(sent["index"], index);
        assert!(output(send).contains(&format!("{} of 50 · stored by relay", index + 1)));
        state["messages"]
            .as_array_mut()
            .unwrap()
            .push(json!({"side":"starter","box":sent["box"]}));
    }
    assert!(state.to_string().len() > 256 * 1024);
    let watch = agent(&guest, &["watch", other, "--once"], "");
    get(&b, &state);
    assert!(output(watch).contains("new message · 50 so far"));
    let wait = agent(&guest, &["wait", other, "--after", "49"], "");
    get(&b, &state);
    assert!(output(wait).contains("50 of 50 messages"));
    for (args, error) in [
        (&["wait", other, "--after", "50"][..], "limit of 50"),
        (&["send", other], "link message limit reached"),
    ] {
        let child = agent(&guest, args, "extra");
        get(&b, &state);
        let result = child.wait_with_output().unwrap();
        assert!(!result.status.success());
        assert!(String::from_utf8_lossy(&result.stderr).contains(error));
    }
    let receive = agent(&guest, &["receive", other], "");
    get(&b, &state);
    // Receive prints the transcript before acknowledging. Drain the pipe
    // while the relay waits for the receipt, even on small pipe buffers.
    let printed = thread::spawn(move || output(receive));
    let read = post(&b, "read", json!({"count":50}));
    assert_eq!(read["count"], 50);
    let messages: Vec<Value> = serde_json::from_str(&printed.join().unwrap()).unwrap();
    assert_eq!(messages.len(), 50);
    assert_eq!(messages[49]["text"], text);
    state["read"] = json!({"guest":read});
    let status = agent(&starter, &["status", &handle], "");
    get(&a, &state);
    assert!(output(status).contains("shown all 50 of your messages"));
}
