//! The owner enters the code in a browser. Only this command sees the device
//! code, and only the selected relay ever receives it or the resulting token.
use super::{
    api::{self, Api},
    local,
};
use crate::Result;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::{
    thread::sleep,
    time::{Duration, Instant},
};

const INVALID: &str = "invalid sign-in response from the relay";
const EXPIRED: &str = "sign-in code expired. Run pair remote login again";

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Login {
    pub origin: String,
    pub token: String,
    pub user: String,
}

impl Login {
    pub fn validate(&self) -> Result {
        api::validate_origin(&self.origin)?;
        if !token_ok(&self.token) || !name_ok(&self.user) {
            return Err("invalid sign-in. Run pair remote login again in your own terminal".into());
        }
        Ok(())
    }
}

fn allowed(c: u8) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, b'.' | b'_' | b'-')
}

fn token_ok(token: &str) -> bool {
    (1..=128).contains(&token.len()) && token.bytes().all(allowed)
}

pub(super) fn name_ok(user: &str) -> bool {
    user.len() <= 32
        && user
            .as_bytes()
            .first()
            .is_some_and(u8::is_ascii_alphanumeric)
        && user.bytes().all(allowed)
}

fn label() -> String {
    let mut host = [0u8; 256];
    // SAFETY: the buffer is writable for the supplied length. Stop at the
    // first NUL even on systems where a truncated name lacks a terminator.
    if unsafe { libc::gethostname(host.as_mut_ptr().cast(), host.len()) } == 0 {
        let label: String = host
            .into_iter()
            .take_while(|&c| c != 0)
            .filter(|&c| allowed(c))
            .take(32)
            .map(char::from)
            .collect();
        if !label.is_empty() {
            return label;
        }
    }
    "pair".into()
}

#[derive(Deserialize)]
struct Device {
    device_code: String,
    user_code: String,
    verification_uri: String,
    verification_uri_complete: Option<String>,
    expires_in: u32,
    interval: u32,
}

fn address(origin: &str, uri: &str) -> bool {
    uri.strip_prefix(origin)
        .is_some_and(|path| path.starts_with('/'))
        && uri.bytes().all(|c| c.is_ascii_graphic() && c != b'\\')
}

impl Device {
    fn validate(&self, origin: &str) -> Result {
        if self.device_code.is_empty()
            || self.interval == 0
            || self.expires_in == 0
            || !(4..=16).contains(&self.user_code.len())
            || !self
                .user_code
                .bytes()
                .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == b'-')
            || !address(origin, &self.verification_uri)
        {
            return Err(INVALID.into());
        }
        Ok(())
    }

    fn poll(&self, api: &Api) -> Result<Login> {
        #[derive(Deserialize)]
        struct Granted {
            access_token: String,
            user: String,
        }
        #[derive(Deserialize)]
        struct Pending {
            error: String,
        }

        let lifetime = Duration::from_secs(self.expires_in.into());
        let started = Instant::now();
        let mut interval = Duration::from_secs(self.interval.into());
        loop {
            sleep(interval.min(lifetime.saturating_sub(started.elapsed())));
            if started.elapsed() >= lifetime {
                return Err(EXPIRED.into());
            }
            let reply = api.oauth("token", json!({"device_code": self.device_code}))?;
            match reply.status().as_u16() {
                200 => {
                    let grant: Granted = api::read(reply)?;
                    let login = Login {
                        origin: api.origin.clone(),
                        token: grant.access_token,
                        user: grant.user,
                    };
                    login.validate()?;
                    return Ok(login);
                }
                400 => match api::read::<Pending>(reply)?.error.as_str() {
                    "authorization_pending" => (),
                    "slow_down" => interval += Duration::from_secs(5),
                    "access_denied" => return Err("sign-in declined".into()),
                    "expired_token" => return Err(EXPIRED.into()),
                    _ => return Err(INVALID.into()),
                },
                _ => return Err("relay could not complete sign-in".into()),
            }
        }
    }
}

pub(in crate::remote) fn login(origin: Option<&str>) -> Result {
    let api = Api::new(api::login_origin(origin)?);
    let reply = api.oauth("device", json!({"label":label()}))?;
    if !matches!(reply.status().as_u16(), 200 | 201) {
        return Err(
            "cannot start sign-in. Check that this relay supports pair remote login".into(),
        );
    }
    let device: Device = api::read(reply)?;
    device.validate(&api.origin)?;
    out!(
        "Open {} and enter code {}",
        device.verification_uri,
        device.user_code
    );
    if let Some(uri) = &device.verification_uri_complete
        && address(&api.origin, uri)
    {
        out!("Or open {uri} and check that the code matches.");
    }
    let login = device.poll(&api)?;
    local::update_login(Some(&login))?;
    out!("Signed in as @{} to {}.", login.user, api.origin);
    Ok(())
}

pub(in crate::remote) fn logout() -> Result {
    let Some(login) = local::update_login(None)? else {
        out!("Not signed in.");
        return Ok(());
    };
    let confirmed = login.validate().is_ok()
        && Api::new(login.origin)
            .oauth("revoke", json!({"token": login.token}))
            .is_ok_and(|reply| reply.status() == 200);
    if confirmed {
        out!("Signed out. The relay confirmed revocation.");
    } else {
        out!(
            "Signed out locally. The relay did not confirm revocation. Revoke this device on the relay."
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_and_tokens_are_bounded_and_safe_to_use() {
        for ok in ["0", "Sam_9.-", &"A".repeat(32)] {
            assert!(name_ok(ok) && token_ok(ok));
        }
        for bad in ["", "a/b", "sam\n", "a b", "é", "a\x1b", &"a".repeat(129)] {
            assert!(!name_ok(bad) && !token_ok(bad));
        }
        for token_only in [".sam", "_", "-", &"a".repeat(128)] {
            assert!(!name_ok(token_only) && token_ok(token_only));
        }
        let label = label();
        assert!((1..=32).contains(&label.len()) && label.bytes().all(allowed));
    }

    #[test]
    fn only_same_origin_printable_addresses_and_short_codes() {
        let origin = "https://pair.example";
        let mut device = Device {
            device_code: "private".into(),
            user_code: "A1B-9".into(),
            verification_uri: format!("{origin}/device"),
            verification_uri_complete: None,
            expires_in: 60,
            interval: 1,
        };
        assert!(device.validate(origin).is_ok());
        assert!(address(origin, &format!("{origin}/device?code=A1B-9")));
        for path in [
            "",
            ".other.example/",
            "@other.example/",
            "/\n",
            "/\x1b[2J",
            "/ x",
            "/\u{202e}",
        ] {
            assert!(!address(origin, &format!("{origin}{path}")));
        }
        for code in ["ABC", "Abcd", "AB_C", "AB\nC", "AB.C", &"X".repeat(17)] {
            device.user_code = code.into();
            assert!(device.validate(origin).is_err());
        }
    }
}
