// Copyright (c) 2027 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! The Microsoft sign-in of one person for one project: a browser that comes
//! back (PKCE with S256), the company's approval, and the renewal of the
//! tokens. The refresh token belongs to the login server and the access token
//! to Microsoft Graph; neither is sent to the other.

use std::time::Duration;

use base64ct::{Base64UrlUnpadded, Encoding};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::approval;
use crate::graph::{Budget, Graph};
use crate::host::{Error, Host, Line, Request, Response};
use crate::query::{form, parameter};
use crate::store::forget_rest;

/// The setting for the whole installation: the id of the program registered at
/// Microsoft.
pub const CLIENT_ID: &str = "client-id";

/// The client id to sign in with, `None` when there is none.
pub fn client_id(host: &dyn Host) -> Option<String> {
    host.setting(CLIENT_ID)
        .map(|id| id.trim().to_string())
        .filter(|id| !id.is_empty())
}

/// What everybody may allow for themselves, unless the company forbids it.
const FIRST: &str = "User.Read offline_access";

/// Plans and tasks, other people by e-mail for the assignments, and a new
/// refresh token.
const RIGHTS: &str = "Tasks.ReadWrite User.ReadBasic.All offline_access";

const ALL: &str = "Tasks.ReadWrite User.Read User.ReadBasic.All offline_access";

pub const LOGIN_ADDRESS: &str = "login.microsoftonline.com";
pub const GRAPH_ADDRESS: &str = "graph.microsoft.com";

/// Every company; Planner knows no private accounts.
const ANY_COMPANY: &str = "organizations";

const ACCOUNT: &str = "account";
const ACCESS: &str = "access";
/// The sign-in that waits for the browser.
const STARTED: &str = "started";
/// A sign-in that Microsoft refused for want of the company's approval.
const BLOCKED: &str = "blocked";

/// A token that runs out within this time counts as spent.
const SPENT_BEFORE_MS: u64 = 5 * 60 * 1000;

/// How long a browser may take to come back.
const BROWSER_TAKES: Duration = Duration::from_secs(10 * 60);

const SIGN_IN: &str = "sign in with `joy msplanner login`";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Approval {
    Unchecked,
    Missing,
    Granted,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Account {
    pub name: String,
    /// The company it belongs to.
    pub tenant: String,
    /// The client id it signed in with.
    client_id: String,
    refresh: String,
    /// Where the browser came back to.
    back: String,
    /// What Microsoft last said about the company's approval.
    pub approval: Approval,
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

#[derive(Serialize, Deserialize)]
struct Started {
    state: String,
    back: String,
    tenant: String,
    verifier: String,
}

#[derive(Serialize, Deserialize)]
struct Blocked {
    client_id: String,
    back: String,
}

/// How much of a sign-in one call does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step<'a> {
    /// All of it, waiting for the person.
    Whole,
    /// Opens the browser and ends.
    Start,
    /// Goes on with the query the browser came back with.
    Returned(&'a str),
}

/// A finished sign-in.
pub struct SignedIn {
    pub name: String,
    /// Whether the company has approved, or why that could not be checked.
    pub rights: Result<Rights, Error>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Rights {
    /// With a token for Microsoft Graph that is good for the next minutes.
    Granted(String),
    /// The company has not approved yet.
    Missing,
}

/// Who is signed in for this project.
pub fn account(host: &dyn Host) -> Result<Option<Account>, Error> {
    read(host, LOGIN_ADDRESS, ACCOUNT)
}

fn read<T: DeserializeOwned>(
    host: &dyn Host,
    address: &str,
    key: &str,
) -> Result<Option<T>, Error> {
    Ok(host
        .secret(address, key)?
        .and_then(|text| serde_json::from_str(&text).ok()))
}

fn keep(host: &dyn Host, address: &str, key: &str, value: &impl Serialize) -> Result<(), Error> {
    let text = serde_json::to_string(value).map_err(|e| Error::Failed(e.to_string()))?;
    host.set_secret(address, key, Some(&text))
}

/// Answers who was signed in.
pub fn logout(host: &dyn Host) -> Result<Option<String>, Error> {
    let was = account(host)?.map(|account| account.name);
    host.set_secret(GRAPH_ADDRESS, ACCESS, None)?;
    for key in [ACCOUNT, STARTED, BLOCKED] {
        host.set_secret(LOGIN_ADDRESS, key, None)?;
    }
    Ok(was)
}

/// Microsoft's login server, for one client id and one plan.
#[derive(Clone)]
pub struct Entra<'a> {
    pub host: &'a dyn Host,
    pub client_id: Option<String>,
    /// The company of the plan, as far as it is known.
    pub tenant: Option<String>,
}

impl Entra<'_> {
    /// Without one the sentence says who sets it.
    pub fn client_id(&self) -> Result<&str, Error> {
        self.client_id.as_deref().ok_or_else(|| {
            Error::Unavailable(
                "MS Planner needs a client ID first: on a platform an administrator enters it, on \
                 a computer you set it with `joy msplanner config set client-id <CLIENT_ID>`"
                    .into(),
            )
        })
    }

    fn tenant(&self) -> &str {
        self.tenant.as_deref().unwrap_or(ANY_COMPANY)
    }

    /// The account, when it fits the client id and the plan.
    pub fn usable(&self) -> Result<Account, Error> {
        let Some(account) = account(self.host)? else {
            return Err(Error::NeedsSignIn(format!(
                "nobody is signed in to Microsoft for this project; {SIGN_IN}"
            )));
        };
        if account.client_id != self.client_id()? {
            return Err(Error::NeedsSignIn(format!(
                "the client ID of MS Planner has changed since {} signed in; {SIGN_IN} again",
                account.name
            )));
        }
        if !self.is_of(&account.tenant) {
            return Err(Error::NeedsSignIn(format!(
                "the account {} belongs to another company than the plan; {SIGN_IN} and choose an account of \
                 the plan's company",
                account.name
            )));
        }
        Ok(account)
    }

    /// Whether the plan belongs to this company, as far as that is known.
    pub fn is_of(&self, tenant: &str) -> bool {
        self.tenant
            .as_deref()
            .is_none_or(|own| own.eq_ignore_ascii_case(tenant))
    }

    /// Whether the company has approved, with the kept token as long as it is
    /// good.
    pub fn rights(&self) -> Result<Rights, Error> {
        let account = self.usable()?;
        let access = read::<Access>(self.host, GRAPH_ADDRESS, ACCESS)?
            .filter(|access| access.until > self.host.now() + SPENT_BEFORE_MS);
        match access {
            Some(access) => Ok(Rights::Granted(access.token)),
            None => self.ask_for_rights(account),
        }
    }

    /// A token for Microsoft Graph that is good for the next minutes.
    pub fn token(&self) -> Result<String, Error> {
        self.rights().and_then(granted)
    }

    /// A new token for Microsoft Graph.
    pub fn renew(&self) -> Result<String, Error> {
        self.ask_for_rights(self.usable()?).and_then(granted)
    }

    fn ask_for_rights(&self, mut account: Account) -> Result<Rights, Error> {
        let expired = |name: &str| {
            Error::NeedsSignIn(format!(
                "the Microsoft sign-in of {name} has expired; {SIGN_IN}"
            ))
        };
        if account.expired {
            return Err(expired(&account.name));
        }
        let asked = self.ask_for_token(
            self.tenant(),
            &[
                ("client_id", self.client_id()?),
                ("refresh_token", &account.refresh),
                ("grant_type", "refresh_token"),
                ("scope", RIGHTS),
            ],
        )?;
        match asked {
            Asked::Granted(grant) => {
                let access = Access {
                    token: grant.token.clone(),
                    until: self.host.now() + grant.seconds * 1000,
                };
                keep(self.host, GRAPH_ADDRESS, ACCESS, &access)?;
                let before = account.clone();
                account.approval = Approval::Granted;
                account.refresh = grant.refresh.unwrap_or(account.refresh);
                if account != before {
                    self.keep_account(&account)?;
                }
                if before.approval == Approval::Missing {
                    forget_rest(self.host)?;
                }
                Ok(Rights::Granted(grant.token))
            }
            Asked::Refused(refusal) if refusal.approval_missing => {
                self.host.set_secret(GRAPH_ADDRESS, ACCESS, None)?;
                if account.approval != Approval::Missing {
                    account.approval = Approval::Missing;
                    self.keep_account(&account)?;
                }
                Ok(Rights::Missing)
            }
            Asked::Refused(refusal) if is_final(&refusal.code) => {
                account.expired = true;
                self.keep_account(&account)?;
                Err(expired(&account.name))
            }
            Asked::Refused(refusal) => Err(Error::Unreachable(format!(
                "Microsoft did not renew the sign-in right now: {}",
                refusal.message
            ))),
        }
    }

    fn keep_account(&self, account: &Account) -> Result<(), Error> {
        keep(self.host, LOGIN_ADDRESS, ACCOUNT, account)
    }

    /// What is to be approved, while that is missing.
    pub fn pending(&self, account: &Account) -> Vec<Line> {
        approval::Request {
            client_id: &account.client_id,
            tenant: self.tenant.as_deref().unwrap_or(&account.tenant),
            back: &account.back,
        }
        .pending()
    }

    /// What is to be approved before anybody can sign in, when Microsoft said
    /// so to this person.
    pub fn blocked(&self) -> Result<Option<Vec<Line>>, Error> {
        let blocked = read::<Blocked>(self.host, LOGIN_ADDRESS, BLOCKED)?
            .filter(|blocked| Some(&blocked.client_id) == self.client_id.as_ref());
        Ok(blocked.map(|blocked| self.request(&blocked.client_id, &blocked.back).blocked()))
    }

    fn request<'r>(&'r self, client_id: &'r str, back: &'r str) -> approval::Request<'r> {
        approval::Request {
            client_id,
            tenant: self.tenant(),
            back,
        }
    }

    /// Signs a person in. `None` when the sign-in is only started.
    pub fn login(&self, step: Step, all_rights: bool) -> Result<Option<SignedIn>, Error> {
        let client_id = self.client_id()?;
        if !self.host.attended() {
            return Err(Error::NeedsSignIn(
                "signing in to Microsoft needs a person at this machine".into(),
            ));
        }
        let (started, query) = match step {
            Step::Returned(query) => (self.take_started()?, query.to_string()),
            Step::Start => {
                let started = self.start()?;
                keep(self.host, LOGIN_ADDRESS, STARTED, &started)?;
                self.open(client_id, &started, all_rights);
                return Ok(None);
            }
            Step::Whole => {
                let started = self.start()?;
                self.open(client_id, &started, all_rights);
                self.host.show(&[Line::Text(format!(
                    "Waiting for your browser; you have {} minutes.",
                    BROWSER_TAKES.as_secs() / 60
                ))]);
                let query = self.wait_for_browser(client_id, &started)?;
                (started, query)
            }
        };
        let code = self.code(client_id, &started, &query)?;
        let asked = self.ask_for_token(
            &started.tenant,
            &[
                ("client_id", client_id),
                ("code", &code),
                ("code_verifier", &started.verifier),
                ("grant_type", "authorization_code"),
                ("redirect_uri", &started.back),
            ],
        )?;
        match asked {
            Asked::Granted(grant) => self.keep_sign_in(client_id, started, grant).map(Some),
            Asked::Refused(refusal) => Err(self.refused(client_id, &started, &refusal)),
        }
    }

    fn start(&self) -> Result<Started, Error> {
        let redirect = self.host.redirect().ok_or_else(|| {
            Error::Unavailable(
                "no browser can come back here, so signing in to Microsoft is not possible in \
                 this place"
                    .into(),
            )
        })?;
        Ok(Started {
            state: redirect.state,
            back: redirect.address,
            tenant: self.tenant().to_string(),
            verifier: Base64UrlUnpadded::encode_string(&self.host.unguessable()),
        })
    }

    /// The started sign-in, which is good for one return.
    fn take_started(&self) -> Result<Started, Error> {
        let started = read(self.host, LOGIN_ADDRESS, STARTED)?
            .ok_or_else(|| Error::Denied("no sign-in to Microsoft is waiting".into()))?;
        self.host.set_secret(LOGIN_ADDRESS, STARTED, None)?;
        Ok(started)
    }

    fn open(&self, client_id: &str, started: &Started, all_rights: bool) {
        let query = form(&[
            ("client_id", client_id),
            ("response_type", "code"),
            ("response_mode", "query"),
            ("redirect_uri", &started.back),
            ("scope", if all_rights { ALL } else { FIRST }),
            ("state", &started.state),
            ("code_challenge", &challenge(&started.verifier)),
            ("code_challenge_method", "S256"),
            ("prompt", "select_account"),
        ]);
        let address = format!("{}/authorize?{query}", endpoint(&started.tenant));
        if !self.host.open(&address) {
            self.host.show(&[Line::Text(format!(
                "No browser opened. Open this address in a browser on this computer: {address}"
            ))]);
        }
    }

    fn wait_for_browser(&self, client_id: &str, started: &Started) -> Result<String, Error> {
        if let Some(query) = self.host.came_back(&started.state, BROWSER_TAKES) {
            return Ok(query);
        }
        if self.host.cancelled() {
            return Err(Error::Failed("the sign-in was cancelled".into()));
        }
        self.host
            .show(&self.request(client_id, &started.back).perhaps());
        Err(Error::Failed(
            "nobody finished the sign-in to Microsoft in time".into(),
        ))
    }

    /// The code in the query the browser came back with.
    fn code(&self, client_id: &str, started: &Started, query: &str) -> Result<String, Error> {
        if parameter(query, "state").as_ref() != Some(&started.state) {
            return Err(Error::Denied(
                "the browser came back from another sign-in".into(),
            ));
        }
        if let Some(code) = parameter(query, "error") {
            let said = parameter(query, "error_description").unwrap_or_default();
            let refusal = Refusal::new(code, &said, &[]);
            return Err(self.refused(client_id, started, &refusal));
        }
        parameter(query, "code")
            .ok_or_else(|| Error::Denied("the browser came back without a code".into()))
    }

    fn refused(&self, client_id: &str, started: &Started, refusal: &Refusal) -> Error {
        let request = self.request(client_id, &started.back);
        if refusal.approval_missing {
            let blocked = Blocked {
                client_id: client_id.to_string(),
                back: started.back.clone(),
            };
            if let Err(error) = keep(self.host, LOGIN_ADDRESS, BLOCKED, &blocked) {
                return error;
            }
            self.host.show(&request.blocked());
            return Error::Denied(
                "nobody can sign in before the company has approved MS Planner".into(),
            );
        }
        if refusal.code == "access_denied" {
            self.host.show(&request.perhaps());
        }
        Error::Denied(format!(
            "Microsoft refused the sign-in: {}",
            refusal.message
        ))
    }

    fn keep_sign_in(
        &self,
        client_id: &str,
        started: Started,
        grant: Grant,
    ) -> Result<SignedIn, Error> {
        let Some(refresh) = grant.refresh else {
            return Err(Error::Failed(
                "Microsoft gave no lasting sign-in, so it was not kept".into(),
            ));
        };
        let graph = Graph::with_token(self.clone(), &grant.token, Budget::of_a_question(self.host));
        let name = graph.me()?;
        let tenant = graph.organization()?;
        if !self.is_of(&tenant) {
            return Err(Error::Denied(format!(
                "{name} belongs to another company than the plan, so the sign-in was not kept; \
                 choose an account of the plan's company"
            )));
        }
        self.host.set_secret(GRAPH_ADDRESS, ACCESS, None)?;
        self.host.set_secret(LOGIN_ADDRESS, BLOCKED, None)?;
        let account = Account {
            name: name.clone(),
            tenant,
            client_id: client_id.to_string(),
            refresh,
            back: started.back,
            approval: Approval::Unchecked,
            expired: false,
        };
        self.keep_account(&account)?;
        Ok(SignedIn {
            name,
            rights: self.ask_for_rights(account),
        })
    }

    fn ask_for_token(&self, tenant: &str, fields: &[(&str, &str)]) -> Result<Asked, Error> {
        let answer = self.host.send(&Request {
            method: "POST",
            url: format!("{}/token", endpoint(tenant)),
            headers: vec![
                ("Accept", "application/json".into()),
                ("Content-Type", "application/x-www-form-urlencoded".into()),
            ],
            body: form(fields).into_bytes(),
        })?;
        let json = answer.json().unwrap_or_default();
        if let (200..=299, Some(token)) = (answer.status, text(&json, "access_token")) {
            return Ok(Asked::Granted(Grant {
                token: token.to_string(),
                refresh: text(&json, "refresh_token").map(str::to_string),
                seconds: number(&json, "expires_in").unwrap_or(3600),
            }));
        }
        Refusal::of(&answer).map(Asked::Refused).ok_or_else(|| {
            Error::Unreachable(format!(
                "Microsoft's login server answered {}",
                answer.status
            ))
        })
    }
}

fn granted(rights: Rights) -> Result<String, Error> {
    match rights {
        Rights::Granted(token) => Ok(token),
        Rights::Missing => Err(Error::Unavailable(
            "your company has not approved MS Planner yet, so nothing is synced; `joy msplanner \
             status` says what to do"
                .into(),
        )),
    }
}

fn endpoint(tenant: &str) -> String {
    format!("https://{LOGIN_ADDRESS}/{tenant}/oauth2/v2.0")
}

fn challenge(verifier: &str) -> String {
    Base64UrlUnpadded::encode_string(&Sha256::digest(verifier.as_bytes()))
}

/// Microsoft's words for a sign-in that only a person can repeat.
fn is_final(code: &str) -> bool {
    matches!(
        code,
        "invalid_grant" | "interaction_required" | "unauthorized_client" | "invalid_client"
    )
}

struct Grant {
    token: String,
    refresh: Option<String>,
    seconds: u64,
}

enum Asked {
    Granted(Grant),
    Refused(Refusal),
}

#[derive(Debug, PartialEq, Eq)]
struct Refusal {
    code: String,
    /// The first line of its sentence.
    message: String,
    /// Nobody with the right to do so has approved the program yet.
    approval_missing: bool,
}

/// Microsoft's numbers for a missing approval.
const APPROVAL_MISSING: [u64; 2] = [65001, 90094];

impl Refusal {
    fn new(code: String, said: &str, numbers: &[u64]) -> Refusal {
        let named = said.split("AADSTS").skip(1).filter_map(|rest| {
            let end = rest.find(|c: char| !c.is_ascii_digit());
            rest[..end.unwrap_or(rest.len())].parse().ok()
        });
        let approval_missing = numbers
            .iter()
            .copied()
            .chain(named)
            .any(|number| APPROVAL_MISSING.contains(&number));
        let first = said.lines().next().unwrap_or_default();
        let message: String = first.chars().filter(|c| !c.is_control()).collect();
        Refusal {
            message: match message.is_empty() {
                true => code.clone(),
                false => message,
            },
            code,
            approval_missing,
        }
    }

    /// `None` when the answer is none of the protocol.
    fn of(answer: &Response) -> Option<Refusal> {
        let json = answer.json()?;
        let numbers: Vec<u64> = json
            .get("error_codes")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_u64)
            .collect();
        Some(Refusal::new(
            text(&json, "error")?.to_string(),
            text(&json, "error_description").unwrap_or_default(),
            &numbers,
        ))
    }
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

#[cfg(test)]
mod tests {
    use super::*;

    fn refusal(status: u16, body: &str) -> Option<Refusal> {
        Refusal::of(&Response {
            status,
            body: body.as_bytes().to_vec(),
            ..Response::default()
        })
    }

    #[test]
    fn a_refusal_gives_its_code_and_one_line() {
        let body = r#"{"error":"invalid_grant","error_description":"Expired.\r\nTrace: 1"}"#;
        assert_eq!(
            refusal(400, body),
            Some(Refusal {
                code: "invalid_grant".into(),
                message: "Expired.".into(),
                approval_missing: false,
            })
        );
        assert_eq!(refusal(502, ""), None);
        assert_eq!(refusal(502, "{}"), None);
    }

    #[test]
    fn only_microsofts_two_numbers_mean_a_missing_approval() {
        let missing = |body: &str| refusal(400, body).unwrap().approval_missing;
        for body in [
            r#"{"error":"invalid_grant","error_codes":[65001]}"#,
            r#"{"error":"invalid_grant","error_codes":[90094]}"#,
            r#"{"error":"invalid_grant","error_description":"AADSTS65001: The user or administrator has not consented"}"#,
            r#"{"error":"interaction_required","error_description":"AADSTS90094"}"#,
        ] {
            assert!(missing(body), "{body}");
        }
        for body in [
            r#"{"error":"invalid_grant","error_codes":[700082]}"#,
            r#"{"error":"invalid_grant","error_description":"AADSTS650010: something else 65001"}"#,
            r#"{"error":"consent_required"}"#,
            r#"{"error":"access_denied","error_description":"AADSTS65004: User declined"}"#,
        ] {
            assert!(!missing(body), "{body}");
        }
    }

    #[test]
    fn the_challenge_is_the_one_of_the_standard() {
        assert_eq!(
            challenge("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"),
            "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
        );
    }
}
