// Copyright (c) 2026 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! The block joy manages inside a file that belongs to somebody else. Every
//! byte outside the block stays as it is.

use std::ops::Range;

/// The two lines that enclose a managed block.
pub struct Markers {
    pub start: &'static str,
    pub end: &'static str,
}

/// The block in the instruction files of the AI tools.
pub const INSTRUCTIONS: Markers = Markers {
    start: "<!-- joy:start -->",
    end: "<!-- joy:end -->",
};

impl Markers {
    /// The first complete block: an end marker with the nearest start marker
    /// before it. A marker without its partner is ordinary text.
    fn find(&self, text: &str) -> Option<Range<usize>> {
        let mut from = 0;
        while let Some(offset) = text[from..].find(self.end) {
            let end = from + offset;
            if let Some(start) = text[from..end].rfind(self.start) {
                return Some(from + start..end + self.end.len());
            }
            from = end + self.end.len();
        }
        None
    }

    /// What stands between the markers of the block in `text`.
    pub fn body<'t>(&self, text: &'t str) -> Option<&'t str> {
        let range = self.find(text)?;
        Some(&text[range.start + self.start.len()..range.end - self.end.len()])
    }

    /// `text` with one block that holds `body`: in the place of the block it
    /// has, else at the end. The block takes the line ending of the file.
    pub fn put(&self, text: &str, body: &str) -> String {
        let found = self.find(text);
        let eol = self.line_ending(text, found.as_ref());
        let body = body.trim_matches('\n').replace('\n', eol);
        let block = format!("{}{eol}{body}{eol}{}", self.start, self.end);
        match found {
            Some(range) => {
                let after = self.take_out(&text[range.end..]);
                let after = if after.is_empty() { eol } else { &after };
                format!("{}{block}{after}", &text[..range.start])
            }
            None if text.is_empty() => format!("{block}{eol}"),
            None => format!("{text}{eol}{block}{eol}"),
        }
    }

    /// `text` without its block and the line ending [`Markers::put`] set
    /// around it.
    pub fn take_out(&self, text: &str) -> String {
        let mut text = text.to_string();
        while let Some(range) = self.find(&text) {
            let (before, after) = (&text[..range.start], &text[range.end..]);
            let after = after
                .strip_prefix("\r\n")
                .or_else(|| after.strip_prefix('\n'))
                .unwrap_or(after);
            let before = if after.is_empty() {
                before
                    .strip_suffix("\r\n")
                    .or_else(|| before.strip_suffix('\n'))
                    .unwrap_or(before)
            } else {
                before
            };
            text = format!("{before}{after}");
        }
        text
    }

    /// Whether `text` holds exactly this block and no other.
    pub fn is_current(&self, text: &str, body: &str) -> bool {
        self.put(text, body) == text
    }

    /// Whether `text` is a block and nothing else.
    pub fn is_all_of(&self, text: &str) -> bool {
        self.find(text).is_some() && self.take_out(text).trim().is_empty()
    }

    fn line_ending(&self, text: &str, block: Option<&Range<usize>>) -> &'static str {
        let own = match block {
            Some(range) => [&text[..range.start], &text[range.end..]].concat(),
            None => text.to_string(),
        };
        let sample = if own.contains('\n') { &own } else { text };
        match sample.find('\n') {
            Some(at) if sample[..at].ends_with('\r') => "\r\n",
            _ => "\n",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const M: Markers = INSTRUCTIONS;
    const S: &str = "<!-- joy:start -->";
    const E: &str = "<!-- joy:end -->";

    #[test]
    fn putting_and_taking_out_gives_the_same_bytes() {
        for own in [
            "one line",
            "line\n",
            "line\n\n",
            "line  \n\n\n",
            "line\r\n",
            "line\r\nmore\r\n\r\n",
            "\u{feff}line\n",
        ] {
            let with = M.put(own, "a\nb");
            assert!(with.starts_with(own), "{own:?}");
            assert_eq!(M.take_out(&with), own, "{own:?}");
            assert_eq!(M.put(&with, "a\nb"), with, "{own:?}");
            assert_eq!(M.take_out(&M.put(&with, "other")), own, "{own:?}");
        }
    }

    #[test]
    fn text_above_and_below_stays() {
        let text = format!("above \n\n\n{S}\nold\n{E}\n\n\n  below");
        let put = M.put(&text, "new");
        assert_eq!(put, format!("above \n\n\n{S}\nnew\n{E}\n\n\n  below"));
        assert_eq!(M.take_out(&put), "above \n\n\n\n\n  below");
    }

    #[test]
    fn the_block_takes_the_line_ending_of_the_file() {
        let text = format!("above\r\n\r\n{S}\nold\n{E}\r\nbelow\r\n");
        let put = M.put(&text, "a\nb");
        assert_eq!(
            put,
            format!("above\r\n\r\n{S}\r\na\r\nb\r\n{E}\r\nbelow\r\n")
        );
        assert!(M.is_current(&put, "a\nb"));
        assert!(!M.is_current(&put, "a"));
    }

    #[test]
    fn a_marker_without_its_partner_is_text() {
        for own in [
            format!("above\n{S}\nlost end\n"),
            format!("above\n{E}\nlost start\n"),
            format!("above\n{E}\nbetween\n{S}\nbelow\n"),
        ] {
            assert_eq!(M.take_out(&own), own);
            assert!(!M.is_all_of(&own));
            let put = M.put(&own, "new");
            assert!(put.starts_with(&own));
            assert_eq!(M.put(&put, "new"), put);
            assert_eq!(M.take_out(&put), own);
        }
    }

    #[test]
    fn a_lost_marker_before_a_whole_block_does_not_swallow_the_text_between() {
        let text = format!("{E}\nkeep\n{S}\nkeep too\n{S}\nold\n{E}\n");
        assert_eq!(
            M.put(&text, "new"),
            format!("{E}\nkeep\n{S}\nkeep too\n{S}\nnew\n{E}\n")
        );
    }

    #[test]
    fn a_second_block_goes_and_the_text_around_it_stays() {
        let text = format!("a\n{S}\nold\n{E}\nb\n{S}\nold\n{E}\nc\n");
        let put = M.put(&text, "new");
        assert_eq!(put, format!("a\n{S}\nnew\n{E}\nb\nc\n"));
        assert_eq!(M.take_out(&put), "a\nb\nc\n");
    }

    #[test]
    fn a_file_with_only_the_block_is_recognised() {
        let only = M.put("", "x");
        assert_eq!(only, format!("{S}\nx\n{E}\n"));
        assert!(M.is_all_of(&only));
        assert!(!M.is_all_of(&format!("own\n{only}")));
        assert!(!M.is_all_of(""));
        assert_eq!(M.body(&only), Some("\nx\n"));
    }
}
