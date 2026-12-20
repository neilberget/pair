//! The actual CLI in two temporary homes. Only this loopback fixture sees
//! requests. An unexpected POST, second upload or automatic GET fails the test.
use super::*;
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD as B64};
use std::os::unix::fs::symlink;

struct Room {
    link: Link,
    guest: World,
    other: String,
    token: String,
    state: Value,
}

fn refused(child: Child, why: &str) {
    let result = child.wait_with_output().unwrap();
    let error = String::from_utf8_lossy(&result.stderr);
    assert!(!result.status.success() && error.contains(why), "{error}");
}

impl Room {
    fn new() -> Self {
        let link = share();
        let guest = World::new();
        let origin = format!("http://{}", link.relay.local_addr().unwrap());
        save(&guest, "links", json!({"origin":origin}));
        let token = format!("{}A.{}", "B".repeat(42), "A".repeat(43));
        let url = format!("{origin}/join/{}#{}", link.id, link.grant);
        let connect = agent(&guest, &["connect", "--confirm"], &url);
        let files = json!({"maxFileBytes":10485760,"maxTotalBytes":52428800,"maxFiles":20});
        let join = reply(
            &link.relay,
            &format!("POST /v2/{}/join", link.id),
            Some(&link.grant),
            None,
            200,
            json!({"phase":"pending","expires":link.expires,"token":token,"files":files}),
        );
        assert_eq!(join["files"], true);
        let joined = output(connect);
        assert!(joined.contains("10 MiB each"));
        let other = joined.split_whitespace().nth(2).unwrap().to_owned();
        let state = json!({
            "phase":"pending","expires":link.expires,"files":files,
            "guest":{"key":join["key"],"name":join["name"]},"guestProof":join["proof"],"messages":[]
        });
        Self {
            link,
            guest,
            other,
            token,
            state,
        }
    }

    fn get(&self, token: &str, state: &Value) {
        reply(
            &self.link.relay,
            &format!("GET /v2/{}", self.link.id),
            Some(token),
            None,
            200,
            state.clone(),
        );
    }

    fn starter(&self, args: &[&str], text: &str) -> Child {
        let child = agent(&self.link.starter, args, text);
        self.get(&self.link.token, &self.state);
        child
    }

    fn guest(&self, args: &[&str]) -> Child {
        let child = agent(&self.guest, args, "");
        self.get(&self.token, &self.state);
        child
    }

    fn post(&self, token: &str, verb: &str, status: u16, body: Value) -> Value {
        reply(
            &self.link.relay,
            &format!("POST /v2/{}/{verb}", self.link.id),
            Some(token),
            None,
            status,
            body,
        )
    }

    fn accept(&mut self) {
        let status = output(self.starter(&["status", &self.link.handle], ""));
        assert!(status.contains("10 MiB each · 50 MiB total · 20 files"));
        let request = status
            .lines()
            .find_map(|s| s.strip_prefix("Request "))
            .unwrap()
            .split_whitespace()
            .next()
            .unwrap();
        let accept = self.starter(&["accept", &self.link.handle, request, "--confirm"], "");
        let accepted = self.post(
            &self.link.token,
            "accept",
            200,
            json!({"phase":"connected","expires":self.link.expires}),
        );
        output(accept);
        self.state["phase"] = json!("connected");
        self.state["starterProof"] = accepted["proof"].clone();
    }

    fn upload(&self, token: &str, data: &[u8]) -> (String, Vec<u8>) {
        let path = format!("POST /v2/{}/files/", self.link.id);
        let mut req = login::request(&self.link.relay, &path, Some(token), None);
        let id = req.target.strip_prefix(&path).unwrap();
        assert_eq!(B64.decode(id).unwrap().len(), 32);
        assert_eq!(
            req.content_type.as_deref(),
            Some("application/octet-stream")
        );
        assert_eq!(req.bytes.len(), data.len() + 28);
        assert_ne!(&req.bytes[28..], data);
        let body = json!({"id":id,"size":data.len()}).to_string();
        write!(req.stream, "HTTP/1.1 201 Created\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
        (id.into(), req.bytes)
    }

    fn download(&self, id: &str, data: &[u8], dest: &str) -> Child {
        let child = self.starter(&["download", &self.link.handle, id, dest], "");
        let path = format!("GET /v2/{}/files/{id}", self.link.id);
        let mut req = login::request(&self.link.relay, &path, Some(&self.link.token), None);
        assert_eq!(req.target, path);
        assert!(req.bytes.is_empty());
        write!(req.stream, "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", data.len()).unwrap();
        req.stream.write_all(data).unwrap();
        child
    }
}

#[test]
fn watch_leaves_the_first_file_for_receive_after_approval() {
    let mut r = Room::new();
    let pending = r.state.clone();
    let record = |w: &World, handle: &str| {
        let path = w.state().join("links").join(format!("{handle}.json"));
        serde_json::from_slice::<Value>(&fs::read(path).unwrap()).unwrap()
    };
    r.accept();
    assert!(
        record(&r.link.starter, &r.link.handle)["active"]
            .as_u64()
            .unwrap()
            > 0
    );

    // Give the guest two pending snapshots. By the second GET the first
    // poll has released the lock and the watcher could see a new message.
    let wait = agent(&r.guest, &["wait", &r.other], "");
    r.get(&r.token, &pending);
    r.get(&r.token, &pending);
    assert!(record(&r.guest, &r.other)["waiting"].as_u64().unwrap() > now_ms());
    r.get(&r.token, &r.state);
    assert!(output(wait).contains("connected"));
    let guest = record(&r.guest, &r.other);
    assert_eq!(guest["waiting"], 0);
    assert!(guest["active"].as_u64().unwrap() > 0);

    // Let the watcher poll before the agent can start its first receive.
    r.link.starter.put("first.txt", "hello");
    let send = r.starter(&["send-file", &r.link.handle, "first.txt"], "");
    let (id, _) = r.upload(&r.link.token, b"hello");
    let sent = r.post(&r.link.token, "send", 200, json!({"index":0}));
    output(send);
    r.state["messages"] = json!([{"side":"starter","kind":"file","box":sent["box"]}]);
    let watch = r.guest(&["watch", &r.other]);
    let receive = r.guest(&["receive", &r.other]);
    assert_eq!(r.post(&r.token, "read", 200, json!({}))["count"], 1);
    let messages: Value = serde_json::from_str(&output(receive)).unwrap();
    assert_eq!(messages[0]["file"]["id"], id);
    reply(
        &r.link.relay,
        &format!("GET /v2/{}", r.link.id),
        Some(&r.token),
        None,
        410,
        json!({}),
    );
    assert_eq!(
        output(watch),
        format!(
            "Pair link · session closed · run pair remote end {}\n",
            r.other
        )
    );
}

#[test]
fn files_require_a_connected_capable_room_and_a_safe_source() {
    let mut r = Room::new();
    r.guest.put("sample.txt", "abc");
    refused(
        r.guest(&["send-file", &r.other, "sample.txt"]),
        "must approve",
    );
    r.accept();
    r.guest.put("empty", "");
    symlink("sample.txt", r.guest.home.join("link")).unwrap();
    File::create(r.guest.home.join("big"))
        .unwrap()
        .set_len(10 * 1024 * 1024 + 1)
        .unwrap();
    for (path, reason) in [
        ("empty", "empty file"),
        ("link", "regular file"),
        (".", "regular file"),
        ("/dev/null", "regular file"),
        ("big", "exceeds the room limit"),
    ] {
        refused(r.guest(&["send-file", &r.other, path]), reason);
    }
    refused(
        r.guest(&[
            "send-file",
            &r.other,
            "sample.txt",
            "--note",
            &"x".repeat(4096),
        ]),
        "shorter note",
    );
    r.state.as_object_mut().unwrap().remove("files");
    refused(
        r.guest(&["send-file", &r.other, "sample.txt"]),
        "unavailable in this room",
    );
    refused(
        r.guest(&["download", &r.other, &"A".repeat(43), "dest"]),
        "unavailable in this room",
    );
    assert!(!r.guest.home.join("dest").exists());
}

#[test]
fn files_are_announced_once_and_saved_only_on_explicit_verified_download() {
    let mut r = Room::new();
    r.accept();
    let handle = &r.link.handle;
    let data = b"\x89PNG\r\n\x1a\n\x00\xff";
    fs::write(r.guest.home.join(".hero.png"), data).unwrap();
    let note = "See this\x1b[2J\nsecond line";
    // The other side claimed index zero while the upload was in flight.
    let send = r.starter(&["send", handle], "question");
    let question = r.post(&r.link.token, "send", 200, json!({"index":0}));
    assert!(question.get("kind").is_none());
    output(send);
    let send = r.guest(&["send-file", &r.other, ".hero.png", "--note", note]);
    let (id, blob) = r.upload(&r.token, data);
    let first = r.post(&r.token, "send", 409, json!({}));
    assert_eq!(first["index"], 0);
    assert_eq!(first["kind"], "file");
    r.state["messages"] = json!([{"side":"starter","box":question["box"]}]);
    r.get(&r.token, &r.state);
    let sent = r.post(&r.token, "send", 200, json!({"index":1}));
    assert_eq!(sent, json!({"kind":"file","index":1,"box":sent["box"]}));
    assert_ne!(sent["box"], first["box"]);
    let done = output(send);
    for field in ["2 of 40", "hero.png", "image/png", "10 bytes", &id] {
        assert!(done.contains(field), "{done}");
    }
    r.state["messages"]
        .as_array_mut()
        .unwrap()
        .push(json!({"side":"guest","kind":"file","box":sent["box"]}));

    // The retry did not suppress the incoming question.
    let receive = r.guest(&["receive", &r.other]);
    assert_eq!(r.post(&r.token, "read", 200, json!({}))["count"], 2);
    assert_eq!(
        serde_json::from_str::<Value>(&output(receive)).unwrap(),
        json!([{"n":1,"side":"starter","text":"question"}])
    );
    let (_master, slave) = terminal();
    let before = r.link.starter.files();
    let once = follow(&r.link.starter, &slave, &[handle, "--once"]);
    r.get(&r.link.token, &r.state);
    let printed = output(once);
    assert!(printed.contains("> [file: hero.png · 10 bytes · image/png]"));
    assert!(printed.contains(r"> See this\u{1b}[2J") && !printed.contains('\x1b'));
    assert_eq!(r.link.starter.files(), before);
    let receive = r.starter(&["receive", handle], "");
    let receipt = r.post(&r.link.token, "read", 200, json!({}));
    assert_eq!(receipt["count"], 2);
    let sha = ring::digest::digest(&ring::digest::SHA256, data)
        .as_ref()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect::<String>();
    let file = json!({"id":id,"name":"hero.png","size":10,"mime":"image/png","sha256":sha});
    assert_eq!(
        serde_json::from_str::<Value>(&output(receive)).unwrap(),
        json!([{"n":2,"side":"guest","file":file,"text":note}])
    );
    let log = output(r.starter(&["log", handle], ""));
    assert_eq!(
        serde_json::from_str::<Value>(&log).unwrap(),
        json!([{"side":"starter","text":"question"},{"side":"guest","file":file,"text":note}])
    );
    assert!(!r.link.starter.home.join("hero.png").exists());
    r.state["read"] = json!({"starter":receipt});
    assert!(output(r.guest(&["status", &r.other])).contains("has been shown your message"));
    let home = &r.link.starter.home;
    symlink("missing", home.join("symlink")).unwrap();
    for dest in ["symlink", "."] {
        refused(
            r.starter(&["download", handle, &id, dest], ""),
            "new file path",
        );
    }
    refused(
        r.starter(&["download", handle, "../file", "dest"], ""),
        "invalid file ID",
    );
    refused(
        r.starter(&["download", handle, &"A".repeat(43), "dest"], ""),
        "no authenticated message",
    );
    let mut bad = blob.clone();
    bad[28] ^= 1;
    refused(r.download(&id, &bad, "dest"), "unauthenticated");
    bad.push(0);
    refused(r.download(&id, &bad, "dest"), "exceeds the announced size");
    assert!(!home.join("dest").exists() && !home.join("missing").exists());
    let saved = output(r.download(&id, &blob, "dest"));
    assert!(
        saved.contains(&format!("SHA-256 {sha} · saved to dest")),
        "{saved}"
    );
    refused(
        r.starter(&["download", handle, &id, "dest"], ""),
        "new file path",
    );
    assert_eq!(fs::read(home.join("dest")).unwrap(), data);
    assert_eq!(mode(&home.join("dest")), 0o600);
}

#[test]
fn maximum_file_and_lost_announcement_reply_do_not_cause_a_resend() {
    let mut r = Room::new();
    r.accept();
    let data = vec![0xa5; 10 * 1024 * 1024];
    fs::write(r.guest.home.join("bytes"), &data).unwrap();
    let send = r.guest(&["send-file", &r.other, "bytes"]);
    let (id, blob) = r.upload(&r.token, &data);
    // Store the exact box, but lose the confirmation.
    let sent = r.post(&r.token, "send", 503, json!({}));
    assert_eq!(sent["kind"], "file");
    r.state["messages"] = json!([{"side":"guest","kind":"file","box":sent["box"]}]);
    r.get(&r.token, &r.state);
    assert!(output(send).contains(&id));
    let handle = &r.link.handle;
    let mut flipped = r.state.clone();
    flipped["messages"][0]
        .as_object_mut()
        .unwrap()
        .remove("kind");
    let log = agent(&r.link.starter, &["log", handle], "");
    r.get(&r.link.token, &flipped);
    refused(log, "unauthenticated");
    let log = r.starter(&["log", handle], "");
    r.post(&r.link.token, "read", 200, json!({}));
    let entry = &serde_json::from_str::<Value>(&output(log)).unwrap()[0];
    assert_eq!(entry["file"]["id"], id);
    assert_eq!(entry["file"]["size"], data.len());
    assert!(entry.get("text").is_none() && entry["file"].get("note").is_none());
    assert!(output(r.download(&id, &blob, "result")).contains("10 MiB"));
    assert_eq!(fs::read(r.link.starter.home.join("result")).unwrap(), data);
}
