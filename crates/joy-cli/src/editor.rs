// Copyright (c) 2026 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! Spawn the user's text editor on a tempfile and return what they
//! wrote. Used when a Joy command needs free-form input (`joy comment`
//! with no TEXT, a text option written without its value such as
//! `joy edit --description`, see [`text_option`]). See JOY-00A5.
//!
//! Editor resolution order:
//! 1. `editor_flag` argument (passed via --editor on the command line)
//! 2. `editor` in the member's own joy config (local or global). The
//!    committed `.joy/config.defaults.yaml` is repository content and
//!    never names a command to run.
//! 3. `$VISUAL`
//! 4. `$EDITOR`
//! 5. on Windows `edit`, Microsoft's terminal editor, where it is installed
//!
//! Returns `Ok(Some(text))` on success, `Ok(None)` when the user
//! saved an empty file (interpreted as "abort", same convention as
//! git commit -e).

use anyhow::{anyhow, Result};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitStatus;

pub fn edit_text(
    editor_flag: Option<&str>,
    initial: &str,
    file_suffix: &str,
) -> Result<Option<String>> {
    let editor = resolve_editor(editor_flag)?;

    let path = scratch_path(file_suffix);
    joy_core::util::private_file::write_private(&path, initial.as_bytes())?;

    let result = open(&editor, &path).and_then(|()| Ok(fs::read_to_string(&path)?));
    let _ = fs::remove_file(&path);
    // an editor on Windows ends its lines with \r\n; the text is joy's
    let content = result?.replace("\r\n", "\n");
    let trimmed = content.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    Ok(Some(trimmed.to_string()))
}

/// A text option of a command (JOY-031B-7C): `--description "text"`
/// gives the text, `--description` alone opens the editor on `current`
/// and gives what the person saved.
///
/// `None` is "leave it as it is": the option was not written, or the
/// person saved nothing. Without a terminal (CI, an AI member, a pipe)
/// and with `--json` no editor can be answered, and the missing value is
/// the error it always was, in clap's words. `option` is the option's
/// long name.
pub fn text_option(
    given: Option<Option<String>>,
    current: &str,
    option: &str,
) -> Result<Option<String>> {
    let text = match given {
        None => return Ok(None),
        Some(Some(text)) => return Ok(Some(text)),
        Some(None) if !crate::prompt::is_interactive() || crate::output::is_json() => {
            clap::Error::raw(
                clap::error::ErrorKind::InvalidValue,
                format!(
                    "a value is required for '--{option} <{}>' but none was supplied\n\n\
                     For more information, try '--help'.\n",
                    option.to_uppercase()
                ),
            )
            .exit()
        }
        Some(None) => edit_text(None, current, &format!("{option}.md"))?,
    };
    if text.is_none() {
        eprintln!("Empty {option}, nothing changed.");
    }
    Ok(text)
}

/// Open `path` in `editor` and wait until the person is done. An editor
/// that does not start, or ends with an error, is an error.
pub fn open(editor: &str, path: &Path) -> Result<()> {
    let status =
        run(editor, path).map_err(|e| anyhow!("failed to launch editor '{editor}': {e}"))?;
    if !status.success() {
        anyhow::bail!("editor '{editor}' exited with status {status}");
    }
    Ok(())
}

/// Through `sh -c`, so the editor can be a shell command with flags or
/// pipes ("code -w", "vim -O"). The path arrives as `$1`.
#[cfg(not(windows))]
fn run(editor: &str, path: &Path) -> std::io::Result<ExitStatus> {
    joy_process::command("sh")
        .arg("-c")
        .arg(format!("{editor} \"$@\""))
        .arg("sh")
        .arg(path)
        .status()
}

/// Windows has no `sh` of its own (JOY-0315-CE), so joy starts the
/// program itself, with its flags. It is looked up as Windows does it:
/// `code` is a `code.cmd`.
#[cfg(windows)]
fn run(editor: &str, path: &Path) -> std::io::Result<ExitStatus> {
    let argv = split_command(editor, |whole| joy_process::resolve(whole).is_some());
    let program = argv
        .first()
        .and_then(joy_process::resolve)
        .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::NotFound, "program not found"))?;
    joy_process::command(program)
        .args(&argv[1..])
        .arg(path)
        .status()
}

/// The words of an editor command. Quotes, double or single, hold a word
/// with spaces together; a backslash is a backslash, as in a Windows path.
/// A command that is a program as it stands (a path with spaces, written
/// without quotes) is one word.
#[cfg(any(windows, test))]
fn split_command(editor: &str, is_program: impl Fn(&str) -> bool) -> Vec<String> {
    let editor = editor.trim();
    if is_program(editor) {
        return vec![editor.to_string()];
    }
    let mut words = Vec::new();
    let mut word: Option<String> = None;
    let mut quote: Option<char> = None;
    for c in editor.chars() {
        match quote {
            Some(q) if c == q => quote = None,
            Some(_) => word.get_or_insert_default().push(c),
            None if c == '"' || c == '\'' => {
                quote = Some(c);
                word.get_or_insert_default();
            }
            None if c.is_whitespace() => words.extend(word.take()),
            None => word.get_or_insert_default().push(c),
        }
    }
    words.extend(word);
    words
}

/// The editor to use, by the order above.
pub fn resolve_editor(editor_flag: Option<&str>) -> Result<String> {
    if let Some(e) = editor_flag {
        return Ok(e.to_string());
    }
    if let Some(e) = personal_editor(&joy_core::store::load_personal_config_value()) {
        return Ok(e);
    }
    if let Ok(e) = std::env::var("VISUAL") {
        if !e.trim().is_empty() {
            return Ok(e);
        }
    }
    if let Ok(e) = std::env::var("EDITOR") {
        if !e.trim().is_empty() {
            return Ok(e);
        }
    }
    if cfg!(windows) {
        if joy_process::resolve("edit").is_some() {
            return Ok("edit".to_string());
        }
        return Err(anyhow!(
            "no editor found. Install Microsoft's terminal editor \
             (`winget install Microsoft.Edit`), or name yours with \
             `joy config set editor <cmd>`."
        ));
    }
    Err(anyhow!(
        "no editor configured. Set one of: --editor <cmd>, \
         `joy config set editor <cmd>`, $VISUAL, or $EDITOR."
    ))
}

fn scratch_path(suffix: &str) -> PathBuf {
    std::env::temp_dir().join(format!("joy-edit-{}-{suffix}", std::process::id()))
}

/// The editor the member set themselves, if any.
fn personal_editor(personal: &serde_json::Value) -> Option<String> {
    personal
        .get("editor")
        .and_then(|e| e.as_str())
        .filter(|e| !e.trim().is_empty())
        .map(str::to_string)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_command_splits_into_program_and_flags() {
        let split = |s: &str| split_command(s, |_| false);
        assert_eq!(split("edit"), ["edit"]);
        assert_eq!(split("  code   -w "), ["code", "-w"]);
        assert_eq!(
            split(r#""C:\Program Files\Editor\ed.exe" -w --title "a b""#),
            [r"C:\Program Files\Editor\ed.exe", "-w", "--title", "a b"]
        );
        assert_eq!(
            split(r#"sh -c 'echo x >> "$1"' --"#),
            ["sh", "-c", r#"echo x >> "$1""#, "--"]
        );
        assert_eq!(split(r#"ed """#), ["ed", ""]);
        assert!(split("  ").is_empty());
    }

    #[test]
    fn a_path_with_spaces_needs_no_quotes_when_it_is_a_program() {
        let path = r"C:\Program Files\Notepad++\notepad++.exe";
        assert_eq!(split_command(path, |whole| whole == path), [path]);
    }

    #[test]
    fn the_editor_comes_from_the_members_own_config_only() {
        let own = serde_json::json!({ "editor": "vim" });
        assert_eq!(personal_editor(&own), Some("vim".into()));
        assert_eq!(
            personal_editor(&serde_json::json!({ "editor": "  " })),
            None
        );
        assert_eq!(personal_editor(&serde_json::json!({})), None);
    }
}
