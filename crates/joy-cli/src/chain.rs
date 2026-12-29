// Copyright (c) 2026 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! Chaining (JOY-02E1-10): `joy add task "X" | joy start`.
//!
//! A command that makes or changes ONE item hands that item's ID to the
//! command behind it. Typed alone, such a command says what it always
//! said. Only where its stdout is not a terminal does the ID go there,
//! alone on a line, and what the command says goes to stderr: it stays
//! on the screen and stays out of the next command's input.
//!
//! The command behind it is written without an ID and reads it from its
//! stdin, where that is not a terminal. Nothing arriving there is the
//! missing ID it always was.

use std::io::{BufRead, IsTerminal};

/// Does this command's stdout go somewhere else than to a terminal?
/// `--json` is an answer of its own and is never replaced by the ID.
pub fn passes_on() -> bool {
    !crate::output::is_json() && !std::io::stdout().is_terminal()
}

/// One line of what a chainable command says to the person.
pub fn say_line(line: std::fmt::Arguments) {
    if passes_on() {
        eprintln!("{line}");
    } else {
        println!("{line}");
    }
}

/// `println!` for a chainable command: see [`say_line`].
macro_rules! say {
    ($($arg:tt)*) => {
        $crate::chain::say_line(format_args!($($arg)*))
    };
}
pub(crate) use say;

/// Hand the item this command was about to the command behind it.
pub fn pass_on(id: &str) {
    if passes_on() {
        println!("{id}");
    }
}

/// The item a command is about: the ID written, or the one a command in
/// front handed over. `command` is the path of the subcommand, for the
/// error a missing ID has always been.
pub fn item_id(given: Option<String>, command: &[&str]) -> String {
    if let Some(id) = given {
        return id;
    }
    let stdin = std::io::stdin();
    if !stdin.is_terminal() {
        if let Some(id) = first_id(stdin.lock()) {
            return id;
        }
    }
    crate::usage_error(
        command,
        clap::error::ErrorKind::MissingRequiredArgument,
        "the following required arguments were not provided:\n  <ID>",
    )
}

/// The first word that arrives: the ID stands alone on its line.
fn first_id(input: impl BufRead) -> Option<String> {
    input
        .lines()
        .map_while(Result::ok)
        .find_map(|line| line.split_whitespace().next().map(str::to_string))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_id_is_the_first_word_that_arrives() {
        assert_eq!(first_id("IT-0001\n".as_bytes()).as_deref(), Some("IT-0001"));
        assert_eq!(
            first_id("\n  IT-0002 \nIT-0003\n".as_bytes()).as_deref(),
            Some("IT-0002")
        );
        assert_eq!(
            first_id("IT-0004\r\n".as_bytes()).as_deref(),
            Some("IT-0004")
        );
    }

    #[test]
    fn nothing_arriving_is_no_id() {
        assert_eq!(first_id("".as_bytes()), None);
        assert_eq!(first_id("\n \n".as_bytes()), None);
    }
}
