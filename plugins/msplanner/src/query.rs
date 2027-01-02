// Copyright (c) 2027 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! Reading and writing queries and forms.

/// The pairs as a query or a form.
pub fn form(pairs: &[(&str, &str)]) -> String {
    pairs
        .iter()
        .map(|(key, value)| format!("{key}={}", encoded(value)))
        .collect::<Vec<_>>()
        .join("&")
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

/// The value of a parameter, `None` when it is missing or empty.
pub fn parameter(query: &str, name: &str) -> Option<String> {
    query
        .split('&')
        .filter_map(|pair| pair.split_once('='))
        .find(|(key, _)| key.eq_ignore_ascii_case(name))
        .map(|(_, value)| decoded(&value.replace('+', " ")))
        .filter(|value| !value.is_empty())
}

pub fn decoded(text: &str) -> String {
    let mut bytes = Vec::with_capacity(text.len());
    let mut rest = text.as_bytes();
    while let [first, after @ ..] = rest {
        rest = after;
        let hex = after
            .get(..2)
            .filter(|hex| *first == b'%' && hex.iter().all(u8::is_ascii_hexdigit))
            .and_then(|hex| std::str::from_utf8(hex).ok())
            .and_then(|hex| u8::from_str_radix(hex, 16).ok());
        match hex {
            Some(byte) => {
                bytes.push(byte);
                rest = &after[2..];
            }
            None => bytes.push(*first),
        }
    }
    String::from_utf8_lossy(&bytes).into_owned()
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
    fn a_query_is_read_by_name() {
        let query = "state=x&code=a%2Fb+c%3D&error_description=";
        assert_eq!(parameter(query, "code").as_deref(), Some("a/b c="));
        assert_eq!(parameter(query, "error_description"), None);
        assert_eq!(parameter(query, "error"), None);
        assert_eq!(decoded("100% %zz %C3%BC"), "100% %zz \u{fc}");
    }
}
