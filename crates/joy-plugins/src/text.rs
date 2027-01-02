// Copyright (c) 2027 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! Text a plugin supplies, made safe to show a person.

/// Characters that show nothing but change how the text around them looks or
/// reads: zero-width and bidirectional marks, joiners, invisible operators and
/// tag characters.
fn is_invisible(c: char) -> bool {
    matches!(c,
        '\u{00ad}' | '\u{061c}' | '\u{180e}'
        | '\u{200b}'..='\u{200f}'
        | '\u{202a}'..='\u{202e}'
        | '\u{2060}'..='\u{206f}'
        | '\u{feff}'
        | '\u{fff9}'..='\u{fffb}'
        | '\u{e0000}'..='\u{e007f}')
}

/// `text` without control and invisible formatting characters, which could
/// rewrite what a terminal or a window shows.
pub fn plain(text: &str) -> String {
    text.chars()
        .filter(|c| !c.is_control() && !is_invisible(*c))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn invisible_characters_cannot_reorder_or_hide_text() {
        assert_eq!(plain("a\u{202e}bc\u{2066}d\u{200b}e\u{feff}f"), "abcdef");
        assert_eq!(
            plain("graph\u{1b}[2K\r.example.com\n"),
            "graph[2K.example.com"
        );
        assert_eq!(plain("Grüße, 日本語"), "Grüße, 日本語");
    }
}
