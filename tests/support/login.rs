//! Run with cargo test --features link-local-tests --test cli remote::login.
//! Only a debug binary with that feature can trust this loopback origin.
use super::*;
use serde_json::{Value, json};
use std::{
    io::{BufRead, BufReader, Read},
    net::TcpListener,
};

fn answer(listener: &TcpListener, path: &str, status: u16, body: Value) -> Value {
    let start = Instant::now();
    let mut stream = loop {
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
    assert_eq!(
        lines.next().unwrap(),
        format!("POST /oauth/{path} HTTP/1.1")
    );
    let mut length = None;
    for line in lines.take_while(|s| !s.is_empty()) {
        let header = line.to_ascii_lowercase();
        assert!(!header.starts_with("authorization:") && !header.starts_with("pair-identity:"));
        if let Some(n) = header.strip_prefix("content-length:") {
            length = Some(n.trim().parse::<usize>().unwrap());
        }
    }
    let mut bytes = vec![0; length.unwrap()];
    reader.read_exact(&mut bytes).unwrap();
    let text = body.to_string();
    write!(stream, "HTTP/1.1 {status} Test\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{text}", text.len()).unwrap();
    serde_json::from_slice(&bytes).unwrap()
}

#[test]
fn device_login_polls_at_the_relays_pace_and_logout_always_removes_the_token() {
    if option_env!("PAIR_LINK_ORIGIN").is_some() {
        return;
    }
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
    }
}
