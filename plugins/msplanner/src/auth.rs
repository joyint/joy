// Copyright (c) 2027 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! The Microsoft sign-in of one person for one project: the device code flow
//! of Microsoft Entra and the renewal of its tokens. The refresh token belongs
//! to the login server and the access token to Microsoft Graph; neither is sent
//! to the other.

use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::graph::{Budget, Graph};
use crate::host::{Error, Host, Line, Request, Response};

/// The public client id of the app registration "Joyint".
pub const CLIENT_ID: &str = "REPLACE-ME-joyint-msplanner";

/// Plans and tasks, the account itself, other people by e-mail for the
/// assignments, and a refresh token.
const SCOPES: &str = "Tasks.ReadWrite User.Read User.ReadBasic.All offline_access";

pub const LOGIN_ADDRESS: &str = "login.microsoftonline.com";
pub const GRAPH_ADDRESS: &str = "graph.microsoft.com";

/// Work accounts only, as Planner knows no others.
const ENDPOINT: &str = "https://login.microsoftonline.com/organizations/oauth2/v2.0";

const ACCOUNT: &str = "account";
const ACCESS: &str = "access";

/// A token that runs out within this time counts as spent.
const SPENT_BEFORE_MS: u64 = 5 * 60 * 1000;

const SIGN_IN: &str = "sign in with `joy msplanner login`";

#[derive(Serialize, Deserialize)]
pub struct Account {
    pub name: String,
    refresh: String,
    /// Microsoft does not renew this sign-in any more.
    #[serde(default)]
    pub expired: bool,
}

#[derive(Serialize, Deserialize)]
struct Access {
    token: String,
    /// Milliseconds since 1970.
    until: u64,
}

/// Who is signed in for this project.
pub fn account(host: &dyn Host) -> Result<Option<Account>, Error> {
    Ok(host
        .secret(LOGIN_ADDRESS, ACCOUNT)?
        .and_then(|text| serde_json::from_str(&text).ok()))
}

fn keep_account(host: &dyn Host, account: &Account) -> Result<(), Error> {
    host.set_secret(LOGIN_ADDRESS, ACCOUNT, Some(&as_text(account)?))
}

fn keep_access(host: &dyn Host, grant: &Grant) -> Result<(), Error> {
    let access = Access {
        token: grant.token.clone(),
        until: host.now() + grant.seconds * 1000,
    };
    host.set_secret(GRAPH_ADDRESS, ACCESS, Some(&as_text(&access)?))
}

fn as_text(value: &impl Serialize) -> Result<String, Error> {
    serde_json::to_string(value).map_err(|e| Error::Failed(e.to_string()))
}

/// A token for Microsoft Graph that is good for the next minutes.
pub fn token(host: &dyn Host, client_id: &str) -> Result<String, Error> {
    let access = host
        .secret(GRAPH_ADDRESS, ACCESS)?
        .and_then(|text| serde_json::from_str::<Access>(&text).ok())
        .filter(|access| access.until > host.now() + SPENT_BEFORE_MS);
    match access {
        Some(access) => Ok(access.token),
        None => renew(host, client_id),
    }
}

/// A new token for Microsoft Graph.
pub fn renew(host: &dyn Host, client_id: &str) -> Result<String, Error> {
    let Some(mut account) = account(host)? else {
        return Err(Error::NeedsSignIn(format!(
            "nobody is signed in to Microsoft for this project; {SIGN_IN}"
        )));
    };
    let expired = |name: &str| {
        Error::NeedsSignIn(format!(
            "the Microsoft sign-in of {name} has expired; {SIGN_IN}"
        ))
    };
    if account.expired {
        return Err(expired(&account.name));
    }
    let asked = ask_for_token(
        host,
        &[
            ("client_id", client_id),
            ("refresh_token", &account.refresh),
            ("grant_type", "refresh_token"),
        ],
    )?;
    match asked {
        Asked::Granted(grant) => {
            keep_access(host, &grant)?;
            if let Some(refresh) = grant.refresh {
                account.refresh = refresh;
                keep_account(host, &account)?;
            }
            Ok(grant.token)
        }
        Asked::Refused { code, .. } if is_final(&code) => {
            account.expired = true;
            keep_account(host, &account)?;
            Err(expired(&account.name))
        }
        Asked::Refused { message, .. } => Err(Error::Unreachable(format!(
            "Microsoft did not renew the sign-in right now: {message}"
        ))),
    }
}

/// Microsoft's words for a sign-in that only a person can repeat.
fn is_final(code: &str) -> bool {
    matches!(
        code,
        "invalid_grant" | "interaction_required" | "unauthorized_client" | "invalid_client"
    )
}

/// The device code flow. Waits until the person has entered the code.
pub fn login(host: &dyn Host, client_id: &str) -> Result<String, Error> {
    if client_id == CLIENT_ID && CLIENT_ID.starts_with("REPLACE-ME") {
        return Err(Error::Unavailable(
            "this version of MS Planner is not registered with Microsoft yet, so nobody can sign in"
                .into(),
        ));
    }
    if !host.attended() {
        return Err(Error::NeedsSignIn(
            "signing in to Microsoft needs a person at this machine".into(),
        ));
    }
    let answer = post(
        host,
        "devicecode",
        &[("client_id", client_id), ("scope", SCOPES)],
    )?;
    let start = answer.json().unwrap_or_default();
    let (Some(device), Some(code), Some(page)) = (
        text(&start, "device_code"),
        text(&start, "user_code"),
        text(&start, "verification_uri"),
    ) else {
        return Err(Error::Failed(format!(
            "Microsoft did not start the sign-in: {}",
            refusal(&answer).1
        )));
    };
    let good_for = number(&start, "expires_in").unwrap_or(900);
    let mut pause = number(&start, "interval").unwrap_or(5).max(1);
    host.show(&[
        Line::Text(format!("Open {page}")),
        Line::Text(format!("Enter the code {code}")),
        Line::Text(format!(
            "Waiting for you; the code is good for {} minutes.",
            good_for / 60
        )),
    ]);
    let until = host.now() + good_for * 1000;
    let grant = loop {
        host.sleep(Duration::from_secs(pause));
        if host.cancelled() {
            return Err(Error::Failed("the sign-in was cancelled".into()));
        }
        if host.now() > until {
            return Err(Error::Failed(
                "the code ran out before the sign-in finished".into(),
            ));
        }
        let asked = ask_for_token(
            host,
            &[
                ("client_id", client_id),
                ("device_code", device),
                ("grant_type", "urn:ietf:params:oauth:grant-type:device_code"),
            ],
        );
        match asked {
            Ok(Asked::Granted(grant)) => break grant,
            Ok(Asked::Refused { code, message }) => match code.as_str() {
                "authorization_pending" => {}
                "slow_down" => pause += 5,
                _ => {
                    return Err(Error::Denied(format!(
                        "Microsoft refused the sign-in: {message}"
                    )))
                }
            },
            Err(Error::Unreachable(_)) => {}
            Err(error) => return Err(error),
        }
    };
    let Some(refresh) = grant.refresh.clone() else {
        return Err(Error::Failed(
            "Microsoft gave no lasting sign-in, so it was not kept".into(),
        ));
    };
    let name =
        Graph::with_token(host, client_id, &grant.token, Budget::of_a_question(host)).me()?;
    keep_access(host, &grant)?;
    keep_account(
        host,
        &Account {
            name: name.clone(),
            refresh,
            expired: false,
        },
    )?;
    Ok(name)
}

/// Answers who was signed in.
pub fn logout(host: &dyn Host) -> Result<Option<String>, Error> {
    let was = account(host)?.map(|account| account.name);
    host.set_secret(GRAPH_ADDRESS, ACCESS, None)?;
    host.set_secret(LOGIN_ADDRESS, ACCOUNT, None)?;
    Ok(was)
}

struct Grant {
    token: String,
    refresh: Option<String>,
    seconds: u64,
}

enum Asked {
    Granted(Grant),
    Refused { code: String, message: String },
}

fn ask_for_token(host: &dyn Host, fields: &[(&str, &str)]) -> Result<Asked, Error> {
    let answer = post(host, "token", fields)?;
    let json = answer.json().unwrap_or_default();
    if let (200..=299, Some(token)) = (answer.status, text(&json, "access_token")) {
        return Ok(Asked::Granted(Grant {
            token: token.to_string(),
            refresh: text(&json, "refresh_token").map(str::to_string),
            seconds: number(&json, "expires_in").unwrap_or(3600),
        }));
    }
    let (code, message) = refusal(&answer);
    if code.is_empty() {
        return Err(Error::Unreachable(format!(
            "Microsoft's login server answered {}",
            answer.status
        )));
    }
    Ok(Asked::Refused { code, message })
}

fn post(host: &dyn Host, path: &str, fields: &[(&str, &str)]) -> Result<Response, Error> {
    let body = fields
        .iter()
        .map(|(key, value)| format!("{key}={}", encoded(value)))
        .collect::<Vec<_>>()
        .join("&");
    host.send(&Request {
        method: "POST",
        url: format!("{ENDPOINT}/{path}"),
        headers: vec![
            ("Accept", "application/json".into()),
            ("Content-Type", "application/x-www-form-urlencoded".into()),
        ],
        body: body.into_bytes(),
    })
}

/// The code of a refusal and the first line of its sentence.
fn refusal(answer: &Response) -> (String, String) {
    let json = answer.json().unwrap_or_default();
    let code = text(&json, "error").unwrap_or_default().to_string();
    let message = text(&json, "error_description")
        .and_then(|message| message.lines().next())
        .map(str::to_string)
        .unwrap_or_else(|| match code.is_empty() {
            true => format!("it answered {}", answer.status),
            false => code.clone(),
        });
    (code, message)
}

fn text<'a>(json: &'a Value, key: &str) -> Option<&'a str> {
    json.get(key)?.as_str().filter(|text| !text.is_empty())
}

fn number(json: &Value, key: &str) -> Option<u64> {
    let value = json.get(key)?;
    value
        .as_u64()
        .or_else(|| value.as_str().and_then(|text| text.parse().ok()))
}

/// Percent-encoded for a form field, a query value or one step of a path.
pub fn encoded(value: &str) -> String {
    value
        .bytes()
        .map(|byte| match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                char::from(byte).to_string()
            }
            _ => format!("%{byte:02X}"),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_value_is_encoded_whatever_it_holds() {
        assert_eq!(
            encoded("urn:a b&c=d+e'\u{fc}"),
            "urn%3Aa%20b%26c%3Dd%2Be%27%C3%BC"
        );
        assert_eq!(encoded("A-z_0.9~"), "A-z_0.9~");
    }

    #[test]
    fn a_refusal_gives_its_code_and_one_line() {
        let answer = Response {
            status: 400,
            body: br#"{"error":"invalid_grant","error_description":"Expired.\r\nTrace: 1"}"#
                .to_vec(),
            ..Response::default()
        };
        assert_eq!(
            refusal(&answer),
            ("invalid_grant".into(), "Expired.".into())
        );
        let empty = Response {
            status: 502,
            ..Response::default()
        };
        assert_eq!(refusal(&empty), (String::new(), "it answered 502".into()));
    }
}
