// Copyright (c) 2027 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! The sign-in protocol: a code to type (RFC 8628), a browser that comes back
//! (PKCE with S256), and the renewal of a token.

use std::time::{Duration, Instant};

use base64ct::{Base64UrlUnpadded, Encoding};
use chrono::{DateTime, SecondsFormat, Utc};
use joy_plugin_sdk::http::{self, Response};
use joy_plugin_sdk::secrets;
use joy_plugin_sdk::ui::{self, Redirect};
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::accounts::Tokens;
use crate::refused::{Answer, Refused, Why};
use crate::say;
use crate::site::{Site, CLIENT_SECRET};

/// How long a browser may take to come back.
const BROWSER_S: u32 = 10 * 60;
/// A token that ends within this time counts as ended.
const SPARE_S: i64 = 60;

/// What a server hands out for a sign-in.
#[derive(Clone, PartialEq, Eq)]
pub struct Grant {
    pub tokens: Tokens,
    /// Empty when the server did not say.
    pub scopes: Vec<String>,
}

/// One answer of the token address.
enum Reply {
    Granted(Grant),
    Pending,
    SlowDown,
    /// The server's word for the end, and its sentence.
    Ended(String, String),
}

/// How a renewal ended.
pub enum Renewed {
    Granted(Grant),
    /// The server does not take this refresh token any more.
    Spent,
    Refused(Refused),
}

fn client_secret(site: &Site) -> Option<String> {
    secrets::get(secrets::Scope::Server, &site.address, CLIENT_SECRET)
        .ok()
        .flatten()
        .filter(|secret| !secret.is_empty())
}

/// Signs a person in. `extra` is what the server wants besides the usual in the
/// address the browser opens.
pub fn sign_in(
    site: &Site,
    client_id: &str,
    scopes: &str,
    extra: &[(&str, &str)],
) -> Answer<Grant> {
    let secret = client_secret(site);
    match (&site.device, ui::open_redirect()) {
        (Some(device), redirect) if secret.is_none() && returns_here(redirect.as_ref()) => {
            with_code(site, client_id, scopes, device)
        }
        (_, Some(redirect)) => {
            with_browser(site, client_id, scopes, secret.as_deref(), &redirect, extra)
        }
        (_, None) => Err(Refused::new(
            Why::Unavailable,
            format!("no browser can come back here from {}", site.name),
        )),
    }
}

/// Whether the browser would come back to the person's own machine, or to
/// nowhere.
fn returns_here(redirect: Option<&Redirect>) -> bool {
    redirect.is_none_or(|redirect| redirect.address.starts_with("http://127.0.0.1:"))
}

fn with_code(site: &Site, client_id: &str, scopes: &str, device: &str) -> Answer<Grant> {
    let response = post(device, &[("client_id", client_id), ("scope", scopes)])?;
    let started = device_code(&response.body)
        .ok_or_else(|| unusable(site, &response))?
        .map_err(|(word, said)| ended(site, &word, &said))?;
    say(format!("Open {}", started.address));
    say(format!("Enter the code {}", started.code));
    say(format!(
        "Waiting for you; the code is good for {}.",
        minutes(started.expires_s)
    ));
    ui::open_url(started.complete.as_deref().unwrap_or(&started.address));

    let until = Instant::now() + Duration::from_secs(started.expires_s);
    let mut wait = Duration::from_secs(started.interval_s);
    loop {
        if ui::cancelled() {
            return Err(Refused::new(Why::Failed, "the sign-in was cancelled"));
        }
        if Instant::now() + wait >= until {
            return Err(ended(site, "expired_token", ""));
        }
        std::thread::sleep(wait);
        let asked = ask_token(
            site,
            &[
                ("client_id", client_id),
                ("device_code", &started.secret),
                ("grant_type", "urn:ietf:params:oauth:grant-type:device_code"),
            ],
        );
        match asked {
            Ok(Reply::Granted(grant)) => return Ok(grant),
            Ok(Reply::Pending) => {}
            Ok(Reply::SlowDown) => wait += Duration::from_secs(5),
            Ok(Reply::Ended(word, said)) => return Err(ended(site, &word, &said)),
            Err(refused) if refused.passes() => {}
            Err(refused) => return Err(refused),
        }
    }
}

fn with_browser(
    site: &Site,
    client_id: &str,
    scopes: &str,
    secret: Option<&str>,
    redirect: &Redirect,
    extra: &[(&str, &str)],
) -> Answer<Grant> {
    let verifier = verifier();
    let challenge = challenge(&verifier);
    let mut query = vec![
        ("client_id", client_id),
        ("redirect_uri", redirect.address.as_str()),
        ("response_type", "code"),
        ("scope", scopes),
        ("state", redirect.state.as_str()),
        ("code_challenge", challenge.as_str()),
        ("code_challenge_method", "S256"),
    ];
    query.extend(extra);
    let address = format!("{}?{}", site.authorize, http::form(&query));
    if !ui::open_url(&address) {
        say(format!("Open {address}"));
    }
    say(format!(
        "Waiting for you; you have {}.",
        minutes(BROWSER_S.into())
    ));
    let came_back = ui::await_redirect(&redirect.state, BROWSER_S)
        .ok_or_else(|| ended(site, "expired_token", ""))?;
    if let Some(word) = from_query(&came_back, "error") {
        let said = from_query(&came_back, "error_description").unwrap_or_default();
        return Err(ended(site, &word, &said));
    }
    let code = from_query(&came_back, "code")
        .ok_or_else(|| ended(site, "no_code", "the browser came back without a code"))?;
    let mut form = vec![
        ("client_id", client_id),
        ("code", code.as_str()),
        ("code_verifier", verifier.as_str()),
        ("grant_type", "authorization_code"),
        ("redirect_uri", redirect.address.as_str()),
    ];
    form.extend(secret.map(|secret| ("client_secret", secret)));
    match ask_token(site, &form)? {
        Reply::Granted(grant) => Ok(grant),
        Reply::Ended(word, said) => Err(ended(site, &word, &said)),
        Reply::Pending | Reply::SlowDown => Err(ended(site, "no_token", "")),
    }
}

/// Spends the refresh token. The server may hand out a new one, and then the
/// old one is worth nothing.
pub fn renew(site: &Site, client_id: &str, refresh: &str) -> Renewed {
    let secret = client_secret(site);
    let mut form = vec![
        ("client_id", client_id),
        ("grant_type", "refresh_token"),
        ("refresh_token", refresh),
    ];
    form.extend(secret.as_deref().map(|secret| ("client_secret", secret)));
    match ask_token(site, &form) {
        Ok(Reply::Granted(mut grant)) => {
            grant
                .tokens
                .refresh
                .get_or_insert_with(|| refresh.to_string());
            Renewed::Granted(grant)
        }
        Ok(Reply::Ended(word, said)) if spent(&word, &said) => Renewed::Spent,
        Ok(Reply::Ended(word, said)) => Renewed::Refused(Refused::new(
            Why::Failed,
            format!(
                "{} does not renew the sign-in: {}",
                site.name,
                sentence(&word, &said)
            ),
        )),
        Ok(Reply::Pending | Reply::SlowDown) => Renewed::Refused(Refused::too_many(&site.name)),
        Err(refused) => Renewed::Refused(refused),
    }
}

fn spent(word: &str, said: &str) -> bool {
    match word {
        "invalid_grant" | "bad_refresh_token" => true,
        "unauthorized_client" => said.contains("already used"),
        _ => false,
    }
}

fn post(address: &str, form: &[(&str, &str)]) -> Answer<Response> {
    Ok(http::post(address)
        .header("Accept", "application/json")
        .header("User-Agent", "joy")
        .form(form)
        .without_redirects()
        .send()?)
}

fn ask_token(site: &Site, form: &[(&str, &str)]) -> Answer<Reply> {
    let response = post(&site.token, form)?;
    reply(&response.body, Utc::now()).ok_or_else(|| unusable(site, &response))
}

/// An answer that is none of the protocol. Its text may hold a secret, so only
/// the status is told.
fn unusable(site: &Site, response: &Response) -> Refused {
    let why = match response.status {
        429 | 500.. => Why::Unreachable,
        _ => Why::Failed,
    };
    Refused::new(
        why,
        format!(
            "{} did not answer the sign-in ({})",
            site.name, response.status
        ),
    )
}

fn reply(body: &[u8], now: DateTime<Utc>) -> Option<Reply> {
    let body: Value = serde_json::from_slice(body).ok()?;
    if let Some((word, said)) = failure(&body) {
        return Some(match word.as_str() {
            "authorization_pending" => Reply::Pending,
            "slow_down" => Reply::SlowDown,
            _ => Reply::Ended(word, said),
        });
    }
    let expires_at = number(&body, "expires_in")
        .filter(|seconds| *seconds > 0)
        .map(|seconds| now + chrono::Duration::seconds(seconds.min(i64::from(u32::MAX))))
        .map(|at| at.to_rfc3339_opts(SecondsFormat::Secs, true));
    Some(Reply::Granted(Grant {
        tokens: Tokens {
            access: text(&body, "access_token")?,
            refresh: text(&body, "refresh_token"),
            expires_at,
        },
        scopes: scopes(&text(&body, "scope").unwrap_or_default()),
    }))
}

fn failure(body: &Value) -> Option<(String, String)> {
    let word = text(body, "error")?;
    Some((word, text(body, "error_description").unwrap_or_default()))
}

struct DeviceCode {
    secret: String,
    code: String,
    address: String,
    complete: Option<String>,
    expires_s: u64,
    interval_s: u64,
}

fn device_code(body: &[u8]) -> Option<Result<DeviceCode, (String, String)>> {
    let body: Value = serde_json::from_slice(body).ok()?;
    if let Some(failure) = failure(&body) {
        return Some(Err(failure));
    }
    let seconds = |key, usual| {
        number(&body, key)
            .and_then(|n| n.try_into().ok())
            .unwrap_or(usual)
    };
    Some(Ok(DeviceCode {
        secret: text(&body, "device_code")?,
        code: text(&body, "user_code")?,
        address: text(&body, "verification_uri").or_else(|| text(&body, "verification_url"))?,
        complete: text(&body, "verification_uri_complete"),
        expires_s: seconds("expires_in", 900),
        interval_s: seconds("interval", 5).max(1),
    }))
}

fn text(body: &Value, key: &str) -> Option<String> {
    let text = body.get(key)?.as_str()?.trim();
    (!text.is_empty()).then(|| text.to_string())
}

fn number(body: &Value, key: &str) -> Option<i64> {
    let value = body.get(key)?;
    value.as_i64().or_else(|| value.as_str()?.parse().ok())
}

/// A list of scopes as the servers write it, with commas or blanks.
pub fn scopes(text: &str) -> Vec<String> {
    text.split([',', ' '])
        .filter(|scope| !scope.is_empty())
        .map(str::to_string)
        .collect()
}

fn ended(site: &Site, word: &str, said: &str) -> Refused {
    let text = match word {
        "access_denied" => format!("the sign-in to {} was refused there", site.name),
        "expired_token" => format!("nobody finished the sign-in to {} in time", site.name),
        _ => format!(
            "{} refuses the sign-in: {}",
            site.name,
            sentence(word, said)
        ),
    };
    Refused::new(Why::Denied, text)
}

fn sentence(word: &str, said: &str) -> String {
    let said: String = said.chars().filter(|c| !c.is_control()).take(300).collect();
    match said.is_empty() {
        true => word.to_string(),
        false => said,
    }
}

fn minutes(seconds: u64) -> String {
    match seconds.div_ceil(60) {
        1 => "1 minute".to_string(),
        minutes => format!("{minutes} minutes"),
    }
}

fn verifier() -> String {
    Base64UrlUnpadded::encode_string(&wasip2::random::random::get_random_bytes(32))
}

fn challenge(verifier: &str) -> String {
    Base64UrlUnpadded::encode_string(&Sha256::digest(verifier.as_bytes()))
}

/// Names a secret without telling it.
pub fn fingerprint(secret: &str) -> String {
    Base64UrlUnpadded::encode_string(&Sha256::digest(secret.as_bytes())[..9])
}

fn from_query(query: &str, name: &str) -> Option<String> {
    query
        .split('&')
        .filter_map(|pair| pair.split_once('='))
        .find(|(key, _)| *key == name)
        .map(|(_, value)| decode(value))
        .filter(|value| !value.is_empty())
}

fn decode(text: &str) -> String {
    let mut bytes = Vec::with_capacity(text.len());
    let mut rest = text.as_bytes();
    while let [first, after @ ..] = rest {
        rest = after;
        match first {
            b'+' => bytes.push(b' '),
            b'%' => {
                let hex = after.get(..2).and_then(|hex| std::str::from_utf8(hex).ok());
                match hex.and_then(|hex| u8::from_str_radix(hex, 16).ok()) {
                    Some(byte) => {
                        bytes.push(byte);
                        rest = &after[2..];
                    }
                    None => bytes.push(b'%'),
                }
            }
            byte => bytes.push(*byte),
        }
    }
    String::from_utf8_lossy(&bytes).into_owned()
}

/// Seconds until `expires_at`, `None` when the token does not end.
pub fn left(expires_at: Option<&str>, now: DateTime<Utc>) -> Option<i64> {
    let at = DateTime::parse_from_rfc3339(expires_at?).ok()?;
    Some((at.with_timezone(&Utc) - now).num_seconds())
}

/// Whether the token has to be renewed before it is used.
pub fn ends_soon(tokens: &Tokens) -> bool {
    left(tokens.expires_at.as_deref(), Utc::now()).is_some_and(|left| left <= SPARE_S)
}

/// Whether the token is of no use any more.
pub fn has_ended(tokens: &Tokens) -> bool {
    left(tokens.expires_at.as_deref(), Utc::now()).is_some_and(|left| left <= 0)
}

/// For how many seconds joy may use the token without asking again.
pub fn reuse_s(expires_at: Option<&str>) -> u32 {
    const LONGEST: i64 = 300;
    let left = left(expires_at, Utc::now()).map_or(LONGEST, |left| left - SPARE_S);
    left.clamp(0, LONGEST).try_into().unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn now() -> DateTime<Utc> {
        "2027-01-01T10:00:00Z".parse().unwrap()
    }

    #[test]
    fn a_grant_carries_its_tokens_its_end_and_its_scopes() {
        let body = br#"{"access_token":"a","refresh_token":"r","expires_in":"7200","scope":"repo,user:email"}"#;
        let Some(Reply::Granted(grant)) = reply(body, now()) else {
            panic!("no grant")
        };
        assert_eq!(grant.tokens.access, "a");
        assert_eq!(grant.tokens.refresh.as_deref(), Some("r"));
        assert_eq!(
            grant.tokens.expires_at.as_deref(),
            Some("2027-01-01T12:00:00Z")
        );
        assert_eq!(grant.scopes, ["repo", "user:email"]);
    }

    #[test]
    fn a_token_without_an_end_stays_without_one() {
        let Some(Reply::Granted(grant)) = reply(br#"{"access_token":"a"}"#, now()) else {
            panic!("no grant")
        };
        assert!(grant.tokens.expires_at.is_none() && grant.scopes.is_empty());
        assert_eq!(reuse_s(None), 300);
    }

    #[test]
    fn the_waiting_words_are_no_end() {
        let word = |text: &str| reply(format!(r#"{{"error":"{text}"}}"#).as_bytes(), now());
        assert!(matches!(
            word("authorization_pending"),
            Some(Reply::Pending)
        ));
        assert!(matches!(word("slow_down"), Some(Reply::SlowDown)));
        assert!(matches!(word("access_denied"), Some(Reply::Ended(_, _))));
        assert!(reply(b"<html>", now()).is_none());
        assert!(reply(b"{}", now()).is_none());
    }

    #[test]
    fn only_a_named_refusal_spends_a_refresh_token() {
        assert!(spent("invalid_grant", ""));
        assert!(spent("bad_refresh_token", ""));
        assert!(spent(
            "unauthorized_client",
            "refresh token was already used"
        ));
        assert!(!spent("unauthorized_client", "unknown client"));
        assert!(!spent("temporarily_unavailable", ""));
    }

    #[test]
    fn a_device_code_has_the_usual_times_when_none_are_named() {
        let body = br#"{"device_code":"d","user_code":"ABCD-1234","verification_uri":"https://example.com/device"}"#;
        let Some(Ok(code)) = device_code(body) else {
            panic!("no code")
        };
        assert_eq!((code.expires_s, code.interval_s), (900, 5));
        assert_eq!(minutes(code.expires_s), "15 minutes");
        assert!(matches!(
            device_code(br#"{"error":"device_flow_disabled"}"#),
            Some(Err(_))
        ));
    }

    #[test]
    fn the_browsers_query_is_read_by_name() {
        let query = "state=x&code=a%2Fb+c%3D&error_description=";
        assert_eq!(from_query(query, "code").as_deref(), Some("a/b c="));
        assert_eq!(from_query(query, "error_description"), None);
        assert_eq!(decode("100%"), "100%");
    }

    #[test]
    fn the_challenge_is_the_one_of_the_standard() {
        assert_eq!(
            challenge("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"),
            "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
        );
    }

    #[test]
    fn a_token_is_reused_until_shortly_before_its_end() {
        assert_eq!(left(Some("2027-01-01T10:02:00Z"), now()), Some(120));
        assert_eq!(left(None, now()), None);
        assert_eq!(left(Some("soon"), now()), None);
        assert_eq!(reuse_s(Some("2020-01-01T00:00:00Z")), 0);
    }
}
