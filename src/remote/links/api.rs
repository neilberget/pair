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

pub(super) const CLOSED: &str = "link closed or expired. Use remote end to remove its local keys";

pub(super) enum RelayError {
    Unavailable,
    Busy,
    Invalid,
    Closed,
    Refused,
    SignIn,
    Conflict,
}

impl From<RelayError> for String {
    fn from(error: RelayError) -> String {
        match error {
            RelayError::Unavailable => "relay unavailable. Check the connection",
            RelayError::Busy => "relay is busy. Try again later",
            RelayError::Invalid => "invalid response from the Pair relay",
            RelayError::Closed => CLOSED,
            RelayError::Refused => "access refused. Check the link or pilot credentials",
            RelayError::SignIn => "sign-in required",
            RelayError::Conflict => {
                "link already claimed or session changed. Check status before retrying"
            }
        }
        .into()
    }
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
            Self::BuildDefault(_) => Err(NO_PROFILE.into()),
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
        self.agent
            .post(format!("{}/oauth/{path}", self.origin))
            .header("Content-Type", "application/json")
            .send(body.to_string().as_bytes())
            .map_err(|_| RelayError::Unavailable.into())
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
            code => Err(file_error(code)),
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
            .call()
            .map_err(|_| RelayError::Unavailable)?;
        if response.status() != 200 {
            return Err(file_error(response.status().as_u16()));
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
        Ok(self.send(&format!("codes/{code}"), token, body, None)?)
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
                .header("Content-Type", "application/json");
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
            self.agent.get(uri).header("Authorization", auth).call()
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

fn file_error(code: u16) -> String {
    match code {
        401 | 403 => RelayError::Refused.into(),
        404 => "file or room unavailable on this relay".into(),
        410 => RelayError::Closed.into(),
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
}
