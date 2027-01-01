// Copyright (c) 2027 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! Requests to a server's API, and what its answers have in common.

use joy_plugin_sdk::http::{self, Request, Response};
use serde_json::Value;

use crate::refused::{Answer, Refused};
use crate::site::Site;
use crate::Forge;

/// The API of one server for one account, or for nobody.
pub struct Api<'a> {
    pub site: &'a Site,
    pub token: Option<String>,
    refusal: fn(&Site, &Response) -> Option<Refused>,
}

impl<'a> Api<'a> {
    pub fn new<F: Forge>(site: &'a Site, token: Option<&str>) -> Api<'a> {
        Api {
            site,
            token: token.map(str::to_string),
            refusal: F::refusal,
        }
    }

    /// A request below the API's address.
    pub fn request(&self, method: &str, path: &str) -> Request {
        self.request_at(
            method,
            &format!("{}{path}", self.site.api),
            "application/json",
        )
    }

    /// The same for an address of its own on this server; `accept` is the form
    /// the answer should have.
    pub fn request_at(&self, method: &str, url: &str, accept: &str) -> Request {
        let request = http::request(method, url)
            .header("Accept", accept)
            .header("User-Agent", "joy");
        match &self.token {
            Some(token) => request.bearer(token),
            None => request,
        }
    }

    /// Sends it; every status that is no success is a refusal.
    pub fn send(&self, request: Request) -> Answer<Response> {
        let response = request.send()?;
        match response.is_ok() {
            true => Ok(response),
            false => Err(self.refused(&response)),
        }
    }

    pub fn get(&self, path: &str) -> Answer<Response> {
        self.send(self.request("GET", path))
    }

    pub fn object(&self, path: &str) -> Answer<Value> {
        Ok(self.get(path)?.json()?)
    }

    pub fn list(&self, path: &str) -> Answer<Vec<Value>> {
        Ok(self.get(path)?.json()?)
    }

    /// Sends a JSON body and reads the answer.
    pub fn write(&self, method: &str, path: &str, body: &Value) -> Answer<Value> {
        let request = self.request(method, path).json(body)?;
        Ok(self.send(request)?.json()?)
    }

    pub fn refused(&self, response: &Response) -> Refused {
        (self.refusal)(self.site, response)
            .unwrap_or_else(|| Refused::status(&self.site.name, response))
    }
}

/// A text of an answer, `None` when it is missing or empty.
pub fn text(value: &Value, key: &str) -> Option<String> {
    let text = value.get(key)?.as_str()?;
    (!text.is_empty()).then(|| text.to_string())
}

/// An id of an answer, as a number or as a text.
pub fn id(value: &Value) -> Option<String> {
    let id = value.get("id")?;
    id.as_i64()
        .map(|id| id.to_string())
        .or_else(|| id.as_str().map(str::to_string))
        .filter(|id| !id.is_empty())
}

pub fn flag(value: &Value, pointer: &str) -> bool {
    value
        .pointer(pointer)
        .and_then(Value::as_bool)
        .unwrap_or(false)
}

/// The files among the entries of a tree.
pub fn files(entries: &[Value]) -> impl Iterator<Item = String> + '_ {
    entries
        .iter()
        .filter(|entry| entry.get("type").and_then(Value::as_str) == Some("blob"))
        .filter_map(|entry| text(entry, "path"))
}

/// Whether `text` holds every word of `query`.
pub fn matches(text: &str, query: Option<&str>) -> bool {
    let text = text.to_lowercase();
    query
        .unwrap_or_default()
        .to_lowercase()
        .split_whitespace()
        .all(|word| text.contains(word))
}

/// A path with every part encoded and its slashes kept.
pub fn encode_path(path: &str) -> String {
    path.split('/')
        .map(http::encode)
        .collect::<Vec<_>>()
        .join("/")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn an_id_is_a_text_whatever_the_server_writes() {
        assert_eq!(id(&json!({"id": 7})).as_deref(), Some("7"));
        assert_eq!(id(&json!({"id": "7"})).as_deref(), Some("7"));
        assert_eq!(id(&json!({"id": ""})), None);
    }

    #[test]
    fn a_tree_lists_its_files_only() {
        let tree = [
            json!({"type": "tree", "path": "src"}),
            json!({"type": "blob", "path": "src/main.rs"}),
        ];
        assert_eq!(files(&tree).collect::<Vec<_>>(), ["src/main.rs"]);
    }

    #[test]
    fn a_search_finds_every_word_in_any_case() {
        assert!(matches("acme/Payment-API", Some("api ACME")));
        assert!(matches("acme/api", None));
        assert!(!matches("acme/api", Some("acme web")));
    }

    #[test]
    fn a_path_keeps_its_slashes() {
        assert_eq!(encode_path("docs/a b.md"), "docs/a%20b.md");
    }
}
