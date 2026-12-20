//! Integration tests for `pair update` using a local loopback mock HTTP server.
//! Run with `cargo test --features link-local-tests`.

#![cfg(feature = "link-local-tests")]

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};

use ring::digest::{SHA256, digest};

const CURRENT: &str = env!("CARGO_PKG_VERSION");

enum Reply {
    Ok(Vec<u8>),
    Redirect(String),
    Status(u16),
}

struct MockServer {
    port: u16,
    stop: Arc<AtomicBool>,
    requests: Arc<Mutex<Vec<String>>>,
    handle: Option<JoinHandle<()>>,
}

impl MockServer {
    fn start(routes: BTreeMap<String, Reply>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let port = listener.local_addr().unwrap().port();
        let stop = Arc::new(AtomicBool::new(false));
        let requests = Arc::new(Mutex::new(Vec::new()));

        let stop_bg = Arc::clone(&stop);
        let reqs_bg = Arc::clone(&requests);
        let handle = thread::spawn(move || {
            while !stop_bg.load(Ordering::SeqCst) {
                let mut stream = match listener.accept() {
                    Ok((stream, _)) => stream,
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(std::time::Duration::from_millis(5));
                        continue;
                    }
                    Err(_) => break,
                };
                let _ = stream.set_nonblocking(false);
                let _ = stream.set_read_timeout(Some(std::time::Duration::from_secs(5)));
                let path = read_request_path(&mut stream);
                if path.is_empty() {
                    continue;
                }
                reqs_bg.lock().unwrap().push(path.clone());
                match routes.get(&path) {
                    Some(Reply::Ok(body)) => {
                        let header = format!(
                            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            body.len()
                        );
                        let _ = stream.write_all(header.as_bytes());
                        let _ = stream.write_all(body);
                    }
                    Some(Reply::Redirect(location)) => {
                        let resp = format!(
                            "HTTP/1.1 302 Found\r\nLocation: {location}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                        );
                        let _ = stream.write_all(resp.as_bytes());
                    }
                    Some(Reply::Status(code)) => {
                        let resp = format!(
                            "HTTP/1.1 {code} Error\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                        );
                        let _ = stream.write_all(resp.as_bytes());
                    }
                    None => {
                        let resp = "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
                        let _ = stream.write_all(resp.as_bytes());
                    }
                }
                let _ = stream.flush();
            }
        });

        Self { port, stop, requests, handle: Some(handle) }
    }

    fn base_url(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }

    fn requests(&self) -> Vec<String> {
        self.requests.lock().unwrap().clone()
    }
}

impl Drop for MockServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

fn read_request_path(stream: &mut TcpStream) -> String {
    let mut reader = BufReader::new(stream);
    let mut first = String::new();
    if reader.read_line(&mut first).unwrap_or(0) == 0 {
        return String::new();
    }
    let path = first.split_whitespace().nth(1).unwrap_or_default().to_owned();
    let mut line = String::new();
    loop {
        line.clear();
        match reader.read_line(&mut line) {
            Ok(0) | Err(_) => break,
            Ok(_) if line == "\r\n" || line == "\n" => break,
            Ok(_) => {}
        }
    }
    path
}

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(label: &str) -> Self {
        static N: AtomicU32 = AtomicU32::new(0);
        let path = Path::new("/tmp").join(format!(
            "pair-update-it-{}-{}-{}",
            label,
            std::process::id(),
            N.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&path).unwrap();
        Self { path }
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::set_permissions(&self.path, fs::Permissions::from_mode(0o755));
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn platform_name() -> &'static str {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("macos", "aarch64") => "pair-aarch64-apple-darwin",
        ("macos", "x86_64") => "pair-x86_64-apple-darwin",
        ("linux", "aarch64") => "pair-aarch64-unknown-linux-musl",
        ("linux", "x86_64") => "pair-x86_64-unknown-linux-musl",
        (os, arch) => panic!("unsupported test platform {os}/{arch}"),
    }
}

fn sha256_hex(bytes: &[u8]) -> String {
    let d = digest(&SHA256, bytes);
    let mut hex = String::with_capacity(64);
    for b in d.as_ref() {
        let _ = write!(hex, "{b:02x}");
    }
    hex
}

fn stamped_installer(version: &str, checksums: &[(&str, &str)]) -> Vec<u8> {
    let mut sums = String::new();
    for (hash, name) in checksums {
        let _ = writeln!(sums, "{hash}  {name}");
    }
    format!("#!/bin/sh\nset -eu\n\nversion='{version}'\nchecksums='\n{sums}'\n").into_bytes()
}

fn copy_pair_binary(dest: &Path) {
    let src = env!("CARGO_BIN_EXE_pair");
    fs::create_dir_all(dest.parent().unwrap()).unwrap();
    fs::copy(src, dest).unwrap();
    fs::set_permissions(dest, fs::Permissions::from_mode(0o755)).unwrap();
}

struct CmdOut {
    code: i32,
    out: String,
    err: String,
}

fn run_bin(bin: &Path, base_url: &str, args: &[&str]) -> CmdOut {
    let out = Command::new(bin)
        .args(args)
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("PAIR_UPDATE_BASE_URL", base_url)
        .stdin(Stdio::null())
        .output()
        .unwrap();
    CmdOut {
        code: out.status.code().unwrap_or(-1),
        out: String::from_utf8(out.stdout).unwrap(),
        err: String::from_utf8(out.stderr).unwrap(),
    }
}

fn temp_files_in(dir: &Path) -> Vec<String> {
    fs::read_dir(dir)
        .unwrap()
        .filter_map(|e| e.ok())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|name| name.starts_with(".pair-update."))
        .collect()
}

#[test]
fn check_up_to_date_equal_and_newer_local_never_downgrades() {
    let dummy = "a".repeat(64);
    let bin = Path::new(env!("CARGO_BIN_EXE_pair"));

    // Equal version
    let mut routes = BTreeMap::new();
    routes.insert(
        "/releases/latest/download/install.sh".into(),
        Reply::Ok(stamped_installer(CURRENT, &[(&dummy, platform_name())])),
    );
    let server = MockServer::start(routes);

    let res = run_bin(bin, &server.base_url(), &["update", "--check"]);
    assert_eq!(res.code, 0, "{:?}", res.err);
    assert_eq!(res.out.trim(), format!("pair {CURRENT} is up to date"));
    assert_eq!(server.requests(), vec!["/releases/latest/download/install.sh"]);

    // Older release than local version (never downgrade)
    let older_pre = format!("{CURRENT}-pilot.5");
    for older in ["0.0.1", older_pre.as_str()] {
        let mut routes = BTreeMap::new();
        routes.insert(
            "/releases/latest/download/install.sh".into(),
            Reply::Ok(stamped_installer(older, &[(&dummy, platform_name())])),
        );
        let server = MockServer::start(routes);

        let res = run_bin(bin, &server.base_url(), &["update", "--check"]);
        assert_eq!(res.code, 0, "{:?}", res.err);
        assert_eq!(
            res.out.trim(),
            format!("pair {CURRENT} is up to date (latest release: {older})")
        );

        // Full `pair update` must also exit 0 without downloading anything.
        let res = run_bin(bin, &server.base_url(), &["update"]);
        assert_eq!(res.code, 0, "{:?}", res.err);
        assert_eq!(
            res.out.trim(),
            format!("pair {CURRENT} is up to date (latest release: {older})")
        );
        assert_eq!(
            server.requests(),
            vec![
                "/releases/latest/download/install.sh",
                "/releases/latest/download/install.sh"
            ]
        );
    }
}

#[test]
fn check_reports_newer_available_without_downloading_binary() {
    let dummy = "b".repeat(64);
    let mut routes = BTreeMap::new();
    routes.insert(
        "/releases/latest/download/install.sh".into(),
        Reply::Ok(stamped_installer("99.0.0", &[(&dummy, platform_name())])),
    );
    let server = MockServer::start(routes);
    let bin = Path::new(env!("CARGO_BIN_EXE_pair"));

    let res = run_bin(bin, &server.base_url(), &["update", "--check"]);
    assert_eq!(res.code, 0, "{:?}", res.err);
    assert_eq!(
        res.out.trim(),
        format!("pair 99.0.0 is available (installed: {CURRENT}). Run pair update to install it.")
    );
    assert_eq!(server.requests(), vec!["/releases/latest/download/install.sh"]);
}

#[test]
fn full_update_replaces_binary_atomically_across_redirects_and_symlinks() {
    let new_script = b"#!/bin/sh\nif [ \"$1\" = \"--version\" ]; then\n  echo 'pair 99.0.0'\n  exit 0\nfi\nexit 1\n";
    let new_sha = sha256_hex(new_script);
    let name = platform_name();

    let mut routes = BTreeMap::new();
    routes.insert(
        "/releases/latest/download/install.sh".into(),
        Reply::Redirect("/releases/download/v99.0.0/install.sh".into()),
    );
    routes.insert(
        "/releases/download/v99.0.0/install.sh".into(),
        Reply::Ok(stamped_installer("99.0.0", &[(&new_sha, name)])),
    );
    routes.insert(
        format!("/releases/download/v99.0.0/{name}"),
        Reply::Redirect("/assets/pair-99.0.0".into()),
    );
    routes.insert("/assets/pair-99.0.0".into(), Reply::Ok(new_script.to_vec()));
    let server = MockServer::start(routes);

    // Direct binary replacement
    let dir = TempDir::new("replace");
    let bin = dir.path().join("pair");
    copy_pair_binary(&bin);
    let canonical = fs::canonicalize(&bin).unwrap();

    let res = run_bin(&bin, &server.base_url(), &["update"]);
    assert_eq!(res.code, 0, "stderr: {}", res.err);
    assert!(
        res.out.contains(&format!("Updated pair {CURRENT} -> 99.0.0 at {}", canonical.display())),
        "unexpected stdout: {}",
        res.out
    );
    assert!(res.out.contains("Next: pair setup --dry-run"), "unexpected stdout: {}", res.out);
    assert_eq!(fs::metadata(&bin).unwrap().permissions().mode() & 0o777, 0o755);
    assert!(temp_files_in(dir.path()).is_empty());

    let ver = Command::new(&bin).arg("--version").output().unwrap();
    assert!(ver.status.success());
    assert_eq!(String::from_utf8(ver.stdout).unwrap().trim(), "pair 99.0.0");

    // Replacement through a symlink updates the real target and preserves the symlink
    let sym_dir = TempDir::new("symlink");
    let real_bin = sym_dir.path().join("real/pair");
    copy_pair_binary(&real_bin);
    let link_bin = sym_dir.path().join("link-pair");
    symlink(&real_bin, &link_bin).unwrap();

    let res = run_bin(&link_bin, &server.base_url(), &["update"]);
    assert_eq!(res.code, 0, "stderr: {}", res.err);
    assert!(link_bin.is_symlink(), "symlink should be preserved");
    let ver = Command::new(&link_bin).arg("--version").output().unwrap();
    assert_eq!(String::from_utf8(ver.stdout).unwrap().trim(), "pair 99.0.0");
    assert!(temp_files_in(real_bin.parent().unwrap()).is_empty());
}

#[test]
fn sha256_mismatch_leaves_original_untouched() {
    let bad_payload = b"#!/bin/sh\necho 'pair 99.0.0'\n";
    let wrong_sha = "0".repeat(64);
    let name = platform_name();

    let mut routes = BTreeMap::new();
    routes.insert(
        "/releases/latest/download/install.sh".into(),
        Reply::Ok(stamped_installer("99.0.0", &[(&wrong_sha, name)])),
    );
    routes.insert(
        format!("/releases/download/v99.0.0/{name}"),
        Reply::Ok(bad_payload.to_vec()),
    );
    let server = MockServer::start(routes);

    let dir = TempDir::new("bad-sha");
    let bin = dir.path().join("pair");
    copy_pair_binary(&bin);
    let before_sha = sha256_hex(&fs::read(&bin).unwrap());

    let res = run_bin(&bin, &server.base_url(), &["update"]);
    assert_eq!(res.code, 1);
    assert!(res.err.contains("SHA-256 mismatch"), "unexpected stderr: {}", res.err);
    assert_eq!(sha256_hex(&fs::read(&bin).unwrap()), before_sha);
    assert!(temp_files_in(dir.path()).is_empty());
}

#[test]
fn invalid_version_output_or_exit_leaves_original_untouched() {
    let name = platform_name();

    for (label, script, expected_err) in [
        (
            "wrong-ver",
            &b"#!/bin/sh\necho 'pair 98.9.9'\n"[..],
            "expected \"pair 99.0.0\"",
        ),
        (
            "bad-exit",
            &b"#!/bin/sh\nexit 1\n"[..],
            "failed --version check",
        ),
    ] {
        let sha = sha256_hex(script);
        let mut routes = BTreeMap::new();
        routes.insert(
            "/releases/latest/download/install.sh".into(),
            Reply::Ok(stamped_installer("99.0.0", &[(&sha, name)])),
        );
        routes.insert(
            format!("/releases/download/v99.0.0/{name}"),
            Reply::Ok(script.to_vec()),
        );
        let server = MockServer::start(routes);

        let dir = TempDir::new(label);
        let bin = dir.path().join("pair");
        copy_pair_binary(&bin);
        let before_sha = sha256_hex(&fs::read(&bin).unwrap());

        let res = run_bin(&bin, &server.base_url(), &["update"]);
        assert_eq!(res.code, 1, "{label}: {res:?}", res = (&res.out, &res.err));
        assert!(res.err.contains(expected_err), "{label}: unexpected stderr: {}", res.err);
        assert_eq!(sha256_hex(&fs::read(&bin).unwrap()), before_sha);
        assert!(temp_files_in(dir.path()).is_empty());
    }
}

#[test]
fn redirect_policy_rejects_untrusted_host_and_loops() {
    let bin = Path::new(env!("CARGO_BIN_EXE_pair"));

    // Untrusted redirect host
    let mut routes = BTreeMap::new();
    routes.insert(
        "/releases/latest/download/install.sh".into(),
        Reply::Redirect("https://evil.example/install.sh".into()),
    );
    let server = MockServer::start(routes);
    let res = run_bin(bin, &server.base_url(), &["update", "--check"]);
    assert_eq!(res.code, 1);
    assert!(res.err.contains("refused redirect"), "unexpected stderr: {}", res.err);

    // Redirect loop (> 5 hops)
    let mut routes = BTreeMap::new();
    routes.insert(
        "/releases/latest/download/install.sh".into(),
        Reply::Redirect("/releases/latest/download/install.sh".into()),
    );
    let server = MockServer::start(routes);
    let res = run_bin(bin, &server.base_url(), &["update", "--check"]);
    assert_eq!(res.code, 1);
    assert!(res.err.contains("too many redirects"), "unexpected stderr: {}", res.err);

    // HTTP error status
    let mut routes = BTreeMap::new();
    routes.insert("/releases/latest/download/install.sh".into(), Reply::Status(503));
    let server = MockServer::start(routes);
    let res = run_bin(bin, &server.base_url(), &["update", "--check"]);
    assert_eq!(res.code, 1);
    assert!(res.err.contains("HTTP 503"), "unexpected stderr: {}", res.err);

    // Invalid PAIR_UPDATE_BASE_URL rejected
    for bad in ["https://evil.example", "http://localhost:8080", "http://127.0.0.1:80"] {
        let res = run_bin(bin, bad, &["update", "--check"]);
        assert_eq!(res.code, 1);
        assert!(res.err.contains("PAIR_UPDATE_BASE_URL"), "{bad}: {}", res.err);
    }
}

#[test]
fn readonly_directory_fails_cleanly_without_sudo() {
    let new_script = b"#!/bin/sh\necho 'pair 99.0.0'\n";
    let new_sha = sha256_hex(new_script);
    let name = platform_name();

    let mut routes = BTreeMap::new();
    routes.insert(
        "/releases/latest/download/install.sh".into(),
        Reply::Ok(stamped_installer("99.0.0", &[(&new_sha, name)])),
    );
    routes.insert(
        format!("/releases/download/v99.0.0/{name}"),
        Reply::Ok(new_script.to_vec()),
    );
    let server = MockServer::start(routes);

    let dir = TempDir::new("ro");
    let bin = dir.path().join("pair");
    copy_pair_binary(&bin);
    fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o555)).unwrap();

    // Skip if the current user (e.g. root in a container) bypasses directory mode bits.
    let probe = dir.path().join(".probe");
    if fs::OpenOptions::new().write(true).create_new(true).open(&probe).is_ok() {
        let _ = fs::remove_file(&probe);
        fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o755)).unwrap();
        return;
    }

    let res = run_bin(&bin, &server.base_url(), &["update"]);
    fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o755)).unwrap();
    assert_eq!(res.code, 1);
    assert!(res.err.contains("permission denied"), "unexpected stderr: {}", res.err);
    assert!(res.err.contains("does not use sudo"), "unexpected stderr: {}", res.err);
    assert!(temp_files_in(dir.path()).is_empty());
}
