//! `pair update`: check for or install a newer release of `pair` from GitHub.
//!
//! Fetches the release's stamped `install.sh`, validates its version and
//! SHA-256 checksums, downloads the matching platform binary over HTTPS with a
//! strict redirect host allowlist, verifies its SHA-256 and `--version` output,
//! and atomically replaces the running `pair` binary in place without `sudo`.

use std::cmp::Ordering;
use std::collections::BTreeMap;
use std::fmt::{self, Write as _};
use std::fs::{self, File, OpenOptions, Permissions};
use std::io::{ErrorKind, Read, Write};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use ring::digest::{SHA256, digest};
use ureq::{Agent, http::Uri, tls::TlsConfig};

use crate::Result;

const GITHUB_REPO_BASE: &str = "https://github.com/neilberget/pair";
const ALLOWED_HOSTS: [&str; 3] = [
    "github.com",
    "objects.githubusercontent.com",
    "release-assets.githubusercontent.com",
];
const MAX_REDIRECTS: usize = 5;
const MAX_INSTALLER_BYTES: u64 = 64 * 1024;
const MAX_BINARY_BYTES: u64 = 64 * 1024 * 1024;
const CHECK_TIMEOUT: Duration = Duration::from_secs(15);
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(120);
const PAIR_MARKER: &[u8] = b"let two coding agents on one computer message each other";

const UPDATE_HELP: &str = "\
pair update: check for or install a newer release of pair.

  pair update          download and install the latest release if newer
  pair update --check  check whether a newer release is available";

pub fn run(args: Vec<String>) -> Result {
    let mut check_only = false;
    for arg in &args {
        match arg.as_str() {
            "-h" | "--help" => {
                out!("{UPDATE_HELP}");
                return Ok(());
            }
            "--check" if !check_only => check_only = true,
            "--check" => return Err("use --check only once".into()),
            other if other.starts_with('-') => return Err(format!("unknown option {other}")),
            other => return Err(format!("unexpected argument {other}")),
        }
    }

    let current = Version::parse(env!("CARGO_PKG_VERSION"))?;
    let source = Source::resolve()?;
    let installer_url = format!("{}/releases/latest/download/install.sh", source.base_url);
    let installer_bytes = fetch_bytes(&installer_url, &source.policy, MAX_INSTALLER_BYTES, CHECK_TIMEOUT)?;
    let installer_text = String::from_utf8(installer_bytes)
        .map_err(|_| "release installer is not valid UTF-8")?;
    let release = parse_installer(&installer_text)?;

    match release.version.cmp(&current) {
        Ordering::Equal => {
            out!("pair {current} is up to date");
            return Ok(());
        }
        Ordering::Less => {
            out!("pair {current} is up to date (latest release: {})", release.version);
            return Ok(());
        }
        Ordering::Greater => {}
    }

    if check_only {
        out!(
            "pair {} is available (installed: {current}). Run pair update to install it.",
            release.version
        );
        return Ok(());
    }

    let name = platform_binary(std::env::consts::OS, std::env::consts::ARCH)?;
    let expected_sha = release.checksum_for(name)?;
    let dest = resolve_destination()?;

    let binary_url = format!("{}/releases/download/v{}/{name}", source.base_url, release.version);
    let binary_bytes = fetch_bytes(&binary_url, &source.policy, MAX_BINARY_BYTES, DOWNLOAD_TIMEOUT)?;

    let actual_sha = sha256_hex(&binary_bytes);
    if actual_sha != expected_sha {
        return Err(format!(
            "SHA-256 mismatch for {name} (expected {expected_sha}, got {actual_sha})"
        ));
    }

    let dir = dest
        .parent()
        .ok_or_else(|| format!("{} has no parent directory", dest.display()))?;
    let temp = TempFile::create_in(dir, &binary_bytes)?;
    verify_binary_version(temp.path(), &release.version)?;
    temp.replace(&dest)?;

    out!("Updated pair {current} -> {} at {}", release.version, dest.display());
    out!("Next: pair setup --dry-run");
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum PreId {
    Numeric(u64),
    AlphaNum(String),
}

impl Ord for PreId {
    fn cmp(&self, other: &Self) -> Ordering {
        match (self, other) {
            (Self::Numeric(a), Self::Numeric(b)) => a.cmp(b),
            (Self::AlphaNum(a), Self::AlphaNum(b)) => a.cmp(b),
            (Self::Numeric(_), Self::AlphaNum(_)) => Ordering::Less,
            (Self::AlphaNum(_), Self::Numeric(_)) => Ordering::Greater,
        }
    }
}

impl PartialOrd for PreId {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

#[derive(Debug, Clone)]
struct Version {
    major: u64,
    minor: u64,
    patch: u64,
    pre: Vec<PreId>,
    raw: String,
}

impl Version {
    fn parse(s: &str) -> Result<Self> {
        let bad = || format!("invalid version string: {s:?}");
        if s.is_empty() || s.contains('+') {
            return Err(bad());
        }
        let (core, pre_str) = match s.split_once('-') {
            Some((c, p)) => (c, Some(p)),
            None => (s, None),
        };
        let mut parts = core.split('.');
        let major = parts.next().and_then(parse_numeric).ok_or_else(bad)?;
        let minor = parts.next().and_then(parse_numeric).ok_or_else(bad)?;
        let patch = parts.next().and_then(parse_numeric).ok_or_else(bad)?;
        if parts.next().is_some() {
            return Err(bad());
        }
        let mut pre = Vec::new();
        if let Some(p) = pre_str {
            if p.is_empty() {
                return Err(bad());
            }
            for ident in p.split('.') {
                if ident.is_empty()
                    || !ident.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
                {
                    return Err(bad());
                }
                if ident.bytes().all(|b| b.is_ascii_digit()) {
                    let n = parse_numeric(ident).ok_or_else(bad)?;
                    pre.push(PreId::Numeric(n));
                } else {
                    pre.push(PreId::AlphaNum(ident.to_owned()));
                }
            }
        }
        Ok(Self { major, minor, patch, pre, raw: s.to_owned() })
    }
}

impl PartialEq for Version {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other) == Ordering::Equal
    }
}

impl Eq for Version {}

impl PartialOrd for Version {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for Version {
    fn cmp(&self, other: &Self) -> Ordering {
        (self.major, self.minor, self.patch, self.pre.is_empty(), &self.pre).cmp(&(
            other.major,
            other.minor,
            other.patch,
            other.pre.is_empty(),
            &other.pre,
        ))
    }
}

impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.raw)
    }
}

fn parse_numeric(part: &str) -> Option<u64> {
    if part.is_empty() || !part.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    if part.len() > 1 && part.starts_with('0') {
        return None;
    }
    part.parse().ok()
}

#[derive(Debug)]
struct Release {
    version: Version,
    checksums: BTreeMap<String, String>,
}

impl Release {
    fn checksum_for(&self, name: &str) -> Result<&str> {
        self.checksums
            .get(name)
            .map(String::as_str)
            .ok_or_else(|| format!("release {} has no checksum for {name}", self.version))
    }
}

fn parse_installer(script: &str) -> Result<Release> {
    let mut version: Option<Version> = None;
    let mut checksums: Option<BTreeMap<String, String>> = None;
    let mut lines = script.lines();

    while let Some(line) = lines.next() {
        if let Some(v) = line.strip_prefix("version='").and_then(|s| s.strip_suffix('\'')) {
            if version.is_some() {
                return Err("release installer defines version more than once".into());
            }
            if v.starts_with('@') {
                return Err("release installer is an unstamped template".into());
            }
            let parsed = Version::parse(v)
                .map_err(|_| format!("release installer has an invalid version: {v:?}"))?;
            version = Some(parsed);
        } else if line == "checksums='" {
            if checksums.is_some() {
                return Err("release installer defines checksums more than once".into());
            }
            let mut map = BTreeMap::new();
            let mut closed = false;
            for entry in lines.by_ref() {
                if entry == "'" {
                    closed = true;
                    break;
                }
                if entry.trim().is_empty() {
                    continue;
                }
                if entry.contains("@CHECKSUMS@") {
                    return Err("release installer is an unstamped template".into());
                }
                let mut fields = entry.split_whitespace();
                let hash = fields
                    .next()
                    .ok_or("release installer has a malformed checksum line")?;
                let name = fields
                    .next()
                    .ok_or("release installer has a malformed checksum line")?;
                if fields.next().is_some() {
                    return Err("release installer has a malformed checksum line".into());
                }
                if !is_sha256_hex(hash) {
                    return Err(format!("release installer has an invalid SHA-256 for {name}"));
                }
                if !is_binary_name(name) {
                    return Err(format!("release installer has an invalid binary name: {name:?}"));
                }
                if map.insert(name.to_owned(), hash.to_owned()).is_some() {
                    return Err(format!("release installer lists duplicate checksum for {name}"));
                }
            }
            if !closed {
                return Err("release installer has an unclosed checksums block".into());
            }
            if map.is_empty() {
                return Err("release installer has no checksums".into());
            }
            checksums = Some(map);
        }
    }

    let version = version.ok_or("release installer is missing version")?;
    let checksums = checksums.ok_or("release installer is missing checksums")?;
    Ok(Release { version, checksums })
}

fn is_sha256_hex(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn is_binary_name(s: &str) -> bool {
    s.starts_with("pair-")
        && s.len() > "pair-".len()
        && s.len() <= 128
        && s.bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_')
}

fn platform_binary(os: &str, arch: &str) -> Result<&'static str> {
    match (os, arch) {
        ("macos", "aarch64") => Ok("pair-aarch64-apple-darwin"),
        ("macos", "x86_64") => Ok("pair-x86_64-apple-darwin"),
        ("linux", "aarch64") => Ok("pair-aarch64-unknown-linux-musl"),
        ("linux", "x86_64") => Ok("pair-x86_64-unknown-linux-musl"),
        _ => Err(format!("there is no release build for {os}/{arch}")),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum OriginPolicy {
    GitHubHttps,
    #[cfg(all(debug_assertions, feature = "link-local-tests"))]
    LocalTest {
        port: u16,
    },
}

struct Source {
    base_url: String,
    policy: OriginPolicy,
}

impl Source {
    fn resolve() -> Result<Self> {
        #[cfg(all(debug_assertions, feature = "link-local-tests"))]
        if let Some(base) = crate::env("PAIR_UPDATE_BASE_URL") {
            let port = parse_local_base_url(&base)?;
            return Ok(Self {
                base_url: base,
                policy: OriginPolicy::LocalTest { port },
            });
        }
        Ok(Self {
            base_url: GITHUB_REPO_BASE.into(),
            policy: OriginPolicy::GitHubHttps,
        })
    }
}

#[cfg(all(debug_assertions, feature = "link-local-tests"))]
fn parse_local_base_url(base: &str) -> Result<u16> {
    let port_str = base
        .strip_prefix("http://127.0.0.1:")
        .ok_or("PAIR_UPDATE_BASE_URL must be http://127.0.0.1:<port>")?;
    port_str
        .parse::<u16>()
        .ok()
        .filter(|&p| p >= 1024 && p.to_string() == port_str)
        .ok_or_else(|| "PAIR_UPDATE_BASE_URL must use a loopback port >= 1024 with no path".into())
}

fn validate_url(url: &str, policy: &OriginPolicy) -> Result {
    if url.is_empty()
        || url.contains('#')
        || url.bytes().any(|b| b.is_ascii_control() || b.is_ascii_whitespace())
    {
        return Err("refused malformed update URL".into());
    }
    let uri: Uri = url.parse().map_err(|_| "refused invalid update URL")?;
    let authority = uri.authority().ok_or("refused update URL without host")?;
    if authority.as_str().contains('@') {
        return Err("refused update URL with userinfo".into());
    }
    let host = uri.host().ok_or("refused update URL without host")?;
    match policy {
        OriginPolicy::GitHubHttps => {
            if uri.scheme_str() != Some("https") {
                return Err("refused non-HTTPS update URL".into());
            }
            if !matches!(uri.port_u16(), None | Some(443)) {
                return Err("refused update URL with non-standard port".into());
            }
            let host_lower = host.to_ascii_lowercase();
            if !ALLOWED_HOSTS.contains(&host_lower.as_str()) {
                return Err(format!("refused redirect to untrusted host {host}"));
            }
            Ok(())
        }
        #[cfg(all(debug_assertions, feature = "link-local-tests"))]
        OriginPolicy::LocalTest { port } => {
            if uri.scheme_str() != Some("http")
                || host != "127.0.0.1"
                || uri.port_u16() != Some(*port)
            {
                return Err("refused redirect outside local test server".into());
            }
            Ok(())
        }
    }
}

fn resolve_redirect(current: &str, location: &str, policy: &OriginPolicy) -> Result<String> {
    if location.is_empty()
        || location.contains('#')
        || location.bytes().any(|b| b.is_ascii_control() || b.is_ascii_whitespace())
    {
        return Err("refused malformed redirect Location".into());
    }
    let next = if location.starts_with('/') {
        if location.starts_with("//") {
            return Err("refused protocol-relative redirect".into());
        }
        let base: Uri = current.parse().map_err(|_| "invalid base URL")?;
        let scheme = base.scheme_str().ok_or("invalid base URL")?;
        let authority = base.authority().ok_or("invalid base URL")?;
        format!("{scheme}://{authority}{location}")
    } else {
        location.to_owned()
    };
    validate_url(&next, policy)?;
    Ok(next)
}

fn build_agent(policy: &OriginPolicy, timeout: Duration) -> Agent {
    let https_only = match policy {
        OriginPolicy::GitHubHttps => true,
        #[cfg(all(debug_assertions, feature = "link-local-tests"))]
        OriginPolicy::LocalTest { .. } => false,
    };
    let tls = TlsConfig::builder()
        .unversioned_rustls_crypto_provider(pair_wire::provider())
        .build();
    Agent::config_builder()
        .proxy(None)
        .https_only(https_only)
        .tls_config(tls)
        .max_redirects(0)
        .timeout_global(Some(timeout))
        .http_status_as_error(false)
        .build()
        .new_agent()
}

fn fetch_bytes(url: &str, policy: &OriginPolicy, max_bytes: u64, timeout: Duration) -> Result<Vec<u8>> {
    validate_url(url, policy)?;
    let agent = build_agent(policy, timeout);
    let user_agent = format!("pair/{}", env!("CARGO_PKG_VERSION"));
    let mut current = url.to_owned();

    for hop in 0..=MAX_REDIRECTS {
        let mut response = agent
            .get(&current)
            .header("User-Agent", &user_agent)
            .call()
            .map_err(|e| format!("could not reach update server: {e}"))?;
        let status = response.status().as_u16();
        match status {
            200 => {
                return response
                    .body_mut()
                    .with_config()
                    .limit(max_bytes)
                    .read_to_vec()
                    .map_err(|_| "download failed or exceeded size limit".into());
            }
            301 | 302 | 303 | 307 | 308 => {
                if hop == MAX_REDIRECTS {
                    return Err("too many redirects while downloading update".into());
                }
                let location = response
                    .headers()
                    .get("location")
                    .and_then(|v| v.to_str().ok())
                    .ok_or("redirect response missing valid Location header")?;
                current = resolve_redirect(&current, location, policy)?;
            }
            code => return Err(format!("update server returned HTTP {code}")),
        }
    }

    Err("too many redirects while downloading update".into())
}

fn sha256_hex(bytes: &[u8]) -> String {
    let d = digest(&SHA256, bytes);
    let mut hex = String::with_capacity(64);
    for byte in d.as_ref() {
        let _ = write!(hex, "{byte:02x}");
    }
    hex
}

fn resolve_destination() -> Result<PathBuf> {
    let exe = std::env::current_exe()
        .map_err(|e| format!("could not locate the running pair binary: {e}"))?;
    let dest = fs::canonicalize(&exe)
        .map_err(|e| format!("could not resolve {}: {e}", exe.display()))?;
    verify_destination(&dest)?;
    Ok(dest)
}

fn verify_destination(dest: &Path) -> Result {
    let meta = fs::metadata(dest).map_err(|e| format!("{}: {e}", dest.display()))?;
    if !meta.is_file() {
        return Err(format!("{} is not a regular file", dest.display()));
    }
    if !is_pair_binary(dest)? {
        return Err(format!(
            "refusing to replace {}: it does not look like a pair binary",
            dest.display()
        ));
    }
    Ok(())
}

fn is_pair_binary(path: &Path) -> Result<bool> {
    let file = File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    contains_bytes(file, PAIR_MARKER).map_err(|e| format!("{}: {e}", path.display()))
}

fn contains_bytes(mut reader: impl Read, needle: &[u8]) -> std::io::Result<bool> {
    if needle.is_empty() {
        return Ok(true);
    }
    let overlap = needle.len() - 1;
    let mut buf = vec![0u8; 64 * 1024 + overlap];
    let mut keep = 0usize;
    loop {
        let n = reader.read(&mut buf[keep..])?;
        if n == 0 {
            return Ok(false);
        }
        let filled = keep + n;
        if buf[..filled].windows(needle.len()).any(|w| w == needle) {
            return Ok(true);
        }
        keep = filled.min(overlap);
        buf.copy_within(filled - keep..filled, 0);
    }
}

struct TempFile {
    path: PathBuf,
    armed: bool,
}

impl TempFile {
    fn create_in(dir: &Path, bytes: &[u8]) -> Result<Self> {
        let pid = std::process::id();
        for attempt in 0u32..1000 {
            let path = dir.join(format!(".pair-update.{pid}.{attempt}"));
            let mut file = match OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&path)
            {
                Ok(f) => f,
                Err(e) if e.kind() == ErrorKind::AlreadyExists => continue,
                Err(e) if e.kind() == ErrorKind::PermissionDenied => {
                    return Err(format!(
                        "cannot write to {}: permission denied (pair update does not use sudo)",
                        dir.display()
                    ));
                }
                Err(e) => return Err(format!("{}: {e}", dir.display())),
            };
            let guard = Self { path, armed: true };
            file.write_all(bytes)
                .and_then(|()| file.sync_all())
                .map_err(|e| format!("{}: {e}", guard.path.display()))?;
            drop(file);
            fs::set_permissions(&guard.path, Permissions::from_mode(0o755))
                .map_err(|e| format!("{}: {e}", guard.path.display()))?;
            return Ok(guard);
        }
        Err(format!("could not create temporary file in {}", dir.display()))
    }

    fn path(&self) -> &Path {
        &self.path
    }

    fn replace(mut self, dest: &Path) -> Result {
        fs::rename(&self.path, dest).map_err(|e| match e.kind() {
            ErrorKind::PermissionDenied => format!(
                "cannot replace {}: permission denied (pair update does not use sudo)",
                dest.display()
            ),
            _ => format!("{}: {e}", dest.display()),
        })?;
        self.armed = false;
        Ok(())
    }
}

impl Drop for TempFile {
    fn drop(&mut self) {
        if self.armed {
            let _ = fs::remove_file(&self.path);
        }
    }
}

fn verify_binary_version(binary: &Path, expected: &Version) -> Result {
    let out = Command::new(binary)
        .arg("--version")
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("downloaded binary could not be run: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "downloaded binary failed --version check ({})",
            out.status
        ));
    }
    let stdout = String::from_utf8(out.stdout)
        .map_err(|_| "downloaded binary printed invalid UTF-8 for --version")?;
    let want = format!("pair {expected}");
    if stdout.trim() != want {
        return Err(format!(
            "downloaded binary reported {:?} for --version, expected {want:?}",
            stdout.trim()
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;
    use std::sync::atomic::{AtomicU32, Ordering as AtomicOrdering};

    fn temp_dir(label: &str) -> PathBuf {
        static N: AtomicU32 = AtomicU32::new(0);
        let dir = Path::new("/tmp").join(format!(
            "pair-update-unit-{}-{}-{}",
            label,
            std::process::id(),
            N.fetch_add(1, AtomicOrdering::Relaxed)
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn sample_installer(version: &str, checksums: &str) -> String {
        format!(
            "#!/bin/sh\nset -eu\n\nversion='{version}'\nchecksums='\n{checksums}\n'\n"
        )
    }

    #[test]
    fn semver_ordering_and_prerelease_precedence() {
        let v = |s| Version::parse(s).unwrap();
        assert!(v("0.6.0-pilot.5") > v("0.5.0"));
        assert!(v("0.6.0-pilot.5") > v("0.5.99"));
        assert!(v("0.6.0-pilot.5") < v("0.6.0"));
        assert!(v("0.6.0-pilot.5") < v("0.6.0-pilot.6"));
        assert!(v("0.6.0-pilot.9") < v("0.6.0-pilot.10"));
        assert!(v("0.6.0-1") < v("0.6.0-alpha"));
        assert!(v("0.6.0-alpha") < v("0.6.0-beta"));
        assert!(v("0.6.0-pilot.5") < v("0.6.0-pilot.5.1"));
        assert_eq!(v("0.8.0"), v("0.8.0"));
        assert_eq!(v("0.6.0-pilot.5"), v("0.6.0-pilot.5"));
        assert!(v("1.0.0") > v("0.99.99"));
        assert!(v("0.8.1") > v("0.8.0"));
    }

    #[test]
    fn semver_rejects_malformed_and_template_versions() {
        for bad in [
            "",
            "@VERSION@",
            "v0.8.0",
            "0.8",
            "0.8.0.1",
            "01.2.3",
            "0.02.3",
            "0.2.03",
            "0.8.0-",
            "0.8.0-pilot.",
            "0.8.0-.pilot",
            "0.8.0-pilot..1",
            "0.8.0-01",
            "0.8.0+build.1",
            "0.8.0/../../evil",
            "0.8.0 ",
            "0.8.0\n",
        ] {
            assert!(Version::parse(bad).is_err(), "expected {bad:?} to be rejected");
        }
    }

    #[test]
    fn parse_installer_valid_and_missing_platform() {
        let a = "a".repeat(64);
        let b = "0123456789abcdef".repeat(4);
        let script = sample_installer(
            "0.9.0",
            &format!("{a}  pair-aarch64-apple-darwin\n{b}  pair-x86_64-unknown-linux-musl"),
        );
        let rel = parse_installer(&script).unwrap();
        assert_eq!(rel.version.to_string(), "0.9.0");
        assert_eq!(rel.checksum_for("pair-aarch64-apple-darwin").unwrap(), a);
        assert_eq!(rel.checksum_for("pair-x86_64-unknown-linux-musl").unwrap(), b);
        assert!(rel.checksum_for("pair-x86_64-apple-darwin").is_err());
    }

    #[test]
    fn parse_installer_rejects_template_and_malformed_inputs() {
        let good_hash = "a".repeat(64);
        let upper_hash = "A".repeat(64);
        let short_hash = "a".repeat(63);
        let cases = [
            include_str!("../install.sh").to_owned(),
            sample_installer("@VERSION@", &format!("{good_hash}  pair-aarch64-apple-darwin")),
            sample_installer("0.9.0", "@CHECKSUMS@"),
            sample_installer("v0.9.0", &format!("{good_hash}  pair-aarch64-apple-darwin")),
            sample_installer("0.9.0", &format!("{upper_hash}  pair-aarch64-apple-darwin")),
            sample_installer("0.9.0", &format!("{short_hash}  pair-aarch64-apple-darwin")),
            sample_installer("0.9.0", &format!("{good_hash}  ../pair-aarch64-apple-darwin")),
            sample_installer("0.9.0", &format!("{good_hash}  other-binary")),
            sample_installer("0.9.0", &format!("{good_hash}  pair-aarch64-apple-darwin extra")),
            sample_installer(
                "0.9.0",
                &format!(
                    "{good_hash}  pair-aarch64-apple-darwin\n{good_hash}  pair-aarch64-apple-darwin"
                ),
            ),
            sample_installer("0.9.0", ""),
            "version='0.9.0'\nchecksums='\n".to_owned(),
            format!("checksums='\n{good_hash}  pair-aarch64-apple-darwin\n'\n"),
            format!(
                "version='0.9.0'\nversion='0.9.1'\nchecksums='\n{good_hash}  pair-aarch64-apple-darwin\n'\n"
            ),
        ];
        for case in cases {
            assert!(parse_installer(&case).is_err(), "expected failure for:\n{case}");
        }
    }

    #[test]
    fn platform_binary_mapping() {
        assert_eq!(platform_binary("macos", "aarch64").unwrap(), "pair-aarch64-apple-darwin");
        assert_eq!(platform_binary("macos", "x86_64").unwrap(), "pair-x86_64-apple-darwin");
        assert_eq!(platform_binary("linux", "aarch64").unwrap(), "pair-aarch64-unknown-linux-musl");
        assert_eq!(platform_binary("linux", "x86_64").unwrap(), "pair-x86_64-unknown-linux-musl");
        assert!(platform_binary("windows", "x86_64").is_err());
        assert!(platform_binary("linux", "riscv64").is_err());
    }

    #[test]
    fn redirect_policy_allows_only_github_https_hosts() {
        let base = "https://github.com/neilberget/pair/releases/latest/download/install.sh";
        let policy = OriginPolicy::GitHubHttps;

        for ok in [
            "https://github.com/neilberget/pair/releases/download/v0.9.0/install.sh",
            "https://github.com:443/neilberget/pair/releases/download/v0.9.0/install.sh",
            "https://objects.githubusercontent.com/github-production-release-asset-123/bin?sig=abc",
            "https://release-assets.githubusercontent.com/github-production-release-asset/456?sp=r",
            "/neilberget/pair/releases/download/v0.9.0/install.sh",
        ] {
            assert!(
                resolve_redirect(base, ok, &policy).is_ok(),
                "expected allowed redirect: {ok}"
            );
        }

        for bad in [
            "http://github.com/neilberget/pair/releases/download/v0.9.0/install.sh",
            "http://objects.githubusercontent.com/asset",
            "https://evil.example/install.sh",
            "https://github.com.evil.example/install.sh",
            "https://evil.github.com/install.sh",
            "https://raw.githubusercontent.com/neilberget/pair/main/install.sh",
            "https://github.com./neilberget/pair/releases/download/v0.9.0/install.sh",
            "https://github.com:8443/neilberget/pair/releases/download/v0.9.0/install.sh",
            "https://github.com@evil.example/install.sh",
            "https://user@github.com/neilberget/pair/releases/download/v0.9.0/install.sh",
            "//evil.example/install.sh",
            "//github.com/neilberget/pair/releases/download/v0.9.0/install.sh",
            "file:///etc/passwd",
            "ftp://github.com/install.sh",
            "https://github.com/path#frag",
            "https://github.com/path with space",
            "",
        ] {
            assert!(
                resolve_redirect(base, bad, &policy).is_err(),
                "expected rejected redirect: {bad:?}"
            );
        }
    }

    #[test]
    fn sha256_matches_known_vector() {
        assert_eq!(
            sha256_hex(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    struct ChunkedReader<'a> {
        data: &'a [u8],
        chunk: usize,
    }

    impl Read for ChunkedReader<'_> {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            let n = self.data.len().min(buf.len()).min(self.chunk);
            buf[..n].copy_from_slice(&self.data[..n]);
            self.data = &self.data[n..];
            Ok(n)
        }
    }

    #[test]
    fn binary_marker_search_handles_chunk_boundaries() {
        let mut payload = vec![b'x'; 64 * 1024 - 10];
        payload.extend_from_slice(PAIR_MARKER);
        payload.extend_from_slice(b"trailing");

        assert!(contains_bytes(Cursor::new(&payload), PAIR_MARKER).unwrap());
        assert!(
            contains_bytes(ChunkedReader { data: &payload, chunk: 7 }, PAIR_MARKER).unwrap()
        );
        assert!(!contains_bytes(Cursor::new(b"unrelated binary contents"), PAIR_MARKER).unwrap());
    }

    #[test]
    fn verify_destination_and_temp_file_cleanup() {
        let dir = temp_dir("dest");
        let not_pair = dir.join("other");
        fs::write(&not_pair, b"not pair").unwrap();
        assert!(verify_destination(&not_pair).is_err());

        let pair_bin = dir.join("pair");
        fs::write(&pair_bin, PAIR_MARKER).unwrap();
        assert!(verify_destination(&pair_bin).is_ok());

        let temp_path = {
            let tmp = TempFile::create_in(&dir, b"#!/bin/sh\necho 'pair 0.9.0'\n").unwrap();
            let p = tmp.path().to_path_buf();
            assert!(p.exists());
            let mode = fs::metadata(&p).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o755);
            verify_binary_version(&p, &Version::parse("0.9.0").unwrap()).unwrap();
            assert!(verify_binary_version(&p, &Version::parse("0.9.1").unwrap()).is_err());
            p
        };
        assert!(!temp_path.exists(), "temp file must be removed on drop");

        let tmp = TempFile::create_in(&dir, b"#!/bin/sh\necho 'pair 0.9.0'\n").unwrap();
        tmp.replace(&pair_bin).unwrap();
        assert_eq!(fs::read_to_string(&pair_bin).unwrap(), "#!/bin/sh\necho 'pair 0.9.0'\n");

        let _ = fs::remove_dir_all(&dir);
    }
}
