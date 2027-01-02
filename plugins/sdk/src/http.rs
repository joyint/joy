// Copyright (c) 2027 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! A small HTTP client. joy sends the request: its proxy and its certificates
//! apply, and only the servers the person allowed are reached.

use std::io::{Read, Write};

use serde::de::DeserializeOwned;
use serde::Serialize;
use wasip2::http::outgoing_handler;
use wasip2::http::types::{
    ErrorCode, Fields, IncomingBody, IncomingResponse, Method, OutgoingBody, OutgoingRequest,
    Scheme,
};

use crate::Error;

const MOST_REDIRECTS: usize = 5;

/// A request being built. A status such as 404 is an answer, not an error.
#[derive(Clone)]
pub struct Request {
    method: String,
    url: String,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
    redirects: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Response {
    pub status: u16,
    headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

pub fn get(url: impl Into<String>) -> Request {
    request("GET", url)
}

pub fn post(url: impl Into<String>) -> Request {
    request("POST", url)
}

pub fn patch(url: impl Into<String>) -> Request {
    request("PATCH", url)
}

pub fn put(url: impl Into<String>) -> Request {
    request("PUT", url)
}

pub fn delete(url: impl Into<String>) -> Request {
    request("DELETE", url)
}

pub fn request(method: &str, url: impl Into<String>) -> Request {
    Request {
        method: method.to_string(),
        url: url.into(),
        headers: Vec::new(),
        body: Vec::new(),
        redirects: MOST_REDIRECTS,
    }
}

impl Request {
    pub fn header(mut self, name: &str, value: impl Into<String>) -> Self {
        self.headers.push((name.to_string(), value.into()));
        self
    }

    pub fn bearer(self, token: &str) -> Self {
        self.header("Authorization", format!("Bearer {token}"))
    }

    /// Adds to the address, each name and value encoded.
    pub fn query(mut self, pairs: &[(&str, &str)]) -> Self {
        self.url
            .push(if self.url.contains('?') { '&' } else { '?' });
        self.url.push_str(&form(pairs));
        self
    }

    pub fn json(self, value: &impl Serialize) -> Result<Self, Error> {
        let text = serde_json::to_vec(value).map_err(|e| Error::Invalid(e.to_string()))?;
        Ok(self.body("application/json", text))
    }

    pub fn form(self, pairs: &[(&str, &str)]) -> Self {
        self.body("application/x-www-form-urlencoded", form(pairs))
    }

    pub fn body(mut self, content_type: &str, body: impl Into<Vec<u8>>) -> Self {
        self.body = body.into();
        self.header("Content-Type", content_type)
    }

    /// Answers a redirect as it is.
    pub fn without_redirects(mut self) -> Self {
        self.redirects = 0;
        self
    }

    pub fn send(mut self) -> Result<Response, Error> {
        loop {
            let response = self.send_once()?;
            let target = response.header("location").map(str::to_string);
            match target {
                Some(target) if self.redirects > 0 && is_redirect(response.status) => {
                    self.follow(response.status, &target)?;
                }
                _ => return Ok(response),
            }
        }
    }

    fn follow(&mut self, status: u16, target: &str) -> Result<(), Error> {
        let from = Url::parse(&self.url)?;
        let to = from.join(target)?;
        let keeps_method = matches!(status, 307 | 308) || self.method == "GET";
        if !keeps_method && self.method != "HEAD" {
            self.method = "GET".to_string();
            self.body.clear();
            self.headers
                .retain(|(name, _)| !name.eq_ignore_ascii_case("content-type"));
        }
        if (from.secure, &from.authority) != (to.secure, &to.authority) {
            self.headers.retain(|(name, _)| !carries_a_secret(name));
        }
        self.url = to.to_string();
        self.redirects -= 1;
        Ok(())
    }

    fn send_once(&self) -> Result<Response, Error> {
        let url = Url::parse(&self.url)?;
        let wrong = |what: &str| Error::Invalid(format!("the request's {what} cannot be sent"));
        let headers: Vec<(String, Vec<u8>)> = self
            .headers
            .iter()
            .map(|(name, value)| (name.to_ascii_lowercase(), value.as_bytes().to_vec()))
            .collect();
        let headers = Fields::from_list(&headers).map_err(|_| wrong("headers"))?;
        let request = OutgoingRequest::new(headers);
        request
            .set_method(&method(&self.method))
            .map_err(|()| wrong("method"))?;
        let scheme = if url.secure {
            Scheme::Https
        } else {
            Scheme::Http
        };
        request
            .set_scheme(Some(&scheme))
            .map_err(|()| wrong("address"))?;
        request
            .set_authority(Some(&url.authority))
            .map_err(|()| wrong("address"))?;
        request
            .set_path_with_query(Some(&url.path))
            .map_err(|()| wrong("address"))?;

        let body = request.body().map_err(|()| wrong("body"))?;
        let coming = outgoing_handler::handle(request, None).map_err(|e| said(&url, e))?;
        if !self.body.is_empty() {
            let mut out = body.write().map_err(|()| wrong("body"))?;
            out.write_all(&self.body).map_err(|_| wrong("body"))?;
            out.flush().map_err(|_| wrong("body"))?;
        }
        OutgoingBody::finish(body, None).map_err(|e| said(&url, e))?;

        coming.subscribe().block();
        let response = match coming.get() {
            Some(Ok(answer)) => answer.map_err(|e| said(&url, e))?,
            _ => return Err(Error::Failed("the answer got lost".into())),
        };
        receive(&url, response)
    }
}

fn receive(url: &Url, response: IncomingResponse) -> Result<Response, Error> {
    let broken = || Error::Unreachable(format!("{} broke off its answer", url.authority));
    let status = response.status();
    let headers = response
        .headers()
        .entries()
        .into_iter()
        .map(|(name, value)| (name, String::from_utf8_lossy(&value).into_owned()))
        .collect();
    let incoming = response.consume().map_err(|()| broken())?;
    let mut body = Vec::new();
    {
        let mut stream = incoming.stream().map_err(|()| broken())?;
        stream.read_to_end(&mut body).map_err(|_| broken())?;
    }
    drop(IncomingBody::finish(incoming));
    Ok(Response {
        status,
        headers,
        body,
    })
}

impl Response {
    pub fn is_ok(&self) -> bool {
        (200..300).contains(&self.status)
    }

    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(known, _)| known.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }

    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }

    pub fn json<T: DeserializeOwned>(&self) -> Result<T, Error> {
        serde_json::from_slice(&self.body)
            .map_err(|e| Error::Failed(format!("the server's answer makes no sense: {e}")))
    }
}

fn method(name: &str) -> Method {
    match name {
        "GET" => Method::Get,
        "HEAD" => Method::Head,
        "POST" => Method::Post,
        "PUT" => Method::Put,
        "DELETE" => Method::Delete,
        "PATCH" => Method::Patch,
        other => Method::Other(other.to_string()),
    }
}

fn is_redirect(status: u16) -> bool {
    matches!(status, 301 | 302 | 303 | 307 | 308)
}

fn carries_a_secret(header: &str) -> bool {
    ["authorization", "cookie", "private-token"]
        .iter()
        .any(|name| header.eq_ignore_ascii_case(name))
}

fn said(url: &Url, error: ErrorCode) -> Error {
    let server = &url.authority;
    match error {
        ErrorCode::HttpRequestDenied => Error::Denied(format!("the plugin may not reach {server}")),
        ErrorCode::TlsProtocolError if !url.secure => Error::Denied(format!(
            "joy sends nothing unencrypted to {server}; it needs an https address"
        )),
        ErrorCode::DestinationNotFound | ErrorCode::DnsError(_) => {
            Error::Unreachable(format!("there is no server {server}"))
        }
        ErrorCode::ConnectionRefused => Error::Unreachable(format!("{server} does not answer")),
        ErrorCode::ConnectionTimeout | ErrorCode::HttpResponseTimeout => {
            Error::Unreachable(format!("{server} did not answer in time"))
        }
        ErrorCode::HttpResponseBodySize(_) => {
            Error::Failed(format!("the answer of {server} is too large"))
        }
        ErrorCode::InternalError(Some(text)) => {
            Error::Unreachable(format!("{server} could not be reached: {text}"))
        }
        other => Error::Unreachable(format!("{server} could not be reached: {other:?}")),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Url {
    secure: bool,
    authority: String,
    /// With the query, never empty.
    path: String,
}

impl Url {
    fn parse(text: &str) -> Result<Url, Error> {
        let wrong = || Error::Invalid(format!("{text:?} is no web address"));
        let (scheme, rest) = text.split_once("://").ok_or_else(wrong)?;
        let secure = match scheme.to_ascii_lowercase().as_str() {
            "https" => true,
            "http" => false,
            _ => return Err(wrong()),
        };
        let rest = rest.split('#').next().unwrap_or_default();
        let (authority, path) = match rest.find(['/', '?']) {
            Some(at) => rest.split_at(at),
            None => (rest, ""),
        };
        if authority.is_empty() || authority.contains('@') {
            return Err(wrong());
        }
        Ok(Url {
            secure,
            authority: authority.to_ascii_lowercase(),
            path: match path.starts_with('/') {
                true => path.to_string(),
                false => format!("/{path}"),
            },
        })
    }

    /// Where a `Location` header leads.
    fn join(&self, target: &str) -> Result<Url, Error> {
        let scheme = if self.secure { "https" } else { "http" };
        if target.contains("://") {
            return Url::parse(target);
        }
        if let Some(rest) = target.strip_prefix("//") {
            return Url::parse(&format!("{scheme}://{rest}"));
        }
        let path = self.path.split('?').next().unwrap_or("/");
        let path = if target.starts_with('/') {
            target.to_string()
        } else if target.starts_with('?') {
            format!("{path}{target}")
        } else {
            let parent = path.rfind('/').map_or("/", |at| &path[..=at]);
            format!("{parent}{target}")
        };
        Url::parse(&format!("{scheme}://{}{path}", self.authority))
    }
}

impl std::fmt::Display for Url {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let scheme = if self.secure { "https" } else { "http" };
        write!(f, "{scheme}://{}{}", self.authority, self.path)
    }
}

/// Names and values as a query or a form carries them.
pub fn form(pairs: &[(&str, &str)]) -> String {
    pairs
        .iter()
        .map(|(name, value)| format!("{}={}", encode(name), encode(value)))
        .collect::<Vec<_>>()
        .join("&")
}

/// One part of a path or a query.
pub fn encode(text: &str) -> String {
    let mut out = String::new();
    for byte in text.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                out.push(byte.into())
            }
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn joined(target: &str) -> String {
        let from = Url::parse("https://example.com/a/b?c=d").unwrap();
        from.join(target).unwrap().to_string()
    }

    #[test]
    fn a_redirect_leads_where_a_browser_would_go() {
        assert_eq!(joined("http://other.example/x"), "http://other.example/x");
        assert_eq!(joined("//other.example"), "https://other.example/");
        assert_eq!(joined("/x?y"), "https://example.com/x?y");
        assert_eq!(joined("x"), "https://example.com/a/x");
        assert_eq!(joined("?x"), "https://example.com/a/b?x");
    }

    #[test]
    fn an_address_that_hides_its_server_is_refused() {
        for bad in [
            "example.com",
            "ftp://example.com",
            "https://",
            "https://example.com@other.example/",
        ] {
            assert!(Url::parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_secret_stays_behind_when_the_server_changes() {
        let mut request = get("https://example.com/a").bearer("secret");
        request.follow(302, "/b").unwrap();
        assert_eq!(request.headers.len(), 1);
        request.follow(302, "https://other.example/c").unwrap();
        assert!(request.headers.is_empty());
    }

    #[test]
    fn a_redirected_post_goes_on_without_its_body_unless_told_otherwise() {
        let sent = post("https://example.com/a").form(&[("x", "1")]);
        let mut request = sent.clone();
        request.follow(303, "/b").unwrap();
        assert_eq!((request.method.as_str(), request.body.len()), ("GET", 0));
        let mut request = sent;
        request.follow(307, "/b").unwrap();
        assert_eq!((request.method.as_str(), request.body.len()), ("POST", 3));
    }

    #[test]
    fn names_and_values_are_encoded() {
        assert_eq!(form(&[("a b", "c&d/ä")]), "a%20b=c%26d%2F%C3%A4");
        assert_eq!(
            get("https://example.com/?x=1").query(&[("y", "2")]).url,
            "https://example.com/?x=1&y=2"
        );
    }
}
