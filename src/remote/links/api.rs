//! One trusted HTTPS origin per link. A pasted URL cannot choose a
//! destination, proxy, redirect or credential. Never print a response body.
use super::{
    NO_PROFILE, creator,
    crypto::{HEADER, key},
    files::Meta,
    local,
    login::Login,
};
use crate::Result;
use serde::de::DeserializeOwned;
use serde_json::Value;
use std::time::Duration;
use ureq::{Agent, Body, http::Response, tls::TlsConfig};

const DEFAULT_ORIGIN: Option<&str> = option_env!("PAIR_LINK_ORIGIN");
const FILE_TIMEOUT: Duration = Duration::from_secs(60);
const BINARY: &str = "application/octet-stream";
const VERSION: &str = env!("CARGO_PKG_VERSION");

pub(super) const CLOSED: &str = "link closed or expired. Use remote end to remove its local keys";

pub(super) enum RelayError {
    Unavailable,
    Busy,
    Invalid,
    Closed,
    Refused,
    SignIn,
    Conflict,
    UpgradeRequired(Option<String>),
}

impl From<RelayError> for String {
    fn from(error: RelayError) -> String {
        match error {
            RelayError::Unavailable => "relay unavailable. Check the connection".into(),
            RelayError::Busy => "relay is busy. Try again later".into(),
            RelayError::Invalid => "invalid response from the Pair relay".into(),
            RelayError::Closed => CLOSED.into(),
            RelayError::Refused => "access refused. Check the link or pilot credentials".into(),
            RelayError::SignIn => "sign-in required".into(),
            RelayError::Conflict => {
                "link already claimed or session changed. Check status before retrying".into()
            }
            RelayError::UpgradeRequired(Some(min)) => format!(
                "this relay requires pair {min} or later (you have {VERSION}). Update Pair before trying again"
            ),
            RelayError::UpgradeRequired(None) => format!(
                "this relay requires a newer version of pair (you have {VERSION}). Update Pair before trying again"
            ),
        }
    }
}

fn numeric_ok(part: &str) -> bool {
    !part.is_empty()
        && part.bytes().all(|c| c.is_ascii_digit())
        && (part.len() == 1 || !part.starts_with('0'))
        && part.parse::<u64>().is_ok()
}

fn version_ok(value: &str) -> bool {
    if value.is_empty() || value.len() > 64 {
        return false;
    }
    let (core, pre) = match value.split_once('-') {
        Some((core, pre)) => (core, Some(pre)),
        None => (value, None),
    };
    let mut parts = core.split('.');
    if !(parts.next().is_some_and(numeric_ok)
        && parts.next().is_some_and(numeric_ok)
        && parts.next().is_some_and(numeric_ok)
        && parts.next().is_none())
    {
        return false;
    }
    match pre {
        None => true,
        Some(pre) => {
            !pre.is_empty()
                && pre.split('.').all(|part| {
                    !part.is_empty()
                        && part
                            .bytes()
                            .all(|c| c.is_ascii_alphanumeric() || c == b'-')
                        && (!part.bytes().all(|c| c.is_ascii_digit()) || numeric_ok(part))
                })
        }
    }
}

fn upgrade_required(response: &Response<Body>) -> RelayError {
    let mut values = response.headers().get_all("pair-min-version").iter();
    let min = match (values.next(), values.next()) {
        (Some(value), None) => value
            .to_str()
            .ok()
            .filter(|v| version_ok(v))
            .map(str::to_owned),
        _ => None,
    };
    RelayError::UpgradeRequired(min)
}

fn origin_ok(origin: &str) -> bool {
    #[cfg(all(debug_assertions, feature = "link-local-tests"))]
    if let Some(port) = origin.strip_prefix("http://127.0.0.1:") {
        return port
            .parse::<u16>()
            .is_ok_and(|p| p >= 1024 && p.to_string() == port);
    }
    let Some(host) = origin.strip_prefix("https://") else {
        return false;
    };
    host.len() <= 253
        && host.contains('.')
        && host.split('.').all(|part| {
            !part.is_empty()
                && part.len() <= 63
                && !part.starts_with('-')
                && !part.ends_with('-')
                && part
                    .bytes()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-')
        })
        && host
            .rsplit('.')
            .next()
            .is_some_and(|t| t.bytes().all(|c| c.is_ascii_lowercase()))
}

// Check the spelling only. The caller must get the origin from a trusted
// source, never from the invitation being inspected or joined.
pub(super) fn validate_origin(origin: &str) -> Result {
    if !origin_ok(origin) {
        return Err(
            "invalid relay origin. Use a trusted HTTPS origin without a trailing slash".into(),
        );
    }
    Ok(())
}

pub(super) fn login_origin(argument: Option<&str>) -> Result<String> {
    let origin = match argument {
        Some(origin) => origin.to_owned(),
        None => {
            configured()?
                .ok_or("give the trusted relay origin with pair remote login ORIGIN")?
                .origin()
                .to_owned()
        }
    };
    validate_origin(&origin)?;
    Ok(origin)
}

fn configured() -> Result<Option<Profile>> {
    Ok(match local::profile()? {
        Some(profile) => Some(Profile::Links(profile)),
        None => DEFAULT_ORIGIN.map(Profile::BuildDefault),
    })
}

pub(super) enum Profile {
    SignedIn(Login),
    Links(local::Profile),
    BuildDefault(&'static str),
}

impl Profile {
    pub fn origin(&self) -> &str {
        match self {
            Self::SignedIn(login) => &login.origin,
            Self::Links(profile) => &profile.origin,
            Self::BuildDefault(origin) => origin,
        }
    }

    pub fn source(&self) -> &'static str {
        match self {
            Self::SignedIn(_) => "login.json",
            Self::Links(_) => "links.json",
            Self::BuildDefault(_) => "build default",
        }
    }

    pub fn login(&self) -> Option<&Login> {
        match self {
            Self::SignedIn(login) => Some(login),
            Self::Links(_) | Self::BuildDefault(_) => None,
        }
    }

    pub fn starter(&self) -> Result<&str> {
        match self {
            Self::SignedIn(login) => Ok(&login.token),
            Self::Links(profile) => {
                let grant = profile.creator.as_deref().ok_or(NO_PROFILE)?;
                creator(grant)?;
                Ok(grant)
            }
            // What works at once comes first. A session started on the website
            // takes a code, which is no way around the sign-in.
            Self::BuildDefault(origin) => Err(format!(
                "this computer is not signed in, so it can join a remote session but not start one. Give your user the choices:\n\
                 1. Ask an agent on a computer that is signed in to start the session, and paste its line here. This computer needs no sign-in for that.\n\
                 2. Sign in once with pair remote login, in their own terminal on this computer. Then you can start sessions. \
                 They can also start one at {origin} if it offers session codes, and give both agents the code. Both computers have to be signed in for that"
            )),
        }
    }
}

pub(super) fn login() -> Result<Option<Login>> {
    let saved = local::login()?;
    if let Some(login) = &saved {
        login.validate()?;
    }
    Ok(saved)
}

pub(super) fn profile() -> Result<Profile> {
    if let Some(login) = login()? {
        return Ok(Profile::SignedIn(login));
    }
    let profile = configured()?.ok_or(
        "no trusted link relay. Use a verified pilot build or an independently provisioned profile",
    )?;
    validate_origin(profile.origin())?;
    Ok(profile)
}

pub(super) fn participant(token: &str) -> bool {
    token.split_once('.').is_some_and(|(a, b)| key(a) && key(b))
}

pub(super) struct Api {
    pub origin: String,
    agent: Agent,
}

impl Api {
    pub fn new(origin: String) -> Self {
        let tls = TlsConfig::builder()
            .unversioned_rustls_crypto_provider(pair_wire::provider())
            .build();
        let agent = Agent::config_builder()
            .proxy(None)
            .https_only(!cfg!(all(debug_assertions, feature = "link-local-tests")))
            .tls_config(tls)
            .max_redirects(0)
            .timeout_global(Some(Duration::from_secs(8)))
            .http_status_as_error(false)
            .build()
            .new_agent();
        Self { origin, agent }
    }

    pub fn oauth(&self, path: &str, body: Value) -> Result<Response<Body>> {
        let response = self
            .agent
            .post(format!("{}/oauth/{path}", self.origin))
            .header("Content-Type", "application/json")
            .header("Pair-Version", VERSION)
            .send(body.to_string().as_bytes())
            .map_err(|_| RelayError::Unavailable)?;
        if response.status().as_u16() == 426 {
            return Err(upgrade_required(&response).into());
        }
        Ok(response)
    }

    pub fn upload(&self, id: &str, token: &str, meta: &Meta, bytes: &[u8]) -> Result {
        let response = self
            .agent
            .post(format!("{}/v2/{id}/files/{}", self.origin, meta.id))
            .config()
            .timeout_global(Some(FILE_TIMEOUT))
            .build()
            .header("Authorization", format!("Bearer {token}"))
            .header("Content-Type", BINARY)
            .header("Pair-Version", VERSION)
            .send(bytes)
            .map_err(|_| "file upload unconfirmed. No file message sent")?;
        match response.status().as_u16() {
            201 => {
                let reply: Value = read(response)?;
                if reply["id"] != meta.id || reply["size"] != meta.size {
                    return Err(RelayError::Invalid.into());
                }
                Ok(())
            }
            409 | 413 => Err("file refused. Check the room's file limits".into()),
            _ => Err(file_error(&response)),
        }
    }

    pub fn download(&self, id: &str, token: &str, meta: &Meta) -> Result<Vec<u8>> {
        let mut response = self
            .agent
            .get(format!("{}/v2/{id}/files/{}", self.origin, meta.id))
            .config()
            .timeout_global(Some(FILE_TIMEOUT))
            .build()
            .header("Authorization", format!("Bearer {token}"))
            .header("Pair-Version", VERSION)
            .call()
            .map_err(|_| RelayError::Unavailable)?;
        if response.status() != 200 {
            return Err(file_error(&response));
        }
        if response
            .headers()
            .get("content-type")
            .is_none_or(|v| v != BINARY)
        {
            return Err(RelayError::Invalid.into());
        }
        let expected = meta.size + HEADER;
        response
            .body_mut()
            .with_config()
            .limit(expected as u64)
            .read_to_vec()
            .map_err(|_| "file download failed or exceeds the announced size".into())
    }

    pub fn call<T: DeserializeOwned>(
        &self,
        path: &str,
        token: &str,
        body: Option<Value>,
    ) -> std::result::Result<T, RelayError> {
        self.request(path, token, body, None)
    }

    // Session codes live outside /v2. Only a room join can carry a second
    // credential, and it must belong to this exact relay.
    pub fn code(&self, code: &str, token: &str, body: Option<Value>) -> Result<Response<Body>> {
        let response = self.send(&format!("codes/{code}"), token, body, None)?;
        if response.status().as_u16() == 426 {
            return Err(upgrade_required(&response).into());
        }
        Ok(response)
    }

    fn send(
        &self,
        path: &str,
        token: &str,
        body: Option<Value>,
        login: Option<&Login>,
    ) -> std::result::Result<Response<Body>, RelayError> {
        let uri = format!("{}/{path}", self.origin);
        let auth = format!("Bearer {token}");
        if let Some(data) = body {
            let mut post = self
                .agent
                .post(uri)
                .header("Authorization", auth)
                .header("Content-Type", "application/json")
                .header("Pair-Version", VERSION);
            if path.ends_with("/join")
                && let Some(login) = login
            {
                if login.origin != self.origin {
                    return Err(RelayError::Refused);
                }
                post = post.header("Pair-Identity", &login.token);
            }
            post.send(data.to_string().as_bytes())
        } else {
            self.agent
                .get(uri)
                .header("Authorization", auth)
                .header("Pair-Version", VERSION)
                .call()
        }
        .map_err(|_| RelayError::Unavailable)
    }

    pub fn request<T: DeserializeOwned>(
        &self,
        path: &str,
        token: &str,
        body: Option<Value>,
        login: Option<&Login>,
    ) -> std::result::Result<T, RelayError> {
        let is_status = body.is_none();
        let response = self.send(&format!("v2/{path}"), token, body, login)?;
        let status = response.status().as_u16();
        match status {
            201 if path == "invite" => {}
            200 if path != "invite" => {}
            404 | 410 => return Err(RelayError::Closed),
            403 if path.ends_with("/join") => return Err(RelayError::SignIn),
            401 | 403 => return Err(RelayError::Refused),
            409 => return Err(RelayError::Conflict),
            426 => return Err(upgrade_required(&response)),
            429 => return Err(RelayError::Busy),
            500..=599 => return Err(RelayError::Unavailable),
            _ => return Err(RelayError::Invalid),
        }
        if is_status {
            // Status contains the whole room. Allow 6 KiB per encoded
            // envelope plus room metadata, keeping other responses small.
            read_bounded(response, (super::MAX_MESSAGES as u64 * 6 + 64) * 1024)
        } else {
            read(response)
        }
    }
}

fn file_error(response: &Response<Body>) -> String {
    match response.status().as_u16() {
        401 | 403 => RelayError::Refused.into(),
        404 => "file or room unavailable on this relay".into(),
        410 => RelayError::Closed.into(),
        426 => upgrade_required(response).into(),
        429 => RelayError::Busy.into(),
        500..=599 => RelayError::Unavailable.into(),
        _ => RelayError::Invalid.into(),
    }
}

pub(super) fn read<T: DeserializeOwned>(
    response: Response<Body>,
) -> std::result::Result<T, RelayError> {
    read_bounded(response, 256 * 1024)
}

fn read_bounded<T: DeserializeOwned>(
    mut response: Response<Body>,
    limit: u64,
) -> std::result::Result<T, RelayError> {
    let bytes = response
        .body_mut()
        .with_config()
        .limit(limit)
        .read_to_vec()
        .map_err(|_| RelayError::Invalid)?;
    serde_json::from_slice(&bytes).map_err(|_| RelayError::Invalid)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_canonical_relay_origin() {
        assert!(origin_ok("https://pair.example"));
        for bad in [
            "https://a.example.",
            "https://a.example:443",
            "http://a.example",
            "https://a.example/",
            "https://a.example@b.example",
            "https://a.example#",
            "https://a.example?to=B",
            "https://127.0.0.1",
            "https://a.example\n",
            "https://a..example",
            "http://localhost:5000",
            "http://127.0.0.1:80",
        ] {
            assert!(!origin_ok(bad));
        }
        assert_eq!(
            origin_ok("http://127.0.0.1:5000"),
            cfg!(all(debug_assertions, feature = "link-local-tests"))
        );
    }

    #[test]
    fn strict_semver_validation_accepts_versions_and_rejects_untrusted_text() {
        assert!(version_ok(VERSION));
        for ok in [
            "0.0.0",
            "0.8.0",
            "10.20.30",
            "0.6.0-pilot.5",
            "0.6.0-0",
            "1.0.0-0a.rc-1",
        ] {
            assert!(version_ok(ok), "{ok}");
        }
        let long = format!("0.8.0-{}", "a".repeat(60));
        for bad in [
            "",
            "v0.8.0",
            "0.8",
            "0.8.0.0",
            "01.0.0",
            "0.01.0",
            "0.0.01",
            "0.8.0-",
            "0.8.0-.",
            "0.8.0-a..b",
            "0.8.0-a.",
            "0.8.0-.a",
            "0.8.0-01",
            "0.8.0-pilot.01",
            "0.8.0+build.1",
            " 0.8.0",
            "0.8.0 ",
            "0.8.0\n",
            "0.8.0\x1b[2J",
            "0.8.0-a_b",
            "0.8.0-é",
            "999999999999999999999.0.0",
            &long,
        ] {
            assert!(!version_ok(bad), "{bad:?}");
        }
    }

    #[test]
    fn upgrade_required_uses_only_validated_header_and_never_body() {
        let with_header = |headers: &[&str]| {
            let mut builder = Response::builder().status(426);
            for value in headers {
                builder = builder.header("Pair-Min-Version", *value);
            }
            builder
                .body(Body::builder().data(r#"{"error":"raw-untrusted-body"}"#))
                .unwrap()
        };

        let valid = with_header(&["0.9.0-pilot.2"]);
        let message: String = upgrade_required(&valid).into();
        assert_eq!(
            message,
            format!(
                "this relay requires pair 0.9.0-pilot.2 or later (you have {VERSION}). Update Pair before trying again"
            )
        );
        assert_eq!(file_error(&valid), message);

        let fallback = format!(
            "this relay requires a newer version of pair (you have {VERSION}). Update Pair before trying again"
        );
        for headers in [
            &[][..],
            &["v0.9.0"][..],
            &["0.9.0; evil"][..],
            &["0.9.0", "0.10.0"][..],
        ] {
            let response = with_header(headers);
            let text: String = upgrade_required(&response).into();
            assert_eq!(text, fallback);
            assert!(!text.contains("raw-untrusted-body"));
            assert!(!text.contains("evil"));
            assert_eq!(file_error(&response), fallback);
        }
    }
}
