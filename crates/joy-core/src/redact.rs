// Copyright (c) 2026 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! Secrets out of text (JOY-02FE-EF, ADR rule 5 of JP-00ED-EE): the
//! one redaction by shape. It lives here, below every host, so joy-core
//! redacts what it logs itself (a forge plugin's stderr) and the
//! telemetry layer, the platform and the desktop reach the same one,
//! the hosts through `joy_telemetry::redact_text`.

/// What stands where a secret stood.
pub const REDACTED: &str = "[redacted]";

fn token_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '=' | '+' | '/' | '.' | '~')
}

/// Secrets by shape inside free text (ADR rule 5): joy delegation,
/// session and recovery keys, GitHub and GitLab tokens, HTTP `Basic`,
/// `Bearer` and `token` credentials, the value of an `Authorization`
/// header, and the password in a URL's userinfo
/// (`https://user:secret@host` keeps `user`).
///
/// The one redaction of joy's Rust components: the telemetry layer runs
/// every message, attribute and span error through it, and a host that
/// writes text of its own into a log (the platform, the desktop backend)
/// calls it before it does.
pub fn redact_text(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    let mut copied = 0;
    while i < text.len() {
        if !text.is_char_boundary(i) {
            i += 1;
            continue;
        }
        let rest = &text[i..];
        let prev = text[..i].chars().next_back();
        if let Some((keep, skip)) = secret_at(rest, prev) {
            out.push_str(&text[copied..i + keep]);
            out.push_str(REDACTED);
            i += keep + skip;
            copied = i;
        } else {
            i += 1;
        }
    }
    out.push_str(&text[copied..]);
    out
}

/// Token shapes by their published prefix, with the least body length
/// that makes the match a credential rather than a word.
const PREFIXED: &[(&str, usize)] = &[
    ("joy_t_", 20),
    ("joy_s_", 20),
    ("joy_r_", 16),
    ("github_pat_", 16),
    ("ghp_", 16),
    ("gho_", 16),
    ("ghu_", 16),
    ("ghs_", 16),
    ("ghr_", 16),
    ("glpat-", 16),
];

/// HTTP credential schemes, written as they are sent.
const SCHEMES: &[(&str, usize)] = &[("Basic ", 8), ("Bearer ", 8), ("bearer ", 8)];

/// `token <x>` is also an English phrase, so only a long body with a
/// digit in it counts.
const TOKEN_SCHEMES: &[&str] = &["token ", "Token "];

/// A secret starting at the front of `rest`: how many bytes of it stay
/// (a header name, a URL's user) and how many after them are replaced.
fn secret_at(rest: &str, prev: Option<char>) -> Option<(usize, usize)> {
    let at_word_start = !prev.is_some_and(|c| c.is_ascii_alphanumeric());
    if at_word_start {
        for (prefix, min) in PREFIXED {
            if let Some(body) = rest.strip_prefix(prefix) {
                let len = token_len(body);
                if len >= *min {
                    return Some((0, prefix.len() + len));
                }
            }
        }
        for (scheme, min) in SCHEMES {
            if let Some(body) = rest.strip_prefix(scheme) {
                let len = token_len(body);
                if len >= *min {
                    return Some((0, scheme.len() + len));
                }
            }
        }
        for scheme in TOKEN_SCHEMES {
            if let Some(body) = rest.strip_prefix(scheme) {
                let len = token_len(body);
                if len >= 20 && body[..len].bytes().any(|b| b.is_ascii_digit()) {
                    return Some((0, scheme.len() + len));
                }
            }
        }
        if let Some(found) = authorization_value(rest) {
            return Some(found);
        }
    }
    url_password(rest)
}

/// Bytes of `text` from its start that can belong to a token.
fn token_len(text: &str) -> usize {
    text.find(|c: char| !token_char(c)).unwrap_or(text.len())
}

/// `Authorization: <value>` or `"authorization": "<value>"`: the header
/// name stays, its value up to the end of the line or the closing quote
/// goes, whatever scheme it uses.
fn authorization_value(rest: &str) -> Option<(usize, usize)> {
    const NAME: &str = "authorization";
    let head = rest.get(..NAME.len())?;
    if !head.eq_ignore_ascii_case(NAME) {
        return None;
    }
    let after = &rest[NAME.len()..];
    let sep = after.find(|c: char| !matches!(c, '"' | '\'' | ' ' | '\t'))?;
    if !matches!(after[sep..].chars().next(), Some(':' | '=')) {
        return None;
    }
    let value_start = sep
        + 1
        + after[sep + 1..]
            .find(|c: char| !matches!(c, '"' | '\'' | ' ' | '\t'))
            .unwrap_or(after.len() - sep - 1);
    let value = &after[value_start..];
    let len = value
        .find(['"', '\'', '\n', '\r', ',', ';', '}'])
        .unwrap_or(value.len());
    let len = value[..len].trim_end().len();
    (len > 0).then_some((NAME.len() + value_start, len))
}

/// `scheme://user:password@host`: the user stays, the password goes. A
/// userinfo without a colon is a user name (`ssh://git@host`); a token
/// standing there alone is caught by its prefix.
fn url_password(rest: &str) -> Option<(usize, usize)> {
    let authority = rest.strip_prefix("://")?;
    let end = authority
        .find(|c: char| matches!(c, '/' | '?' | '#' | '"' | '\'' | '<' | '>') || c.is_whitespace())
        .unwrap_or(authority.len());
    let userinfo = &authority[..authority[..end].rfind('@')?];
    let colon = userinfo.find(':')?;
    let password = userinfo.len() - colon - 1;
    (password > 0).then_some((3 + colon + 1, password))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every secret shape joy or a forge hands out, in free text.
    #[test]
    fn every_secret_shape_is_redacted() {
        let body = "AbCdEf0123456789xyzQRS";
        for prefix in [
            "joy_t_",
            "joy_s_",
            "joy_r_",
            "github_pat_",
            "ghp_",
            "gho_",
            "ghu_",
            "ghs_",
            "ghr_",
            "glpat-",
        ] {
            let text = format!("got {prefix}{body} here");
            assert_eq!(redact_text(&text), "got [redacted] here", "{prefix}");
        }
        assert_eq!(
            redact_text("hdr Bearer abcdefghijklmnop end"),
            "hdr [redacted] end"
        );
        assert_eq!(
            redact_text("hdr token 0123456789abcdefghij0123 end"),
            "hdr [redacted] end"
        );
        assert_eq!(
            redact_text("Authorization: custom-scheme s3cr3t"),
            "Authorization: [redacted]"
        );
        assert_eq!(
            redact_text(r#"{"authorization": "Bearer x", "item": "JOY-1"}"#),
            r#"{"authorization": "[redacted]", "item": "JOY-1"}"#
        );
        assert_eq!(
            redact_text("clone https://x-access-token:s3cr3t@github.com/a/b failed"),
            "clone https://x-access-token:[redacted]@github.com/a/b failed"
        );
        assert_eq!(
            redact_text("push https://ghp_abcdefghijklmnop0123@github.com/a/b"),
            "push https://[redacted]@github.com/a/b"
        );
    }

    /// What must stay readable: words that only look like a scheme, a
    /// user without a password, a prefix inside a longer word.
    #[test]
    fn plain_text_survives_redaction() {
        for text in [
            "the token expired yesterday",
            "authorization failed: guard denied",
            "ssh://git@github.com/joyint/joy.git",
            "https://github.com/joyint/joy",
            "thighs_and_knees_are_sore_today",
            "Basic abc",
            "Grüße, token ünd Bearer ä",
        ] {
            assert_eq!(redact_text(text), text);
        }
    }
}
