// Copyright (c) 2026 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! The item reference rule, once, for both readers. libgit2 runs no hooks, so
//! every commit joy writes passes `joy_core::commit_msg::validate` instead of
//! `.joy/hooks/commit-msg`; the hook stays for the person's own `git commit`.
//! This test holds both against one corpus: hook exit code and validator answer
//! agree. The hook is bash; where there is no shell (Windows without Git for
//! Windows' sh) that half is skipped.

use std::path::Path;

const ACRONYM: &str = "JOY";

/// The corpus: every branch of the hook.
const CASES: &[&str] = &[
    "feat: [JOY-0005-EE] do it",
    "feat: JOY-0005 do it",
    "joy: add a task\n\nrefs JOY-00ab",
    "chore: bump the app [no-item]",
    "chore: bump the app\n\nnothing here is an item [no-item]\n",
    "feat: JOY-12 do it",
    "feat: [ANO-0005-EE] do it",
    "joy: auth passphrase",
    "fix: JOYFUL-0001 is not an id",
    "feat: JOY-12g4 do it",
];

fn shell() -> Option<&'static str> {
    ["/bin/bash", "/usr/bin/bash", "bash"]
        .into_iter()
        .find(|candidate| {
            joy_test_env::command(candidate)
                .arg("-c")
                .arg("exit 0")
                .status()
                .map(|s| s.success())
                .unwrap_or(false)
        })
}

/// Run the shipped hook over `message` in a directory that looks like a
/// Joy project, and answer whether it accepted.
fn hook_accepts(shell: &str, dir: &Path, message: &str) -> bool {
    let msg_file = dir.join("COMMIT_EDITMSG");
    std::fs::write(&msg_file, message).unwrap();
    let hook = dir.join("commit-msg");
    joy_test_env::command(shell)
        .arg(&hook)
        .arg(&msg_file)
        .current_dir(dir)
        .output()
        .expect("the hook runs")
        .status
        .success()
}

#[test]
fn the_hook_and_the_validator_answer_the_same_corpus() {
    let Some(shell) = shell() else {
        eprintln!("no bash on this machine: only the in-process rule is checked here");
        for message in CASES {
            // The validator still has to be total: no case may panic.
            let _ = joy_core::commit_msg::validate(message, ACRONYM);
        }
        return;
    };

    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    std::fs::write(
        root.join("commit-msg"),
        include_str!("../../data/hooks/commit-msg"),
    )
    .unwrap();
    // The chain tail rides with the hook, so the test exercises the code path
    // that ships.
    let chainer = root.join("joy-chain");
    std::fs::write(&chainer, include_str!("../../data/hooks/joy-chain")).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&chainer, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    std::fs::create_dir_all(root.join(".joy")).unwrap();
    std::fs::write(
        root.join(".joy/project.yaml"),
        format!("name: Corpus\nacronym: {ACRONYM}\n"),
    )
    .unwrap();

    for message in CASES {
        let hook = hook_accepts(shell, root, message);
        let validator = joy_core::commit_msg::validate(message, ACRONYM).is_ok();
        assert_eq!(
            hook, validator,
            "the hook and the in-process rule disagree about {message:?}: \
             hook accepted = {hook}, validator accepted = {validator}"
        );
    }
}

/// The hook reads the acronym out of `.joy/project.yaml` and the validator is
/// given it; an empty one is "no rule" on both sides.
#[test]
fn a_project_without_an_acronym_has_no_rule() {
    for message in CASES {
        assert!(
            joy_core::commit_msg::validate(message, "").is_ok(),
            "{message:?} must pass where there is no acronym"
        );
        assert!(joy_core::commit_msg::validate(message, "   ").is_ok());
    }
}

/// The one refusing call site is `joy release record`
/// (joy-cli/src/commands/release.rs:305); its message `bump to <version>
/// [no-item]` carries the bypass, so no CLI run shows a refusal. This case
/// shows the guard would fire without the bypass. With git, the installed hook
/// refuses the person's own `git commit`
/// (tests/end-to-end/rust/joy/hooks_chain.rs).
#[test]
fn the_one_refusing_call_site_would_refuse_a_message_without_the_bypass() {
    let version = "v1.2.3";

    // The message `joy release record` really validates.
    assert!(
        joy_core::commit_msg::validate(&format!("bump to {version} [no-item]"), ACRONYM).is_ok(),
        "the release commit passes, because its message carries the bypass"
    );

    let refused = joy_core::commit_msg::validate(&format!("bump to {version}"), ACRONYM)
        .expect_err("a message with no item reference and no bypass is refused");
    let diagnostic = refused.to_string();
    assert!(
        diagnostic.contains("commit message must reference a Joy item"),
        "{diagnostic}"
    );
    assert!(
        diagnostic.contains(&format!("no {ACRONYM}-XXXX item ID found")),
        "{diagnostic}"
    );
    // The full diagnostic, not the one line of the warning half: a person who
    // ran the command can act on it.
    assert!(
        diagnostic.contains("= help: add an item ID"),
        "{diagnostic}"
    );
    assert!(
        diagnostic.contains("= note: use [no-item] tag"),
        "{diagnostic}"
    );
}
