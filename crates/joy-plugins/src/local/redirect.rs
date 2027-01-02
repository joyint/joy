// Copyright (c) 2027 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! Receives the browser when a sign-in sends it back to this machine.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, ErrorKind, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use base64ct::{Base64UrlUnpadded, Encoding};

use crate::services::Redirect;

const LOOK_AGAIN: Duration = Duration::from_millis(50);
const LONGEST_REQUEST: u64 = 16 * 1024;

/// The open redirects of one call; each answers the two calls of
/// [`crate::services::Ui`].
#[derive(Default)]
pub struct Redirects(Mutex<HashMap<String, TcpListener>>);

impl Redirects {
    /// A free port of this machine. The address is a literal one, as sign-in
    /// pages have it registered.
    pub fn open(&self) -> Option<Redirect> {
        let listener = TcpListener::bind("127.0.0.1:0").ok()?;
        listener.set_nonblocking(true).ok()?;
        let address = format!("http://127.0.0.1:{}", listener.local_addr().ok()?.port());
        let mut random = [0u8; 32];
        getrandom::fill(&mut random).ok()?;
        let state = Base64UrlUnpadded::encode_string(&random);
        self.0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(state.clone(), listener);
        Some(Redirect { address, state })
    }

    /// The query of the one request that carries `state`. Every other request is
    /// turned away. Ends early when `cancelled` says so.
    pub fn wait(
        &self,
        state: &str,
        wait: Duration,
        cancelled: impl Fn() -> bool,
    ) -> Option<String> {
        let listener = self
            .0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(state)?;
        let started = Instant::now();
        while started.elapsed() < wait && !cancelled() {
            match listener.accept() {
                Ok((browser, _)) => {
                    if let Some(query) = receive(browser, state) {
                        return Some(query);
                    }
                }
                Err(e) if e.kind() == ErrorKind::WouldBlock => std::thread::sleep(LOOK_AGAIN),
                Err(_) => return None,
            }
        }
        None
    }
}

fn receive(browser: TcpStream, state: &str) -> Option<String> {
    use std::io::Read;
    browser.set_nonblocking(false).ok()?;
    browser
        .set_read_timeout(Some(Duration::from_secs(5)))
        .ok()?;
    let mut line = String::new();
    BufReader::new(browser.try_clone().ok()?.take(LONGEST_REQUEST))
        .read_line(&mut line)
        .ok()?;
    let query = query_of(&line, state);
    answer(browser, query.is_some());
    query
}

/// The query of a request line, when it hands `state` back.
fn query_of(line: &str, state: &str) -> Option<String> {
    let (_, query) = line.split_whitespace().nth(1)?.split_once('?')?;
    query
        .split('&')
        .any(|pair| pair.strip_prefix("state=") == Some(state))
        .then(|| query.to_string())
}

fn answer(mut browser: TcpStream, ours: bool) {
    let (status, text) = match ours {
        true => ("200 OK", "Go back to Joy. You can close this tab."),
        false => ("404 Not Found", "There is nothing here."),
    };
    let page = format!("<!doctype html><meta charset=\"utf-8\"><title>Joy</title><p>{text}</p>");
    let _ = write!(
        browser,
        "HTTP/1.1 {status}\r\nContent-Type: text/html; charset=utf-8\r\n\
         Content-Length: {}\r\nConnection: close\r\n\r\n{page}",
        page.len()
    );
    let _ = browser.flush();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_request_with_our_state_counts() {
        let line = |target: &str| format!("GET {target} HTTP/1.1\r\n");
        assert_eq!(
            query_of(&line("/?code=x&state=abc"), "abc").as_deref(),
            Some("code=x&state=abc")
        );
        for target in ["/favicon.ico", "/?code=x", "/?code=x&state=abcd"] {
            assert_eq!(query_of(&line(target), "abc"), None, "{target}");
        }
    }

    #[test]
    fn an_unknown_state_waits_for_nothing() {
        let redirects = Redirects::default();
        assert_eq!(redirects.wait("x", Duration::from_secs(60), || false), None);
    }
}
