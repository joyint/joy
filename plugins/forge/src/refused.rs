// Copyright (c) 2027 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! Why a question got no answer, in every form joy asks for it.

use joy_plugin_sdk::http::Response;
use joy_plugin_sdk::remote::Refusal;
use joy_plugin_sdk::repositories::CreateRefusal;
use joy_plugin_sdk::Error;
use serde_json::Value;

/// How long joy does not ask again, in seconds.
const SOON: u32 = 5;
const LATER: u32 = 300;

pub type Answer<T> = Result<T, Refused>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Why {
    SignIn,
    /// The sign-in is allowed too little.
    Scope,
    /// An organization has to let Joy in first.
    Approval,
    Denied,
    NotFound,
    Conflict,
    Invalid,
    Busy,
    Unreachable,
    /// The server takes no more requests for a while.
    TooMany,
    Unavailable,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refused {
    pub why: Why,
    /// One sentence for a person.
    pub message: String,
    pub needed: Vec<String>,
    pub have: Vec<String>,
    /// Where a person changes it.
    pub url: Option<String>,
}

impl Refused {
    pub fn new(why: Why, message: impl Into<String>) -> Refused {
        Refused {
            why,
            message: message.into(),
            needed: Vec::new(),
            have: Vec::new(),
            url: None,
        }
    }

    pub fn sign_in(server: &str) -> Refused {
        Refused::new(Why::SignIn, format!("nobody is signed in to {server}"))
    }

    pub fn scope(server: &str, needed: Vec<String>, have: Vec<String>) -> Refused {
        let message = match needed.is_empty() {
            true => format!(
                "the sign-in to {server} is allowed too little for this, \
                 sign in again with wider access"
            ),
            false => format!(
                "the sign-in to {server} lacks {}, sign in again with wider access",
                needed.join(", ")
            ),
        };
        Refused {
            needed,
            have,
            ..Refused::new(Why::Scope, message)
        }
    }

    /// What a status means wherever it comes from.
    pub fn status(server: &str, response: &Response) -> Refused {
        let said = said(&response.body);
        let with = |text: String| match &said {
            Some(said) => format!("{text}: {said}"),
            None => text,
        };
        match response.status {
            401 => Refused::new(
                Why::SignIn,
                format!("{server} no longer accepts the sign-in"),
            ),
            403 => Refused::new(Why::Denied, with(format!("{server} refuses this"))),
            404 | 410 => Refused::new(Why::NotFound, format!("{server} does not find this")),
            409 => Refused::new(Why::Conflict, with(format!("{server} refuses this"))),
            400 | 422 => Refused::new(Why::Invalid, with(format!("{server} refuses this"))),
            429 => Refused::too_many(server),
            status if status >= 500 => Refused::new(
                Why::Unreachable,
                format!("{server} is not working right now ({status})"),
            ),
            status => Refused::new(Why::Failed, with(format!("{server} answered {status}"))),
        }
    }

    pub fn too_many(server: &str) -> Refused {
        Refused::new(
            Why::TooMany,
            format!("{server} takes no more requests for a while"),
        )
    }

    /// Whether another try may go well without anybody doing anything.
    pub fn passes(&self) -> bool {
        matches!(self.why, Why::Busy | Why::Unreachable | Why::TooMany)
    }
}

/// The server's own sentence, where it sent one.
fn said(body: &[u8]) -> Option<String> {
    let body: Value = serde_json::from_slice(body).ok()?;
    let said = ["message", "error_description", "error"]
        .iter()
        .find_map(|key| body.get(key))?;
    let said = match said {
        Value::String(text) => text.trim().to_string(),
        Value::Object(fields) => fields
            .iter()
            .map(|(field, texts)| match texts {
                Value::Array(texts) => {
                    let texts: Vec<&str> = texts.iter().filter_map(Value::as_str).collect();
                    format!("{field} {}", texts.join(", "))
                }
                _ => field.clone(),
            })
            .collect::<Vec<_>>()
            .join("; "),
        _ => return None,
    };
    let said: String = said.chars().filter(|c| !c.is_control()).take(300).collect();
    (!said.is_empty()).then_some(said)
}

impl From<Error> for Refused {
    fn from(error: Error) -> Refused {
        let (why, message) = match error {
            Error::Denied(text) => (Why::Denied, text),
            Error::NeedsSignIn(text) => (Why::SignIn, text),
            Error::Unreachable(text) => (Why::Unreachable, text),
            Error::TooManyRequests(text) => (Why::TooMany, text),
            Error::NotFound(text) => (Why::NotFound, text),
            Error::Conflict(text) => (Why::Conflict, text),
            Error::Unavailable(text) => (Why::Unavailable, text),
            Error::Invalid(text) => (Why::Invalid, text),
            Error::Failed(text) => (Why::Failed, text),
        };
        Refused::new(why, message)
    }
}

impl From<Refused> for Error {
    fn from(refused: Refused) -> Error {
        let text = refused.message;
        match refused.why {
            Why::SignIn => Error::NeedsSignIn(text),
            Why::Scope | Why::Approval | Why::Denied => Error::Denied(text),
            Why::NotFound => Error::NotFound(text),
            Why::Conflict => Error::Conflict(text),
            Why::Invalid => Error::Invalid(text),
            Why::Busy | Why::Unreachable => Error::Unreachable(text),
            Why::TooMany => Error::TooManyRequests(text),
            Why::Unavailable => Error::Unavailable(text),
            Why::Failed => Error::Failed(text),
        }
    }
}

impl From<Refused> for Refusal {
    fn from(refused: Refused) -> Refusal {
        let (reason, ttl_s) = match refused.why {
            Why::SignIn => ("no-sign-in", SOON),
            Why::Approval => ("needs-approval", LATER),
            Why::Scope | Why::Denied | Why::NotFound => ("no-access", SOON),
            Why::Busy => ("busy", SOON),
            Why::Unreachable | Why::TooMany => ("offline", SOON),
            Why::Unavailable => ("unavailable", LATER),
            Why::Conflict | Why::Invalid | Why::Failed => ("failed", SOON),
        };
        Refusal {
            reason: reason.to_string(),
            message: refused.message,
            next_step: refused.url,
            ttl_s,
        }
    }
}

impl From<Refused> for CreateRefusal {
    fn from(refused: Refused) -> CreateRefusal {
        CreateRefusal {
            needed: refused.needed.clone(),
            have: refused.have.clone(),
            url: refused.url.clone(),
            error: refused.into(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_servers_own_sentence_is_found_in_every_shape() {
        let text = |body: &str| said(body.as_bytes());
        assert_eq!(
            text(r#"{"message":"Not here"}"#).as_deref(),
            Some("Not here")
        );
        assert_eq!(
            text(r#"{"message":{"name":["is taken","is long"]}}"#).as_deref(),
            Some("name is taken, is long")
        );
        assert_eq!(text("<html>"), None);
    }

    #[test]
    fn only_a_missing_sign_in_asks_for_one() {
        let reason = |why| Refusal::from(Refused::new(why, "x")).reason;
        assert_eq!(reason(Why::SignIn), "no-sign-in");
        assert_eq!(reason(Why::Unreachable), "offline");
        assert_eq!(reason(Why::Busy), "busy");
        assert_eq!(reason(Why::TooMany), "offline");
        assert_eq!(reason(Why::Scope), "no-access");
    }

    #[test]
    fn too_many_requests_has_an_error_of_its_own() {
        let refused = Refused::too_many("github.com");
        assert!(refused.passes());
        assert!(matches!(Error::from(refused), Error::TooManyRequests(_)));
        assert_eq!(
            Refused::from(Error::TooManyRequests("x".into())).why,
            Why::TooMany
        );
    }
}
