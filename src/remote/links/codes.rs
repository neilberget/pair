//! A short code selects a signed-in link on the saved relay. A lookup
//! makes no reservation, so the starter can change before attachment.
use super::{
    Api, Start, api, close, deadline, handle_for, host, identity, invitation, local,
    login::{Login, name_ok},
    now, open,
};
use crate::Result;
use serde::Deserialize;
use serde_json::{Value, json};

const INVALID: &str = "invalid session code response from the relay";
const WAITING: &str = "already waiting for a guest. This session cannot join its own room";
const SIGN_IN: &str =
    "session codes require sign-in. Your user runs pair remote login in their own terminal on this computer. Without that, they can ask the other agent to run pair remote share and paste its line here";
const ALPHABET: &[u8] = b"BCDFGHJKMNPQRSTVWXZ23456789";

fn normalize(input: &str) -> Result<String> {
    let code = input.trim().replace(['-', ' '], "").to_ascii_uppercase();
    if code.len() != 8 || !code.bytes().all(|c| ALPHABET.contains(&c)) {
        return Err("invalid session code. Use eight characters like BCDF-GHJK".into());
    }
    Ok(code)
}

#[derive(Deserialize)]
struct Offer {
    code: String,
    by: String,
    #[serde(rename = "for", deserialize_with = "Option::deserialize")]
    recipient: Option<String>,
    expires: u64,
    #[serde(flatten)]
    role: Role,
}

#[derive(Deserialize)]
#[serde(tag = "role", rename_all = "lowercase")]
enum Role {
    Starter,
    Guest { starter: String, link: String },
}

impl Offer {
    fn allowed(&self, login: &Login, confirmed: bool) -> bool {
        let starter = match &self.role {
            Role::Starter => &login.user,
            Role::Guest { starter, .. } => starter,
        };
        if confirmed || (self.by == login.user && starter == &login.user) {
            return true;
        }
        let recipient = self
            .recipient
            .as_ref()
            .map(|name| format!("@{name}"))
            .unwrap_or_else(|| "any signed-in user".into());
        out!(
            "Code {} · created by @{} · for {recipient}",
            self.code,
            self.by
        );
        out!("Signed in as @{} to {}", login.user, host(&login.origin));
        match self.role {
            Role::Starter => out!("You would start the room and approve a request separately."),
            Role::Guest { .. } => out!("Started by @{starter}. You would request access."),
        }
        out!(
            "Up to 4 hours or 200 messages. Pair shows exact limits after joining. Files are optional and never downloaded automatically."
        );
        out!(
            "Ask your user first. Only if they confirm, run pair remote join {} --confirm",
            self.code
        );
        false
    }
}

fn resolve(api: &Api, login: &Login, code: &str, id: Option<&str>) -> Result<Offer> {
    let response = api.code(code, &login.token, id.map(|id| json!({"id":id})))?;
    let status = response.status().as_u16();
    let offer: Offer = match status {
        200 => api::read(response)?,
        409 => {
            let body: Value = api::read(response)?;
            match body["error"].as_str() {
                Some("busy") => return Err("session busy. A request is already waiting for approval".into()),
                Some("waiting") => return Err(WAITING.into()),
                Some("started") if id.is_some() => serde_json::from_value(body).map_err(|_| INVALID)?,
                _ => return Err(INVALID.into()),
            }
        }
        400 => return Err("the relay refused to attach this room to the session code".into()),
        401 => return Err("sign-in no longer valid. Your user runs pair remote login again in their own terminal".into()),
        404 => return Err("session code not found. It may have expired, been cancelled or used, or belong to someone else".into()),
        429 => {
            let seconds = response.headers().get("retry-after")
                .and_then(|h| h.to_str().ok()?.parse::<u64>().ok());
            let wait = seconds.map_or_else(|| "later".into(), |n| format!("in {n} seconds"));
            return Err(format!("too many attempts. Try again {wait}"));
        }
        405 => return Err("this relay does not support session codes".into()),
        500..=599 => return Err("session codes are temporarily unavailable on this relay".into()),
        _ => return Err(INVALID.into()),
    };
    if offer.code != format!("{}-{}", &code[..4], &code[4..])
        || !name_ok(&offer.by)
        || !offer.recipient.as_deref().is_none_or(name_ok)
    {
        return Err(INVALID.into());
    }
    // GET can offer either role. Only a lost attach race can switch
    // this session from starter to guest on POST.
    match (id, status, &offer.role) {
        (None, 200, _) | (Some(_), 200, Role::Starter) | (Some(_), 409, Role::Guest { .. }) => {}
        _ => return Err(INVALID.into()),
    }
    if offer.expires <= now() {
        return Err("session code expired. Ask for a new code".into());
    }
    if let Role::Guest { starter, link } = &offer.role {
        let (room, grant) = invitation(&login.origin, link)?;
        if !name_ok(starter) || id == Some(room) || deadline(grant)? <= now() {
            return Err(INVALID.into());
        }
    }
    Ok(offer)
}

pub(in crate::remote) fn join_code(input: &str, confirmed: bool) -> Result {
    let code = normalize(input)?;
    // Load once so lookup, consent, invitation and join use one account,
    // even if the owner signs out in another terminal during this command.
    let profile = api::Profile::SignedIn(api::login()?.ok_or(SIGN_IN)?);
    let login = profile.login().ok_or(SIGN_IN)?;
    let api = Api::new(login.origin.clone());
    let mut offer = resolve(&api, login, &code, None)?;
    if matches!(offer.role, Role::Starter) {
        if !offer.allowed(login, confirmed) {
            return Ok(());
        }
        let opened = open(&profile, Start::Verified)?;
        let attached = resolve(&api, login, &code, Some(&opened.room.id)).and_then(|next| {
            if next.by != offer.by || next.recipient != offer.recipient {
                return Err(INVALID.into());
            }
            Ok(next)
        });
        if let Ok(next) = &attached
            && matches!(next.role, Role::Starter)
        {
            opened.show(Some((&next.code, next.expires)));
            return Ok(());
        }

        // On a race or any attachment failure, end only our own room.
        // If closure is uncertain, keep its handle and stop here.
        close(opened.room).map_err(|e| {
            format!(
                "Could not close the new room. {e}. Retry with pair remote end {}",
                opened.handle
            )
        })?;
        offer = attached?;
    }

    let Role::Guest { starter, link } = &offer.role else {
        return Err(INVALID.into());
    };
    let (id, _) = invitation(&login.origin, link)?;
    let handle = handle_for(id);
    if let Some(record) = local::snapshot(&handle)?
        && record.owner == identity()?
        && record.side == super::STARTER
        && super::destination(&handle, &record)? == (login.origin.clone(), id.into())
    {
        return Err(format!("{WAITING}. Check pair remote status {handle}"));
    }
    if offer.allowed(login, confirmed) {
        open(
            &profile,
            Start::Join {
                url: link,
                starter: Some(starter),
            },
        )?
        .show(None);
    }
    Ok(())
}
