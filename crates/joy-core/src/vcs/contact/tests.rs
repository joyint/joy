// Copyright (c) 2026 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! The classifier corpora and the budget tests.
//!
//! libgit2 compiles `http.c` everywhere except Windows and `winhttp.c` only on
//! Windows, the two producers share no sentence, and every `GIT_ERROR_OS`
//! message carries a tail the operating system wrote in the user's own
//! language. Each corpus below is therefore read twice, once with an English
//! tail and once with a German one, and both readings must give the same state.

use super::*;
use git2::{ErrorClass as Class, ErrorCode as Code};

/// The throttle, the gate and the oracle are process-wide: tests that
/// touch them run one at a time.
static SERIAL: Mutex<()> = Mutex::new(());

fn error(code: Code, class: Class, message: &str) -> git2::Error {
    git2::Error::new(code, class, message)
}

/// Evidence for a contact to `host`, with everything else named.
fn evidence(
    err: git2::Error,
    host: &str,
    transport: Transport,
    direction: ContactDirection,
    credential: CredentialSource,
    token_worked_before: bool,
) -> ContactEvidence {
    ContactEvidence {
        error: err,
        transport,
        direction,
        credential,
        token_worked_before,
        host: host.to_string(),
        proxy: None,
        org_wall: None,
        plugin_not_allowed: false,
    }
}

/// An https fetch with a token that has already worked on this host.
fn https_fetch(err: git2::Error, host: &str) -> ContactEvidence {
    evidence(
        err,
        host,
        Transport::Https,
        ContactDirection::Fetch,
        CredentialSource::TokenPresented,
        true,
    )
}

#[test]
fn every_state_has_a_word_and_an_old_word() {
    let all = [
        (Failure::NeedsSignIn, "needs_sign_in", "denied"),
        (Failure::NeedsOrgApproval, "needs_org_approval", "denied"),
        (Failure::NeedsSso, "needs_sso", "denied"),
        (Failure::NoPushRights, "no_push_rights", "denied"),
        (Failure::NeedsHostTrust, "needs_host_trust", "denied"),
        (Failure::ScopeMissing, "scope_missing", "denied"),
        (Failure::PluginNotAllowed, "plugin_not_allowed", "denied"),
        (Failure::PluginMissing, "plugin_missing", "error"),
        (Failure::PluginOutdated, "plugin_outdated", "error"),
        (Failure::TlsUntrusted, "tls_untrusted", "error"),
        (Failure::ProxyAuth, "proxy_auth", "error"),
        (Failure::RateLimited, "rate_limited", "rate_limited"),
        (Failure::Offline, "offline", "offline"),
        (Failure::Denied, "denied", "denied"),
        (Failure::Error, "error", "error"),
    ];
    let mut words: Vec<&str> = all.iter().map(|(f, _, _)| f.reason()).collect();
    words.sort_unstable();
    words.dedup();
    assert_eq!(words.len(), all.len(), "no two states share a word");
    for (failure, word, old) in all {
        assert_eq!(failure.reason(), word);
        assert_eq!(failure.old_word(), old);
        assert!(
            !failure.sentence("github.com").is_empty(),
            "{word} has a sentence"
        );
    }
    assert_eq!(
        Failure::NeedsSignIn.sentence("github.com"),
        "Sign in to GitHub to sync."
    );
    assert_eq!(
        Failure::Offline.sentence("codeberg.org"),
        "No connection to codeberg.org."
    );
}

#[test]
fn the_status_number_comes_only_from_the_two_libgit2_formats() {
    assert_eq!(
        http_status("unexpected http status code: 404"),
        Some(404),
        "the http.c format of every non Windows build"
    );
    assert_eq!(
        http_status("request failed with status code: 401"),
        Some(401),
        "the winhttp.c format of every Windows build"
    );
    // digits that are NOT a status
    assert_eq!(http_status("cannot push refs/heads/fix-403"), None);
    assert_eq!(http_status("object 401f0a2 is missing"), None);
    assert_eq!(http_status("could not find /srv/401/repo.git"), None);
}

/// The Linux and macOS corpus: libgit2 built against `http.c`, with the OS
/// message appended to every `GIT_ERROR_OS` and `GIT_ERROR_NET` sentence. The
/// German reading must equal the English one: joy reads code, class and status
/// number, never the prose.
#[test]
fn the_openssl_corpus_reads_the_same_in_english_and_in_german() {
    // (code, class, english message, german message, state)
    //
    // Every GIT_ERROR_OS and GIT_ERROR_NET row is a real sentence of this
    // build: libgit2 interpolates the HOST and git_error_vset appends the OS
    // `strerror` (errors.c:182-203). None contains the word "host", which only
    // WinHTTP writes.
    let corpus: Vec<(Code, Class, String, String, Failure)> = vec![
        (
            // streams/socket.c:186, gai_strerror appended
            Code::GenericError,
            Class::Net,
            "failed to resolve address for codeberg.org: Name or service not known".into(),
            "failed to resolve address for codeberg.org: Name oder Dienst nicht bekannt".into(),
            Failure::Offline,
        ),
        (
            // streams/socket.c:244, GIT_ERROR_OS with the host in the format
            // string and errno's text appended: the forge is simply not
            // reachable from this machine
            Code::GenericError,
            Class::Os,
            "failed to connect to codeberg.org: Connection refused".into(),
            "failed to connect to codeberg.org: Verbindungsaufbau abgelehnt".into(),
            Failure::Offline,
        ),
        (
            // the same site with another errno
            Code::GenericError,
            Class::Os,
            "failed to connect to codeberg.org: Network is unreachable".into(),
            "failed to connect to codeberg.org: Das Netzwerk ist nicht erreichbar".into(),
            Failure::Offline,
        ),
        (
            // streams/socket.c:242, libgit2's own whole literal
            Code::GenericError,
            Class::Net,
            "failed to connect to codeberg.org: Operation timed out".into(),
            "failed to connect to codeberg.org: Operation timed out".into(),
            Failure::Offline,
        ),
        (
            // streams/socket.c:294 through net_set_error (socket.c:52)
            Code::GenericError,
            Class::Net,
            "error receiving data from socket: Connection reset by peer".into(),
            "error receiving data from socket: Die Verbindung wurde vom Kommunikationspartner zurückgesetzt"
                .into(),
            Failure::Offline,
        ),
        (
            // streams/socket.c:323, GIT_TIMEOUT
            Code::Timeout,
            Class::Net,
            "could not read from socket: timed out".into(),
            "could not read from socket: timed out".into(),
            Failure::Offline,
        ),
        (
            // the wait bound joy sets itself: an SSL syscall failure is
            // silence, not a certificate fault. It is GIT_ERROR_OS
            // (streams/openssl.c:325), so the tail is strerror(EAGAIN) in the
            // user's own language and only libgit2's own half of the sentence
            // is read
            Code::GenericError,
            Class::Os,
            "SSL error: syscall failure: Resource temporarily unavailable".into(),
            "SSL error: syscall failure: Ressource vorübergehend nicht verfügbar".into(),
            Failure::Offline,
        ),
        (
            // streams/openssl.c:487
            Code::Certificate,
            Class::Ssl,
            "hostname does not match certificate".into(),
            "hostname does not match certificate".into(),
            Failure::TlsUntrusted,
        ),
        (
            // streams/openssl.c:381-384, libgit2's own literal
            Code::Certificate,
            Class::Ssl,
            "the SSL certificate is invalid".into(),
            "the SSL certificate is invalid".into(),
            Failure::TlsUntrusted,
        ),
        (
            // stransport.c:117-120, the Apple build
            Code::Certificate,
            Class::Ssl,
            "untrusted connection error".into(),
            "untrusted connection error".into(),
            Failure::TlsUntrusted,
        ),
        (
            Code::Auth,
            Class::Http,
            "unexpected authentication failure".into(),
            "unexpected authentication failure".into(),
            Failure::NeedsSignIn,
        ),
        (
            // the SERVER sentence, which must not be read as the proxy one
            Code::Auth,
            Class::Http,
            "server requires authentication that we do not support".into(),
            "server requires authentication that we do not support".into(),
            Failure::NeedsSignIn,
        ),
        (
            // http.c:165-169 with server type "proxy" (http.c:98)
            Code::Auth,
            Class::Http,
            "proxy authentication required but no callback set".into(),
            "proxy authentication required but no callback set".into(),
            Failure::ProxyAuth,
        ),
        (
            // http.c:206-208
            Code::Auth,
            Class::Http,
            "proxy requires authentication that we do not support".into(),
            "proxy requires authentication that we do not support".into(),
            Failure::ProxyAuth,
        ),
        (
            // http.c:439-440, "not GIT_EAUTH, because the exact cause
            // is unclear"
            Code::GenericError,
            Class::Http,
            "too many redirects or authentication replays".into(),
            "too many redirects or authentication replays".into(),
            Failure::NeedsSignIn,
        ),
        (
            Code::GenericError,
            Class::Http,
            "unexpected http status code: 401".into(),
            "unexpected http status code: 401".into(),
            Failure::NeedsSignIn,
        ),
        (
            Code::GenericError,
            Class::Http,
            "unexpected http status code: 429".into(),
            "unexpected http status code: 429".into(),
            Failure::RateLimited,
        ),
        (
            Code::GenericError,
            Class::Http,
            "unexpected http status code: 503".into(),
            "unexpected http status code: 503".into(),
            Failure::Offline,
        ),
        (
            Code::GenericError,
            Class::Http,
            "unexpected http status code: 500".into(),
            "unexpected http status code: 500".into(),
            Failure::Error,
        ),
    ];

    // the two producers share no sentence: a WinHTTP literal in this corpus
    // would prove nothing about this build
    for (_, _, english, german, _) in &corpus {
        for message in [english, german] {
            assert!(
                !message.contains("failed to connect to host"),
                "{message} is the WinHTTP wording, not this build's"
            );
        }
    }
    for (code, class, english, german, expected) in corpus {
        for message in [&english, &german] {
            let ev = https_fetch(error(code, class, message), "codeberg.org");
            assert_eq!(classify(&ev), expected, "{class:?}/{code:?}: {message}");
        }
    }
}

#[test]
fn a_proxy_407_names_the_proxy_and_the_two_texts_differ() {
    let through = |message: &str| {
        ContactEvidence {
            error: error(Code::Auth, Class::Http, message),
            transport: Transport::Https,
            direction: ContactDirection::Fetch,
            credential: CredentialSource::TokenPresented,
            token_worked_before: true,
            host: "github.com".to_string(),
            proxy: None,
            org_wall: None,
            plugin_not_allowed: false,
        }
        .through_proxy("proxy.acme.example:8080")
    };

    let wants_password = through("proxy authentication required but no callback set");
    let v = verdict(&wants_password);
    assert_eq!(v.failure, Failure::ProxyAuth);
    assert_eq!(
        v.sentence,
        "The proxy proxy.acme.example:8080 needs a user name and a password."
    );
    assert!(
        !v.sentence.contains("github.com"),
        "the forge is not the proxy: {}",
        v.sentence
    );
    assert_eq!(v.next_step.as_deref(), Some("sign in to the proxy"));

    assert!(
        v.guidance
            .as_deref()
            .is_some_and(|g| g.contains("http.proxy")),
        "{:?}",
        v.guidance
    );

    // off Windows the second text means the proxy offered only NTLM or
    // Negotiate (auth.c:65-71), which no password joy can ask for will satisfy.
    // The button stays; the instruction behind it changes.
    let integrated = through("proxy requires authentication that we do not support");
    let v = verdict(&integrated);
    assert_eq!(v.failure, Failure::ProxyAuth);
    assert_eq!(v.next_step.as_deref(), Some("sign in to the proxy"));
    let guidance = v.guidance.expect("a proxy 407 always says what to do");
    if cfg!(windows) {
        assert!(guidance.contains("http.proxy"), "{guidance}");
    } else {
        assert!(
            guidance.contains("Windows integrated authentication")
                && guidance.contains("github.com"),
            "{guidance}"
        );
    }

    let unknown = https_fetch(
        error(
            Code::Auth,
            Class::Http,
            "proxy authentication required but no callback set",
        ),
        "github.com",
    );
    let v = verdict(&unknown);
    assert_eq!(v.failure, Failure::ProxyAuth);
    assert_eq!(
        v.sentence,
        "A proxy in front of github.com needs a user name and a password."
    );
}

#[test]
fn the_ssh_corpus_separates_a_host_key_from_a_login_from_a_refusal() {
    let key = evidence(
        error(
            Code::Certificate,
            Class::Ssh,
            "invalid or unknown remote ssh hostkey",
        ),
        "github.com",
        Transport::Ssh,
        ContactDirection::Fetch,
        CredentialSource::AgentPresented,
        false,
    );
    assert_eq!(classify(&key), Failure::NeedsHostTrust);

    // joy's OWN refusal, which is the one joy's own check produces: the
    // `certificate_check` closure returns an error, and the class is whatever
    // the closure set: `GIT_ERROR_NET` when it set nothing (libgit2 supplies
    // it), `Callback` when git2 forwards the closure's class (git2 0.21
    // error.rs:362-366). The CODE is `Certificate` in every one.
    for class in [Class::Net, Class::Callback, Class::Ssh, Class::Ssl] {
        let own = evidence(
            error(Code::Certificate, class, "host key not trusted"),
            "github.com",
            Transport::Ssh,
            ContactDirection::Fetch,
            CredentialSource::AgentPresented,
            false,
        );
        assert_eq!(
            classify(&own),
            Failure::NeedsHostTrust,
            "a certificate code on ssh is a host key, class {class:?}"
        );
    }
    // and over https the same code is the TLS chain, never a host key
    let tls = evidence(
        error(Code::Certificate, Class::Net, "certificate not trusted"),
        "github.com",
        Transport::Https,
        ContactDirection::Fetch,
        CredentialSource::TokenPresented,
        false,
    );
    assert_eq!(classify(&tls), Failure::TlsUntrusted);

    let login = evidence(
        error(
            Code::Auth,
            Class::Ssh,
            "username does not match previous request",
        ),
        "github.com",
        Transport::Ssh,
        ContactDirection::Fetch,
        CredentialSource::AgentPresented,
        false,
    );
    assert_eq!(classify(&login), Failure::NeedsSignIn);

    // ssh_libssh2.c:138 hands the remote's own stderr through
    let refusal = |direction| {
        evidence(
            error(
                Code::Eof,
                Class::Ssh,
                "ERROR: Permission to joyint/joy.git denied to someone.",
            ),
            "github.com",
            Transport::Ssh,
            direction,
            CredentialSource::AgentPresented,
            true,
        )
    };
    assert_eq!(
        classify(&refusal(ContactDirection::Push)),
        Failure::NoPushRights
    );
    assert_eq!(classify(&refusal(ContactDirection::Fetch)), Failure::Denied);
    let v = verdict(&refusal(ContactDirection::Push));
    assert!(!v.sentence.contains("Permission to joyint/joy.git"));
    assert!(v.detail.contains("Permission to joyint/joy.git"));
}

/// GIT_ERROR_SSH is not the same as "the remote refused this login": libgit2
/// marks the remote's own stderr with GIT_EEOF (ssh_libssh2.c:138-139) and uses
/// the same class with a generic code for every transport fault of this
/// machine.
#[test]
fn a_generic_ssh_transport_fault_is_not_a_refusal() {
    let faults = [
        // ssh_libssh2.c:578
        "failed to start SSH session: Unable to exchange encryption keys",
        // ssh_libssh2.c:1118
        "unable to initialize libssh2",
        // ssh_libssh2.c:748
        "unable to get the host key",
        // ssh_libssh2.c:443
        "error reading known_hosts",
    ];
    for message in faults {
        for direction in [ContactDirection::Fetch, ContactDirection::Push] {
            let ev = evidence(
                error(Code::GenericError, Class::Ssh, message),
                "github.com",
                Transport::Ssh,
                direction,
                CredentialSource::AgentPresented,
                true,
            );
            let v = verdict(&ev);
            assert_eq!(v.failure, Failure::Error, "{message}");
            assert_ne!(v.failure, Failure::Denied, "{message}");
            assert_ne!(v.failure, Failure::NoPushRights, "{message}");
            assert!(!v.sentence.contains("refuses this login"), "{message}");
        }
    }

    // a timeout stays a timeout even when libssh2 reported it
    let timed_out = evidence(
        error(Code::Timeout, Class::Ssh, "the operation timed out"),
        "github.com",
        Transport::Ssh,
        ContactDirection::Fetch,
        CredentialSource::AgentPresented,
        true,
    );
    assert_eq!(classify(&timed_out), Failure::Offline);
}

/// The Windows corpus: `winhttp.c` shares no sentence with `http.c`, a
/// 401 that no credential satisfies is not `GIT_EAUTH` at all
/// (winhttp.c:998-1046, :1274), and every `GIT_ERROR_OS` message carries
/// `FormatMessageW` output in the user default language.
#[test]
fn the_winhttp_corpus_reads_the_same_in_english_and_in_german() {
    let corpus: Vec<(Code, Class, String, String, Failure)> = vec![
        (
            // the Windows 401: a positive pass through, then -1 with a
            // status sentence
            Code::GenericError,
            Class::Http,
            "request failed with status code: 401".into(),
            "request failed with status code: 401".into(),
            Failure::NeedsSignIn,
        ),
        (
            Code::GenericError,
            Class::Http,
            "request failed with status code: 429".into(),
            "request failed with status code: 429".into(),
            Failure::RateLimited,
        ),
        (
            Code::GenericError,
            Class::Http,
            "request failed with status code: 502".into(),
            "request failed with status code: 502".into(),
            Failure::Offline,
        ),
        (
            // winhttp.c:950, GIT_ERROR_OS with the German tail
            Code::GenericError,
            Class::Os,
            "failed to send request: The operation timed out".into(),
            "failed to send request: Zeitüberschreitung des Vorgangs".into(),
            Failure::Offline,
        ),
        (
            // winhttp.c:870
            Code::GenericError,
            Class::Os,
            "failed to connect to host: A connection attempt failed".into(),
            "failed to connect to host: Es konnte keine Verbindung hergestellt werden".into(),
            Failure::Offline,
        ),
    ];
    for (code, class, english, german, expected) in corpus {
        for message in [&english, &german] {
            let ev = https_fetch(error(code, class, message), "github.com");
            assert_eq!(classify(&ev), expected, "{class:?}/{code:?}: {message}");
        }
    }

    // the seven certificate sentences of winhttp.c:718-740, class Http
    for sentence in WINHTTP_CERTIFICATE_SENTENCES {
        let ev = https_fetch(
            error(Code::GenericError, Class::Http, sentence),
            "github.com",
        );
        assert_eq!(classify(&ev), Failure::TlsUntrusted, "{sentence}");
        assert_eq!(
            verdict(&ev).sentence,
            "The certificate for github.com is not trusted by this machine's certificate store."
        );
    }
}

/// A 404 on a fetch is never "offline": either the organisation has not
/// approved Joy, or the repository is not there for this login. Which of the
/// two it is comes from the CONNECTOR and never from "a token authenticated
/// here once".
#[test]
fn a_404_is_never_offline() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    clear_oracle();
    let not_found = error(
        Code::GenericError,
        Class::Http,
        "unexpected http status code: 404",
    );
    let github = https_fetch(not_found, "github.com");
    let v = verdict(&github);
    assert_eq!(
        v.failure,
        Failure::Error,
        "a signed-in machine plus a 404 on GitHub is still a missing repository"
    );
    assert!(
        v.sentence.contains("does not have this repository"),
        "{}",
        v.sentence
    );

    // Where the connector found the wall, the same 404 is the wall, and
    // the page an owner acts on travels with it.
    let mut walled = https_fetch(
        error(
            Code::GenericError,
            Class::Http,
            "unexpected http status code: 404",
        ),
        "github.com",
    );
    walled.org_wall = Some(super::super::resolver::OrgWall {
        repo: "acme/widgets".to_string(),
        url: Some(
            "https://github.com/organizations/acme/settings/oauth_application_policy".to_string(),
        ),
    });
    assert_eq!(classify(&walled), Failure::NeedsOrgApproval);
    assert_eq!(
        verdict(&walled).action.as_deref(),
        Some("https://github.com/organizations/acme/settings/oauth_application_policy")
    );

    let elsewhere = evidence(
        error(
            Code::GenericError,
            Class::Http,
            "unexpected http status code: 404",
        ),
        "codeberg.org",
        Transport::Https,
        ContactDirection::Fetch,
        CredentialSource::TokenPresented,
        false,
    );
    let v = verdict(&elsewhere);
    assert_eq!(v.failure, Failure::Error);
    assert!(
        v.sentence.contains("does not have this repository"),
        "{}",
        v.sentence
    );
    assert_ne!(v.failure, Failure::Offline);
}

#[test]
fn a_plugin_without_permission_is_allowed_and_not_signed_in_to() {
    let refused = |message: &str, credential| {
        let mut one = https_fetch(
            error(Code::GenericError, Class::Http, message),
            "github.com",
        );
        one.credential = credential;
        one.token_worked_before = false;
        one.plugin_not_allowed = true;
        classify(&one)
    };
    for message in [
        "unexpected http status code: 401",
        "unexpected http status code: 404",
        "too many redirects or authentication replays",
    ] {
        assert_eq!(
            refused(message, CredentialSource::NonePresented),
            Failure::PluginNotAllowed,
            "{message}"
        );
    }
    // The machine's own helper had a login, and the server refused that one.
    assert_eq!(
        refused(
            "unexpected http status code: 401",
            CredentialSource::HelperPresented
        ),
        Failure::NeedsSignIn
    );
    assert_eq!(
        refused(
            "unexpected http status code: 503",
            CredentialSource::NonePresented
        ),
        Failure::Offline
    );
}

#[test]
fn a_refused_push_after_a_working_read_is_no_push_rights() {
    for status in ["403", "404"] {
        let ev = evidence(
            error(
                Code::GenericError,
                Class::Http,
                &format!("unexpected http status code: {status}"),
            ),
            "codeberg.org",
            Transport::Https,
            ContactDirection::Push,
            CredentialSource::TokenPresented,
            true,
        );
        assert_eq!(classify(&ev), Failure::NoPushRights, "status {status}");
    }
}

#[test]
fn a_gitlab_403_waits_the_documented_ban_and_asks_nobody() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    clear_oracle();
    let asked = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    set_oracle(std::sync::Arc::new(CountingOracle {
        asked: asked.clone(),
        answer: Some(OracleAnswer::Denied),
    }));

    let ban = |host: &str| {
        let ev = https_fetch(
            error(
                Code::GenericError,
                Class::Http,
                "unexpected http status code: 403",
            ),
            host,
        );
        verdict(&ev)
    };
    let com = ban("gitlab.com");
    assert_eq!(com.failure, Failure::RateLimited);
    assert_eq!(com.wait, Some(Duration::from_secs(15 * 60)));
    let own = ban("gitlab.acme.example");
    assert_eq!(own.failure, Failure::RateLimited);
    assert_eq!(own.wait, Some(Duration::from_secs(60 * 60)));
    assert_eq!(
        asked.load(std::sync::atomic::Ordering::SeqCst),
        0,
        "the oracle is not consulted on GitLab hosts"
    );

    // nor on the Gitea family (Codeberg's limiter is the same per IP
    // bucket the git request just met)
    let _ = ban("codeberg.org");
    assert_eq!(asked.load(std::sync::atomic::Ordering::SeqCst), 0);
    clear_oracle();
}

struct CountingOracle {
    asked: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    answer: Option<OracleAnswer>,
}

impl RateLimitOracle for CountingOracle {
    fn ask(&self, _host: &str, _status: u16) -> Option<OracleAnswer> {
        self.asked.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        self.answer.clone()
    }
}

#[test]
fn the_oracle_is_asked_once_per_host_and_decides_the_github_403() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    clear_oracle();
    let asked = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    set_oracle(std::sync::Arc::new(CountingOracle {
        asked: asked.clone(),
        answer: Some(OracleAnswer::NeedsOrgApproval {
            url: Some("https://github.com/orgs/acme/policies/applications".to_string()),
        }),
    }));
    let forbidden = || {
        https_fetch(
            error(
                Code::GenericError,
                Class::Http,
                "unexpected http status code: 403",
            ),
            "github.com",
        )
    };
    assert_eq!(classify(&forbidden()), Failure::NeedsOrgApproval);
    let walled = verdict(&forbidden());
    assert_eq!(walled.next_step.as_deref(), Some("open the approval page"));
    assert_eq!(
        walled.action.as_deref(),
        Some("https://github.com/orgs/acme/policies/applications"),
        "the page the button opens travels with the state"
    );
    assert_eq!(
        action_of(&failed(&forbidden())).as_deref(),
        Some("https://github.com/orgs/acme/policies/applications"),
        "and survives the way to the caller"
    );
    assert_eq!(asked.load(std::sync::atomic::Ordering::SeqCst), 1);
    // The call is limited, not the verdict: inside the strike window the
    // connector is not asked again AND its answer still stands.
    for _ in 0..5 {
        assert_eq!(classify(&forbidden()), Failure::NeedsOrgApproval);
    }
    assert_eq!(asked.load(std::sync::atomic::Ordering::SeqCst), 1);
    clear_oracle();

    // with no oracle installed at all nothing is remembered and nothing
    // is invented: the honest state is "error"
    assert_eq!(classify(&forbidden()), Failure::Error);
}

#[test]
fn the_rate_limit_sentence_carries_the_wait_when_there_is_one() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    clear_oracle();
    let too_many = || {
        https_fetch(
            error(
                Code::GenericError,
                Class::Http,
                "unexpected http status code: 429",
            ),
            "github.com",
        )
    };
    // without an oracle the number comes from the strike table, which every
    // host but GitHub uses anyway: the strike window is ten minutes, so the
    // sentence can name it
    let v = verdict(&too_many());
    assert_eq!(v.failure, Failure::RateLimited);
    assert_eq!(v.wait, Some(STRIKE_LASTS));
    assert_eq!(
        v.sentence,
        "GitHub is rate limiting us, retrying in 10 minutes."
    );

    // and on a host the oracle is never asked on, the same
    // table answers instead of "retrying later"
    let codeberg = verdict(&https_fetch(
        error(
            Code::GenericError,
            Class::Http,
            "unexpected http status code: 429",
        ),
        "codeberg.org",
    ));
    assert_eq!(codeberg.failure, Failure::RateLimited);
    assert_eq!(
        codeberg.sentence,
        "Codeberg is rate limiting us, retrying in 10 minutes."
    );

    set_oracle(std::sync::Arc::new(CountingOracle {
        asked: std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0)),
        answer: Some(OracleAnswer::RateLimited {
            wait: Some(Duration::from_secs(5 * 60)),
        }),
    }));
    let v = verdict(&too_many());
    assert_eq!(v.wait, Some(Duration::from_secs(5 * 60)));
    assert_eq!(
        v.sentence,
        "GitHub is rate limiting us, retrying in 5 minutes."
    );
    clear_oracle();

    assert_eq!(
        rate_limited_sentence("github.com", Duration::from_secs(20)),
        "GitHub is rate limiting us, retrying in 1 minute."
    );
}

#[test]
fn the_connectors_answers_are_states() {
    assert_eq!(
        classify_plugin(&PluginEvidence::Missing),
        Failure::PluginMissing
    );
    assert_eq!(
        classify_plugin(&PluginEvidence::Outdated),
        Failure::PluginOutdated
    );
    assert_eq!(
        classify_plugin(&PluginEvidence::ScopeMissing),
        Failure::ScopeMissing
    );
    assert_eq!(
        classify_plugin(&PluginEvidence::NeedsSso {
            url: Some("https://github.com/orgs/acme/sso".into())
        }),
        Failure::NeedsSso
    );
}

#[test]
fn the_detail_line_lists_every_source_that_was_tried() {
    let mut detail = DetailLine::new();
    assert!(detail.is_empty());
    detail.tried("agent", "no identities");
    detail.tried(
        "key ~/.ssh/id_ed25519",
        "passphrase needed (skipped, background)",
    );
    detail.tried(
        "helper 'manager'",
        "fatal: Cannot prompt because user interactivity has been disabled.",
    );
    detail.note("no forge login for github.com");
    assert_eq!(
        detail.to_string(),
        "agent: no identities; key ~/.ssh/id_ed25519: passphrase needed (skipped, background); helper 'manager': fatal: Cannot prompt because user interactivity has been disabled.; no forge login for github.com"
    );
}

#[test]
fn the_error_shows_the_sentence_and_hides_the_engine() {
    let ev = https_fetch(
        error(
            Code::GenericError,
            Class::Http,
            "unexpected http status code: 401",
        ),
        "github.com",
    );
    let e = failed(&ev);
    assert_eq!(failure_of(&e), Failure::NeedsSignIn);
    assert_eq!(e.to_string(), "Sign in to GitHub to sync. (sign in)");
    assert!(!e.to_string().contains("401"));
    assert!(detail_of(&e).unwrap().contains("401"));
}

#[test]
fn a_contact_error_reaches_a_joy_error_with_its_verdict_intact() {
    let ev = https_fetch(
        error(
            Code::GenericError,
            Class::Http,
            "unexpected http status code: 401",
        ),
        "github.com",
    );
    let sentence = failed(&ev).to_string();
    let e = as_joy_error("chats fetch", failed(&ev));

    let carried = e.contact().expect("the verdict travels on");
    assert_eq!(carried.failure, Failure::NeedsSignIn);
    assert_eq!(e.failure(), Failure::NeedsSignIn);
    assert_eq!(e.to_string(), sentence, "the sentence is the person's line");
    assert!(
        !e.to_string().contains("chats fetch") && !e.to_string().contains("401"),
        "{e}"
    );
    let detail = carried.detail.clone().expect("a detail line");
    assert!(detail.starts_with("chats fetch; "), "{detail}");
    assert!(detail.contains("401"), "{detail}");
}

#[test]
fn an_error_that_is_no_contact_keeps_the_old_git_error() {
    let e = as_joy_error(
        "chats fetch",
        anyhow::anyhow!("chat x is in the retired pre-sealing layout"),
    );
    assert!(e.contact().is_none());
    assert_eq!(e.failure(), Failure::Error);
    assert!(matches!(e, crate::error::JoyError::Git(_)));
    assert_eq!(
        e.to_string(),
        "git error: chats fetch failed: chat x is in the retired pre-sealing layout"
    );
}

#[test]
fn an_unclassified_error_is_not_read_for_words() {
    let e = anyhow::anyhow!("chat x is in the retired pre-sealing layout");
    assert_eq!(failure_of(&e), Failure::Error);
    assert_eq!(failure_of(&e).reason(), "error");
    let e = anyhow::anyhow!("could not resolve host: timed out, 403, rate limit");
    assert_eq!(
        failure_of(&e),
        Failure::Error,
        "no state is decided by digits or words in a random sentence"
    );
}

#[test]
fn libgit2s_own_words_never_become_a_contacts_sentence() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    reset_limits();
    reset_throttle();
    reset_credential_memory();
    set_gaps("default=0");

    // what `forge::err` builds: libgit2's own text, carried typed
    let raw = engine_fault(
        "git",
        &error(Code::NotFound, Class::Reference, "reference not found"),
    );
    assert_eq!(raw.to_string(), "git: reference not found");

    let e = run("https://engine.test/o/r", "fetch", true, || {
        Err::<(), _>(engine_fault(
            "git",
            &error(Code::NotFound, Class::Reference, "reference not found"),
        ))
    })
    .expect_err("the fault comes up");
    assert_eq!(failure_of(&e), Failure::Error);
    assert_eq!(
        e.to_string(),
        "The fetch could not be completed in this checkout."
    );
    assert!(
        detail_of(&e).unwrap().contains("reference not found"),
        "libgit2's words are kept, on the detail line"
    );

    // joy's own sentence is not libgit2's and is carried up unchanged
    let mine = run("https://engine.test/o/r", "fetch", true, || {
        Err::<(), _>(anyhow::anyhow!(
            "branch main not found on the forge (renamed or deleted?)"
        ))
    })
    .expect_err("joy's own sentence");
    assert!(
        mine.to_string().contains("not found on the forge"),
        "{mine}"
    );

    reset_credential_memory();
    set_gaps("");
}

#[test]
fn a_connector_answer_carries_its_sentence_and_its_action() {
    let sso = PluginEvidence::NeedsSso {
        url: Some("https://github.com/orgs/acme/sso".into()),
    };
    let v = plugin_verdict(&sso, "github.com");
    assert_eq!(v.failure, Failure::NeedsSso);
    assert_eq!(
        v.sentence,
        "Your organisation requires single sign-on for this login."
    );
    assert_eq!(v.next_step.as_deref(), Some("open the sign-on page"));
    assert_eq!(
        v.action.as_deref(),
        Some("https://github.com/orgs/acme/sso")
    );
    assert!(v.detail.is_empty(), "no libgit2 was involved");

    let e = plugin_failed(&PluginEvidence::Missing, "github.com");
    assert_eq!(failure_of(&e), Failure::PluginMissing);
    assert_eq!(
        e.to_string(),
        "The GitHub connector is missing on this machine. (repair)"
    );
    // a connector that answered `scope_missing` says WHAT it does not
    // allow, in the own words
    assert_eq!(
        plugin_verdict(&PluginEvidence::ScopeMissing, "gitlab.com").sentence,
        "Your GitLab sign in does not allow creating projects."
    );
}

#[test]
fn the_button_is_a_label_and_the_instruction_is_behind_it() {
    let v = verdict(&https_fetch(
        error(
            Code::Certificate,
            Class::Ssl,
            "the SSL certificate is invalid",
        ),
        "github.com",
    ));
    assert_eq!(v.failure, Failure::TlsUntrusted);
    assert_eq!(v.next_step.as_deref(), Some("show what to do"));
    let guidance = v.guidance.expect("the certificate store is what changes");
    assert!(guidance.len() > "show what to do".len());
    if cfg!(target_os = "linux") {
        assert_eq!(
            guidance,
            "add your organisation's CA with update-ca-certificates"
        );
    }
    // every button is short enough to BE a button
    for failure in [
        Failure::NeedsSignIn,
        Failure::NeedsOrgApproval,
        Failure::NeedsSso,
        Failure::NeedsHostTrust,
        Failure::ScopeMissing,
        Failure::PluginNotAllowed,
        Failure::PluginMissing,
        Failure::PluginOutdated,
        Failure::TlsUntrusted,
        Failure::ProxyAuth,
        Failure::Offline,
    ] {
        let step = failure.next_step().expect("a state with a button");
        assert!(
            step.split_whitespace().count() <= 6 && !step.contains(';'),
            "{}: {step}",
            failure.reason()
        );
    }
}

#[test]
fn hosts_and_names_come_out_of_every_url_shape() {
    assert_eq!(host_of("https://codeberg.org/joyint/x.git"), "codeberg.org");
    assert_eq!(host_of("git@github.com:joyint/x.git"), "github.com");
    assert_eq!(host_of("https://user:tok@gitlab.com/a/b"), "gitlab.com");
    // `forge_name` names a HOST, the one its caller already read out
    // of the URL, so the sentence and the throttle key never disagree.
    assert_eq!(forge_name(&host_of("https://codeberg.org/a/b")), "Codeberg");
    assert_eq!(
        forge_name(&host_of("https://git.example.org/a/b")),
        "git.example.org"
    );
    assert_eq!(transport_of("https://codeberg.org/a/b"), Transport::Https);
    assert_eq!(transport_of("git@github.com:a/b.git"), Transport::Ssh);
    assert_eq!(transport_of("ssh://git@github.com/a/b"), Transport::Ssh);
    assert_eq!(transport_of("/tmp/forge.git"), Transport::Local);
    assert_eq!(transport_of("file:///tmp/forge.git"), Transport::Local);
}

/// The shapes a string scan gets wrong and the parser gets right: the scp-like
/// colon introduces a PATH, the bracketed scp form carries a port, an IPv6
/// literal is one host, and a port belongs to the key, not the host name.
#[test]
fn the_host_comes_out_of_the_one_url_parser() {
    assert_eq!(
        host_of("https://gitea.example.com:8443/o/r.git"),
        "gitea.example.com"
    );
    assert_eq!(
        host_of("[git@git.example.com:2222]:o/r.git"),
        "git.example.com"
    );
    assert_eq!(host_of("https://[2001:db8::1]:8443/o/r.git"), "2001:db8::1");
    assert_eq!(host_of("git@[2001:db8::1]:o/r.git"), "2001:db8::1");
    assert_eq!(host_of("ssh://git@GitHub.com/o/r.git"), "github.com");
    // A host that was taken out of a URL already: every sentence is built from
    // one, and `forge_name` reads it here.
    assert_eq!(host_of("github.com"), "github.com");
    assert_eq!(forge_name("github.com"), "GitHub");
    assert_eq!(forge_name("git.example.org"), "git.example.org");
    // An IPv6 host is one name in the sentence too, not the digits in
    // front of its first colon.
    assert_eq!(
        forge_name(&host_of("https://[2001:db8::1]/o/r")),
        "2001:db8::1"
    );
    assert_eq!(host_of("../sibling.git"), "");
    assert_eq!(forge_name(&host_of("/tmp/forge.git")), "the forge");
}

/// A URL that is one in shape but not in detail (a port no port number fits) is
/// still that forge's: the scheme is never the host (else every broken remote
/// shares a throttle gate named `https`), and the transport stays the scheme's
/// (else a forge fault reads as local).
#[test]
fn a_url_the_parser_refuses_still_names_its_host_and_its_transport() {
    assert_eq!(host_of("https://github.com:99999/o/r.git"), "github.com");
    assert_eq!(host_of("ftps://host.example.com/o/r"), "host.example.com");
    assert_eq!(
        host_of("svn+ssh://host.example.com/o/r"),
        "host.example.com"
    );
    assert_eq!(
        host_of("https://user@host.example.com:99999/o/r"),
        "host.example.com"
    );
    assert_eq!(host_of("https://"), "");
    assert_eq!(
        forge_name(&host_of("https://github.com:99999/o/r.git")),
        "GitHub"
    );
    assert_eq!(
        transport_of("https://github.com:99999/o/r.git"),
        Transport::Https
    );
    assert_eq!(
        transport_of("ssh://git@github.com:99999/o/r.git"),
        Transport::Ssh
    );
    assert_eq!(
        transport_of("ftps://host.example.com/o/r"),
        Transport::Local
    );
}

#[test]
fn every_parsed_shape_gets_one_of_the_three_transport_words() {
    assert_eq!(
        transport_of("http://gitea.example.com:3000/a/b"),
        Transport::Https
    );
    assert_eq!(
        transport_of("git+ssh://git@example.com/a/b"),
        Transport::Ssh
    );
    assert_eq!(
        transport_of("[git@git.example.com:2222]:a/b.git"),
        Transport::Ssh
    );
    assert_eq!(transport_of("git://example.com/a/b.git"), Transport::Local);
    assert_eq!(transport_of("C:\\src\\repo"), Transport::Local);
}

#[test]
fn a_verb_costs_the_requests_the_design_counted() {
    assert_eq!(requests("ls-remote", Transport::Https, false), 1);
    assert_eq!(requests("ls-remote", Transport::Https, true), 2);
    assert_eq!(requests("probe", Transport::Https, true), 2);
    assert_eq!(
        requests("fetch", Transport::Https, false),
        2,
        "one connection since download_ref holds it"
    );
    assert_eq!(requests("fetch", Transport::Https, true), 3);
    assert_eq!(requests("clone", Transport::Https, true), 3);
    assert_eq!(requests("push", Transport::Https, true), 3);
    assert_eq!(requests("fetch", Transport::Ssh, true), 2);
    assert_eq!(requests("fetch", Transport::Local, true), 0);
}

#[test]
fn every_millisecond_is_derived_from_the_budget_table() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    set_gaps("");
    assert_eq!(gap_for("codeberg.org"), Duration::from_millis(1111));
    assert_eq!(gap_for("github.com"), Duration::from_millis(500));
    assert_eq!(gap_for("gitlab.com"), Duration::from_millis(200));
    assert_eq!(
        gap_for("git.acme.example"),
        Duration::from_millis(1000),
        "an unknown self hosted host gets the 1.0 budget"
    );
    assert_eq!(
        gap_for(""),
        Duration::ZERO,
        "a path on this machine rides no forge's bucket"
    );
    // the platform may still hand its own numbers in
    set_gaps("git.acme.example=250");
    assert_eq!(gap_for("git.acme.example"), Duration::from_millis(250));
    assert_eq!(
        gap_for("codeberg.org"),
        Duration::from_millis(1111),
        "hosts left out keep the table's value"
    );
    set_gaps("");
}

#[test]
fn the_poll_period_is_the_verbs_requests_over_the_hosts_budget() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    set_gaps("");
    let poll = |host| poll_period(host, "ls-remote", Transport::Https, true);

    // 2 requests / 0.9 = 2.222 s, rounded up
    assert_eq!(poll("codeberg.org"), Duration::from_secs(3));
    // 2 / 2.0 = 1 s exactly
    assert_eq!(poll("github.com"), Duration::from_secs(1));
    // 2 / 5.0 = 0.4 s, and a poll never runs faster than once a second
    assert_eq!(poll("gitlab.com"), Duration::from_secs(1));
    assert_eq!(poll("git.acme.example"), Duration::from_secs(2));

    // requests per minute per host
    let per_minute = |host, budget: f64| {
        let period = poll(host).as_secs();
        let ticks = 60 / period;
        let requests = ticks * requests("ls-remote", Transport::Https, true) as u64;
        assert!(
            requests as f64 <= budget * 60.0,
            "{host}: {requests} requests per minute against a budget of {}",
            budget * 60.0
        );
        requests
    };
    assert_eq!(per_minute("codeberg.org", 0.9), 40);
    assert_eq!(per_minute("github.com", 2.0), 120);

    // N open projects on one host divide the budget
    assert_eq!(
        poll_period_for("codeberg.org", "ls-remote", Transport::Https, true, 2),
        Duration::from_secs(5)
    );
    set_gaps("");
}

#[test]
fn an_https_remote_without_a_credential_is_polled_every_fifteen_minutes() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    set_gaps("");
    reset_anonymous_polls();
    reset_credential_memory();
    assert_eq!(
        poll_period("github.com", "ls-remote", Transport::Https, false),
        ANONYMOUS_POLL_INTERVAL
    );
    assert_eq!(ANONYMOUS_POLL_INTERVAL, Duration::from_secs(900));
    // the gate holds nothing until a poll has taken the slot, and the
    // slot is taken by the poll, not by the asking
    assert!(anonymous_poll_due("github.com").is_none());
    assert!(anonymous_poll_due("github.com").is_none());
    note_anonymous_poll("github.com");
    let next = anonymous_poll_due("github.com").expect("the next tick waits");
    assert!(next > SystemTime::now());
    assert!(anonymous_poll_due("codeberg.org").is_none());
    let why = anonymous_poll_reason("github.com");
    assert!(
        why.contains("github.com") && why.contains("15 minutes"),
        "{why}"
    );
    reset_anonymous_polls();
    set_gaps("");
}

/// A public repository answers the first request, so a poll that carried a
/// token never had to present it. The leg loop then says the token was in hand,
/// so the host is not polled anonymously.
#[test]
fn a_token_in_hand_keeps_a_public_repository_out_of_the_anonymous_lane() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    reset_limits();
    reset_throttle();
    reset_anonymous_polls();
    reset_credential_memory();
    reset_token_memory();
    set_gaps("default=0");

    // the poll goes out with a token and comes back without a challenge
    run_poll("https://public.test/o/r", "ls-remote", true, || Ok(())).unwrap();
    assert!(
        !credential_answers("public.test", Transport::Https, true),
        "`run` alone reads a contact without a challenge as nothing presented"
    );
    // ...which is what the leg loop corrects for a leg built around a token
    note_credential_in_hand("public.test", Transport::Https);
    assert!(credential_answers("public.test", Transport::Https, true));
    assert_eq!(
        poll_period("public.test", "ls-remote", Transport::Https, true),
        Duration::from_secs(1),
        "the budget's period, not fifteen minutes"
    );
    run_poll("https://public.test/o/r", "ls-remote", true, || Ok(()))
        .expect("the next poll is not held");
}

/// The ssh leg says nothing about the https twin behind it: an ssh refusal must
/// not teach the credential memory that nobody is signed in to the host for
/// https.
#[test]
fn an_ssh_refusal_does_not_hold_back_the_https_twin_of_the_same_host() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    reset_limits();
    reset_throttle();
    reset_anonymous_polls();
    reset_credential_memory();
    reset_token_memory();
    set_gaps("default=0");

    // the ssh leg: the host asked for a credential and joy had none
    let refused = run(
        "git@twinned.test:owner/repo.git",
        "ls-remote",
        true,
        || -> anyhow::Result<()> {
            // what the classifier makes of `Class::Ssh` + `Code::Auth`,
            // which is what the leg loop hands `run` back
            Err(anyhow::Error::new(ContactError {
                failure: Failure::NeedsSignIn,
                message: "Not signed in to twinned.test.".into(),
                detail: None,
                action: None,
                next_try: None,
                self_imposed: false,
                renew_hint: false,
            }))
        },
    )
    .expect_err("the ssh leg fails");
    assert_eq!(failure_of(&refused), Failure::NeedsSignIn);
    assert!(
        !credential_answers("twinned.test", Transport::Ssh, true),
        "the engine has learnt that it has no ssh credential for this host"
    );

    // and the twin is untouched: it carries a forge token, which is why
    // the resolver built it at all
    assert!(
        credential_answers("twinned.test", Transport::Https, true),
        "an ssh refusal is no statement about the https credential"
    );
    assert_eq!(
        poll_period("twinned.test", "ls-remote", Transport::Https, true),
        Duration::from_secs(1),
        "so the twin is polled at the budget's period, not once every 15 minutes"
    );
    run_poll(
        "https://twinned.test/owner/repo.git",
        "ls-remote",
        true,
        || Ok(()),
    )
    .expect("the twin contact goes out");
}

/// On the desktop `Auth::Local` claims a credential for EVERY host, so the
/// claim alone can never carry the gate. What carries it is what the credential
/// callbacks really handed over, which `run` remembers per host.
#[test]
fn a_host_nothing_was_ever_presented_to_is_polled_anonymously() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    reset_limits();
    reset_throttle();
    reset_anonymous_polls();
    reset_credential_memory();
    reset_token_memory();
    set_gaps("default=0");

    // before anything is known the claim stands: the first contact goes
    // out and teaches the engine what the machine really has
    assert!(credential_answers("desktop.test", Transport::Https, true));
    assert_eq!(
        poll_period("desktop.test", "ls-remote", Transport::Https, true),
        Duration::from_secs(1),
        "the budget's own period while nothing is known"
    );

    // one contact under `Auth::Local` on a machine with no helper entry
    // for this host: the callback ends in `Cred::default()`, so nothing
    // is presented
    run_poll("https://desktop.test/o/r", "ls-remote", true, || Ok(())).unwrap();
    assert!(
        !credential_answers("desktop.test", Transport::Https, true),
        "the engine has learnt that it has nothing for this host"
    );
    assert_eq!(
        poll_period("desktop.test", "ls-remote", Transport::Https, true),
        ANONYMOUS_POLL_INTERVAL,
        "and polls it once every fifteen minutes"
    );

    let held = run_poll("https://desktop.test/o/r", "ls-remote", true, || Ok(()))
        .expect_err("the second anonymous poll is held");
    assert!(held.to_string().contains("15 minutes"), "{held}");

    // a host joy really presented something to is polled at full speed
    run_poll("https://signed.test/o/r", "ls-remote", true, || {
        note_credential_presented();
        Ok(())
    })
    .unwrap();
    assert!(credential_answers("signed.test", Transport::Https, true));
    assert_eq!(
        poll_period("signed.test", "ls-remote", Transport::Https, true),
        Duration::from_secs(1)
    );

    reset_credential_memory();
    reset_anonymous_polls();
    reset_token_memory();
    set_gaps("");
}

#[test]
fn a_poll_that_found_nobody_home_keeps_its_slot() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    reset_limits();
    reset_throttle();
    reset_anonymous_polls();
    reset_credential_memory();
    set_gaps("default=0");
    let url = "https://down.test/o/r";

    // the host asked for a login and joy had nothing: that is what the
    // gate is for, and the slot is taken
    let asked = run_poll(url, "ls-remote", true, || -> anyhow::Result<()> {
        Err(failed(&https_fetch(
            error(
                Code::GenericError,
                Class::Http,
                "unexpected http status code: 401",
            ),
            "down.test",
        )))
    })
    .expect_err("401");
    assert_eq!(failure_of(&asked), Failure::NeedsSignIn);
    assert!(!credential_answers("down.test", Transport::Https, true));
    assert!(anonymous_poll_due("down.test").is_some());

    reset_anonymous_polls();
    let offline = run_poll(url, "ls-remote", true, || -> anyhow::Result<()> {
        Err(failed(&https_fetch(
            error(Code::GenericError, Class::Net, "failed to connect"),
            "down.test",
        )))
    })
    .expect_err("offline");
    assert_eq!(failure_of(&offline), Failure::Offline);
    assert!(
        anonymous_poll_due("down.test").is_none(),
        "a poll nobody answered does not spend the window"
    );

    reset_credential_memory();
    reset_anonymous_polls();
    set_gaps("");
}

#[test]
fn the_poll_door_holds_an_anonymous_https_poll_and_says_why() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    reset_limits();
    reset_throttle();
    reset_anonymous_polls();
    set_gaps("default=0");
    let url = "https://public.test/o/r.git";

    let mut contacts = 0;
    let first = run_poll(url, "ls-remote", false, || {
        contacts += 1;
        Ok(())
    });
    assert!(first.is_ok(), "the first poll of the window goes out");

    let held = run_poll(url, "ls-remote", false, || {
        contacts += 1;
        Ok(())
    })
    .expect_err("the second poll inside the window is held");
    assert_eq!(contacts, 1, "the forge was contacted once");
    // a held poll is a wait joy imposes on itself, never a refusal by the
    // forge: an older reader reads `needs_sign_in` as `denied` and would block
    // writes
    assert_eq!(failure_of(&held), Failure::RateLimited);
    assert_eq!(failure_of(&held).old_word(), "rate_limited");
    assert!(
        held.to_string().contains("15 minutes") && held.to_string().contains("public.test"),
        "the surface says why: {held}"
    );
    assert!(
        next_try_of(&held).expect("the held poll names its next try") > SystemTime::now(),
        "and when it will be asked again"
    );
    assert!(detail_of(&held).is_none());

    run(url, "ls-remote", false, || {
        contacts += 1;
        Ok(())
    })
    .expect("a person's command goes out");
    assert_eq!(contacts, 2);

    run_poll("https://signed-in.test/o/r", "ls-remote", true, || Ok(())).expect("credentialed");
    run_poll("https://other-public.test/o/r", "ls-remote", false, || {
        Ok(())
    })
    .expect("other host");

    reset_anonymous_polls();
    set_gaps("");
}

#[test]
fn contacts_to_one_host_are_spaced_by_what_the_verb_costs() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    reset_limits();
    reset_throttle();
    set_gaps("paced.test=60,default=0");
    // one credentialed ls-remote is two requests: 120 ms
    let t0 = Instant::now();
    for _ in 0..3 {
        run("https://paced.test/a/b", "ls-remote", true, || Ok(())).unwrap();
    }
    assert!(
        t0.elapsed() >= Duration::from_millis(240),
        "the first leaves at once, the next two wait 120 ms each"
    );
    let t1 = Instant::now();
    run("https://elsewhere.test/x", "fetch", true, || Ok(())).unwrap();
    assert!(t1.elapsed() < Duration::from_millis(50));
    set_gaps("");
}

fn rate_limited(url: &str) -> anyhow::Error {
    failed(&https_fetch(
        error(
            Code::GenericError,
            Class::Http,
            "unexpected http status code: 429",
        ),
        &host_of(url),
    ))
}

#[test]
fn a_429_doubles_the_gap_and_the_strike_survives_the_next_success() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    clear_oracle();
    reset_limits();
    reset_throttle();
    set_gaps("limited.test=50,default=0");
    let url = "https://limited.test/a/b";

    let first = run(url, "ls-remote", true, || -> anyhow::Result<()> {
        Err(rate_limited(url))
    });
    let e = first.unwrap_err();
    assert_eq!(failure_of(&e), Failure::RateLimited);
    let next = next_try_of(&e).expect("a strike names when it ends");
    assert!(next > SystemTime::now());
    assert!(limited_until("limited.test").is_some());

    // THE next contact, with nothing reset in between, already waits the
    // doubled gap: 2 requests * 50 ms * 2^1 = 200 ms. Its slot was reserved on
    // the way out, BEFORE the forge said 429.
    let mut called = false;
    let t0 = Instant::now();
    run(url, "ls-remote", true, || {
        called = true;
        Ok(())
    })
    .unwrap();
    assert!(called);
    assert!(
        t0.elapsed() >= Duration::from_millis(180),
        "the doubled gap of 200 ms for the NEXT contact, waited {:?}",
        t0.elapsed()
    );

    // and so does the one after it. The slots line up one gap behind the
    // other, so a contact that wakes late shortens the next one's wait:
    // every slot is measured from the same start.
    run(url, "ls-remote", true, || Ok(())).unwrap();
    assert!(
        t0.elapsed() >= Duration::from_millis(380),
        "twice the doubled gap of 200 ms, waited {:?}",
        t0.elapsed()
    );

    // the success above did not clear the strike
    assert!(
        limited_until("limited.test").is_some(),
        "the strike survives a success"
    );

    // a second 429 makes the exponent 2: 2 * 50 * 4 = 400 ms, and again
    // from the very next contact
    let _ = run(url, "ls-remote", true, || -> anyhow::Result<()> {
        Err(rate_limited(url))
    });
    run(url, "ls-remote", true, || Ok(())).unwrap();
    assert!(
        t0.elapsed() >= Duration::from_millis(980),
        "three gaps of 200 ms and the twice doubled one of 400 ms, waited {:?}",
        t0.elapsed()
    );

    assert!(run("https://other.test/x", "fetch", true, || Ok(1)).is_ok());
    assert!(limited_until("other.test").is_none());

    reset_limits();
    assert!(limited_until("limited.test").is_none());
    set_gaps("");
}

#[test]
fn a_documented_ban_sets_its_own_next_try() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    clear_oracle();
    reset_limits();
    reset_throttle();
    set_gaps("default=0");
    let url = "https://gitlab.com/a/b";
    let e = run(url, "fetch", true, || -> anyhow::Result<()> {
        Err(failed(&https_fetch(
            error(
                Code::GenericError,
                Class::Http,
                "unexpected http status code: 403",
            ),
            "gitlab.com",
        )))
    })
    .unwrap_err();
    assert_eq!(failure_of(&e), Failure::RateLimited);
    let next = next_try_of(&e).expect("the ban names its end");
    let waits = next
        .duration_since(SystemTime::now())
        .unwrap_or(Duration::ZERO);
    assert!(
        waits > Duration::from_secs(14 * 60) && waits <= Duration::from_secs(15 * 60),
        "gitlab.com bans for 15 minutes, got {waits:?}"
    );
    // but the STRIKE window is joy's own 600 s and never the forge's
    // number: the doubling runs for ten minutes after the last
    // strike, whether the forge asked for three seconds or an hour
    let window = limited_until("gitlab.com")
        .expect("a strike stands")
        .duration_since(SystemTime::now())
        .unwrap_or(Duration::ZERO);
    assert!(
        window > Duration::from_secs(9 * 60) && window <= Duration::from_secs(600),
        "the strike window is ten minutes, got {window:?}"
    );
    reset_limits();
    set_gaps("");
}

#[test]
fn a_credential_that_worked_is_remembered_for_the_host() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    // The fact outlives the process, so it is written to joy's own state file,
    // and a test writes it HERE and never into the person's own state
    // directory.
    let home = tempfile::tempdir().expect("tempdir");
    crate::vcs::resolver::set_state_file(Some(home.path().join("forge-state.json")));
    reset_limits();
    reset_throttle();
    reset_token_memory();
    set_gaps("default=0");
    assert!(!token_worked_before("worked.test"));
    run("https://worked.test/a/b", "ls-remote", true, || {
        // what the engine's credential callback does when it really
        // hands libgit2 a credential
        note_credential_presented();
        Ok(())
    })
    .unwrap();
    assert!(token_worked_before("worked.test"));
    reset_token_memory();
    run("https://worked.test/a/b", "ls-remote", false, || Ok(())).unwrap();
    assert!(!token_worked_before("worked.test"));
    // and neither does a contact never asked for a credential: a public
    // repository answers the first request, the callback never runs, and
    // `Auth::Local` says "credentialed" before it knows. A later 404 must not
    // read as "your organisation must approve Joy".
    reset_token_memory();
    run("https://worked.test/a/b", "ls-remote", true, || Ok(())).unwrap();
    assert!(!token_worked_before("worked.test"));
    reset_token_memory();
    set_gaps("");
    crate::vcs::resolver::set_state_file(None);
}

#[test]
fn only_a_spent_token_is_worth_one_refresh() {
    let spent = https_fetch(
        error(
            Code::GenericError,
            Class::Http,
            "unexpected http status code: 401",
        ),
        "github.com",
    );
    assert!(wants_token_refresh(&spent));
    let never_worked = evidence(
        error(
            Code::GenericError,
            Class::Http,
            "unexpected http status code: 401",
        ),
        "github.com",
        Transport::Https,
        ContactDirection::Fetch,
        CredentialSource::NonePresented,
        false,
    );
    assert!(!wants_token_refresh(&never_worked));
}

#[test]
fn two_credentials_on_one_host_stand_in_queues_of_their_own() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    reset_limits();
    reset_throttle();
    // 200 ms a request: a credentialed fetch reserves 600 ms
    set_gaps("queue.test=200");
    let turn = |lane: Option<&str>| take_turn("queue.test", lane, "fetch", Transport::Https, true);

    let first = turn(Some("account-a"));
    assert!(first.waited.is_zero(), "{:?}", first.waited);
    let other = turn(Some("account-b"));
    assert!(
        other.waited.is_zero(),
        "another credential waited {:?}",
        other.waited
    );
    let nobody = turn(None);
    assert!(
        nobody.waited.is_zero(),
        "the host's own queue waited {:?}",
        nobody.waited
    );
    // the same account again waits its reservation out (the wait is
    // slept here, so every queue is free again afterwards)
    let again = turn(Some("account-a"));
    assert!(
        again.waited >= Duration::from_millis(400),
        "the same credential did not wait: {:?}",
        again.waited
    );
    reset_throttle();
    assert!(turn(None).waited.is_zero());
    let nobody_again = turn(None);
    assert!(
        nobody_again.waited >= Duration::from_millis(400),
        "the host's own queue did not wait: {:?}",
        nobody_again.waited
    );

    reset_throttle();
    set_gaps("");
}

/// The machine's own credentials have no lane: they are one identity per
/// machine and keep the host's queue.
#[test]
fn a_credentials_lane_is_a_fingerprint_and_never_the_token() {
    use crate::vcs::forge::{Auth, ForgeKind};
    let a = Auth::token("ghp_secret_token_a")
        .lane()
        .expect("a token has a lane");
    let a_again = Auth::token("ghp_secret_token_a").lane().unwrap();
    let b = Auth::token("ghp_secret_token_b").lane().unwrap();
    assert_eq!(a, a_again);
    assert_ne!(a, b);
    assert_eq!(a.len(), 16, "{a}");
    assert!(a.chars().all(|c| c.is_ascii_hexdigit()), "{a}");
    assert!(!a.contains("secret") && !a.contains("ghp_"), "{a}");
    assert_eq!(
        Auth::token_for("ghp_secret_token_a", ForgeKind::GitHub)
            .lane()
            .as_deref(),
        Some(a.as_str())
    );
    assert_eq!(Auth::token("").lane(), None);
    assert_eq!(Auth::Local.lane(), None);
}
