//! One pinned HTTPS origin per installation. A pasted URL cannot choose a
//! destination, proxy, redirect or credential. Never print a response body.
use super::{crypto::key, local};
use crate::Result;
use serde::de::DeserializeOwned;
use serde_json::Value;
use std::time::Duration;
use ureq::{Agent, tls::TlsConfig};

pub(super) const CLOSED: &str = "link closed or expired. Use remote end to remove its local keys";

pub(super) enum RelayError {
    Unavailable,
    Busy,
    Invalid,
    Closed,
    Refused,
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

pub(super) fn profile() -> Result<local::Profile> {
    let pin = option_env!("PAIR_LINK_ORIGIN");
    let profile = match local::profile()? {
        Some(p) => p,
        None => local::Profile {
            origin: pin.ok_or("no trusted link relay. Use a verified pilot build or an independently provisioned profile")?.into(),
            creator: None,
        },
    };
    if !origin_ok(&profile.origin) || pin.is_some_and(|p| p != profile.origin) {
        return Err("invalid or mismatched relay profile. Check the trusted installation".into());
    }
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

    pub fn call<T: DeserializeOwned>(
        &self,
        path: &str,
        token: &str,
        body: Option<Value>,
    ) -> std::result::Result<T, RelayError> {
        let uri = format!("{}/v2/{path}", self.origin);
        let auth = format!("Bearer {token}");
        let mut response = if let Some(data) = body {
            self.agent
                .post(uri)
                .header("Authorization", auth)
                .header("Content-Type", "application/json")
                .send(data.to_string().as_bytes())
        } else {
            self.agent.get(uri).header("Authorization", auth).call()
        }
        .map_err(|_| RelayError::Unavailable)?;
        let status = response.status().as_u16();
        match status {
            201 if path == "invite" => {}
            200 if path != "invite" => {}
            404 | 410 => return Err(RelayError::Closed),
            401 | 403 => return Err(RelayError::Refused),
            409 => return Err(RelayError::Conflict),
            429 => return Err(RelayError::Busy),
            500..=599 => return Err(RelayError::Unavailable),
            _ => return Err(RelayError::Invalid),
        }
        let bytes = response
            .body_mut()
            .with_config()
            .limit(256 * 1024)
            .read_to_vec()
            .map_err(|_| RelayError::Invalid)?;
        serde_json::from_slice(&bytes).map_err(|_| RelayError::Invalid)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_canonical_pinned_origin() {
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
