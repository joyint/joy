// Copyright (c) 2026 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! The identity call sites of the CLI.
//!
//! Every command that needs to know who is acting asks
//! `joy_core::identity::resolve_identity`, through
//! `identity::acting_member_key` where the actor is whoever acts and
//! `identity::acting_human_key` where a passphrase is needed and the answer
//! must be a person. Both read in order: the delegation session, the person
//! signed in at this terminal, git config (repository file before the global
//! one), the forge account for the remote's host, and nothing else. A name
//! given to the call (the global `--user`) comes before all of them and is
//! never remembered. `identity::acting_member` reads the same sources in the
//! same order. A session is the member's own signature, bound to the terminal
//! and gone after 24 hours, a `deauth`, or the next `joy auth` of somebody
//! else.
//!
//! These tests drive the real binary: the question is what a command does on a
//! machine.

use std::path::PathBuf;
use std::process::Output;

/// A machine: a checkout, a home with its own state and config
/// directories, and no git identity from anywhere else.
struct Machine {
    _dir: tempfile::TempDir,
    root: PathBuf,
    home: PathBuf,
}

impl Machine {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("project");
        let home = dir.path().join("home");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::create_dir_all(&home).unwrap();
        Machine {
            _dir: dir,
            root,
            home,
        }
    }

    /// Run `joy` with no git identity in the environment: git's system config
    /// is switched off, HOME and the XDG directories are the machine's own, and
    /// the addresses git falls back to are removed.
    fn joy(&self, args: &[&str]) -> Output {
        self.joy_with_session(args, None)
    }

    /// Run `joy` with `JOY_PASSPHRASE` set, as a script or the desktop's
    /// sidecar does. The member resolver uses it to open an anonymous project's
    /// member map without a session, and asks who acts here to know whose seed
    /// to derive.
    fn joy_with_a_passphrase_in_the_environment(&self, args: &[&str]) -> Output {
        let mut command = self.base_command(args);
        command.env("JOY_PASSPHRASE", PASSPHRASE);
        command.output().expect("joy runs")
    }

    fn joy_with_session(&self, args: &[&str], session: Option<&str>) -> Output {
        let mut command = self.base_command(args);
        if let Some(value) = session {
            command.env("JOY_SESSION", value);
        }
        command.output().expect("joy runs")
    }

    fn base_command(&self, args: &[&str]) -> std::process::Command {
        let mut command = joy_test_env::command(crate::product::bin("joy"));
        command
            .args(args)
            .current_dir(&self.root)
            // `USERPROFILE`, `HOMEDRIVE` and `HOMEPATH` move with `HOME`: on
            // Windows libgit2 reads the global config from every one that
            // exists (`git_win32__find_global_dirs`).
            .env("HOME", &self.home)
            .env("USERPROFILE", &self.home)
            .env("HOMEDRIVE", "")
            .env("HOMEPATH", "")
            .env("XDG_STATE_HOME", self.home.join(".state"))
            .env("XDG_CONFIG_HOME", self.home.join(".config"))
            .env("GIT_CONFIG_NOSYSTEM", "1");
        command
    }

    /// Write a global `user.email`, the way `git config --global` would.
    fn git_config_says(&self, email: &str) {
        std::fs::write(
            self.home.join(".gitconfig"),
            format!("[user]\n\temail = {email}\n\tname = Somebody\n"),
        )
        .unwrap();
    }

    fn forget_the_git_config(&self) {
        std::fs::remove_file(self.home.join(".gitconfig")).unwrap();
    }

    /// Model another machine, or a fresh clone: the project file travels,
    /// this device's own state (sessions) does not.
    fn forget_the_device_state(&self) {
        let state = self.home.join(".state");
        if state.exists() {
            std::fs::remove_dir_all(&state).unwrap();
        }
    }

    /// Invite `email` and redeem the invitation as them, the real two-sided
    /// flow, ending with `email` enrolled and holding [`SECOND_PASSPHRASE`].
    /// Returns the redemption's output. The caller must have set git config to
    /// the FOUNDER's address first, so the invite (a founder-only write)
    /// resolves somebody; once `email` redeems, the config is rewritten to name
    /// THEM.
    fn a_second_enrolled_member(&self, email: &str) -> Output {
        let invited = self.joy(&[
            "project",
            "member",
            "add",
            email,
            "--capabilities",
            "all",
            "--passphrase",
            PASSPHRASE,
        ]);
        assert!(invited.status.success(), "{}", text(&invited));
        let otp = text(&invited)
            .split_whitespace()
            .find(|word| is_a_one_time_password(word))
            .expect("the invitation prints a one-time password")
            .to_string();
        let redeemed = self.joy(&[
            "auth",
            "--otp",
            &otp,
            "--user",
            email,
            "--passphrase",
            SECOND_PASSPHRASE,
        ]);
        self.git_config_says(email);
        redeemed
    }

    /// Register an AI member with full rights, issue a delegation token
    /// for it and redeem it. Returns the `JOY_SESSION` value.
    fn a_delegation_session(&self, ai: &str) -> String {
        let add = self.joy(&[
            "project",
            "member",
            "add",
            ai,
            "--capabilities",
            "conceive",
            "plan",
            "design",
            "implement",
            "test",
            "review",
            "document",
            "create",
            "assign",
            "jobs",
            "delete",
            "--passphrase",
            PASSPHRASE,
        ]);
        assert!(add.status.success(), "{}", text(&add));

        let issued = self.joy(&[
            "auth",
            "token",
            "add",
            ai,
            "--passphrase",
            PASSPHRASE,
            "--json",
        ]);
        assert!(issued.status.success(), "{}", text(&issued));
        let token = json_string(&text(&issued), "token");

        let redeemed = self.joy(&["auth", "--token", &token, "--json"]);
        assert!(redeemed.status.success(), "{}", text(&redeemed));
        json_string(&text(&redeemed), "session_env")
    }
}

fn text(output: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}

const PASSPHRASE: &str = "correct horse battery staple";
const SECOND_PASSPHRASE: &str = "second pass phrase entirely";
/// The address the founder is named by. In an anonymous project it is
/// the last place it is ever written: from `init` on, the member map
/// knows the founder by an opaque id alone.
const FOUNDER: &str = "a@b.c";

/// Found the project and enrol the founder. Both steps name the founder with
/// `--user`: a bare `joy auth init` right after founding on a machine with no
/// git config cannot resolve who initialises. The enrolment leaves the
/// founder's SESSION, which names them for later commands in this terminal; a
/// caller that wants the "nobody answers" case removes the device state and git
/// config AFTER this helper.
fn found_and_enrol(machine: &Machine) {
    let init = machine.joy(&[
        "init",
        "--name",
        "Ledger",
        "--acronym",
        "LG",
        "--user",
        "a@b.c",
    ]);
    assert!(init.status.success(), "{}", text(&init));
    let auth = machine.joy(&[
        "auth",
        "init",
        "--user",
        "a@b.c",
        "--passphrase",
        PASSPHRASE,
    ]);
    assert!(auth.status.success(), "{}", text(&auth));
}

/// Found the project in anonymous mode. The founder identity is established by
/// `init` itself, because the very first committed project.yaml has to be keyed
/// by the opaque id already; there is no separate `auth init` step afterwards.
fn found_anonymously(machine: &Machine) {
    let init = machine.joy(&[
        "init",
        "--name",
        "Ledger",
        "--acronym",
        "LG",
        "--user",
        FOUNDER,
        "--anonymous",
        "--passphrase",
        PASSPHRASE,
    ]);
    assert!(init.status.success(), "{}", text(&init));
}

/// The `created_by` of the one item in the project, raw as it is stored.
fn the_actor_of_the_only_item(machine: &Machine) -> String {
    let items = machine.root.join(".joy").join("items");
    let mut files: Vec<_> = std::fs::read_dir(&items)
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    assert_eq!(files.len(), 1, "one item: {files:?}");
    let text = std::fs::read_to_string(files.pop().unwrap()).unwrap();
    text.lines()
        .find_map(|line| line.strip_prefix("created_by: "))
        .expect("the item says who created it")
        .to_string()
}

/// Whether the address appears in ANY file under `.joy/`, read as bytes
/// so the encrypted members file is searched like the rest.
fn joy_dir_mentions(machine: &Machine, needle: &str) -> bool {
    fn walk(dir: &std::path::Path, needle: &[u8], found: &mut bool) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                walk(&path, needle, found);
            } else if std::fs::read(&path)
                .unwrap()
                .windows(needle.len())
                .any(|w| w == needle)
            {
                *found = true;
            }
        }
    }
    let mut found = false;
    walk(&machine.root.join(".joy"), needle.as_bytes(), &mut found);
    found
}

/// One command of the script, with what it printed. `label` names the
/// command so a failed comparison says which one disagreed.
struct Step {
    label: &'static str,
    ok: bool,
    text: String,
}

/// Assert that every step of a script run with no git config and no forge
/// account failed to resolve an identity, "auth again" (bare `joy auth
/// <passphrase>`) included: `identity::acting_member` reads the same three
/// sources.
fn assert_every_step_needed_an_identity(steps: &[Step]) {
    for step in steps {
        assert!(
            !step.ok,
            "`joy {}` succeeded with no git config and no forge account: {}",
            step.label, step.text
        );
    }
}

/// Every group of identity call sites the rule lists, in one run: auth,
/// crypt, board (the item write), project and the event log behind them.
/// The passphrase commands come last because they end the session.
fn identity_script(machine: &Machine) -> Vec<Step> {
    let commands: Vec<(&'static str, Vec<&str>)> = vec![
        ("auth status", vec!["auth", "status"]),
        ("add an item", vec!["add", "task", "First thing"]),
        (
            "crypt add",
            vec!["crypt", "add", "LG-0001", "--passphrase", PASSPHRASE],
        ),
        ("crypt status", vec!["crypt", "status"]),
        // The AI setup path: it attests the tool member it registers
        // with the acting human's key, and it bootstraps that human's
        // authentication when there is none.
        (
            "ai init",
            vec!["ai", "init", "--tool", "claude", "--passphrase", PASSPHRASE],
        ),
        (
            "chat new",
            vec![
                "chat",
                "new",
                "Lounge",
                "--team",
                "--passphrase",
                PASSPHRASE,
            ],
        ),
        (
            "chat send",
            vec![
                "chat",
                "send",
                "Lounge",
                "hello there",
                "--passphrase",
                PASSPHRASE,
            ],
        ),
        (
            "chat show",
            vec!["chat", "show", "Lounge", "--passphrase", PASSPHRASE],
        ),
        (
            "member add",
            vec![
                "project",
                "member",
                "add",
                "b@c.d",
                "--passphrase",
                PASSPHRASE,
            ],
        ),
        (
            "member edit",
            vec![
                "project",
                "member",
                "edit",
                "b@c.d",
                "--capabilities",
                "test",
                "--passphrase",
                PASSPHRASE,
            ],
        ),
        (
            "member rm",
            vec![
                "project",
                "member",
                "rm",
                "b@c.d",
                "--passphrase",
                PASSPHRASE,
            ],
        ),
        (
            "auth passphrase",
            vec![
                "auth",
                "passphrase",
                "--passphrase",
                PASSPHRASE,
                "--new-passphrase",
                SECOND_PASSPHRASE,
            ],
        ),
        ("deauth", vec!["deauth"]),
        (
            "auth again",
            vec!["auth", "--passphrase", SECOND_PASSPHRASE],
        ),
        (
            "auth recover",
            vec![
                "auth",
                "recover",
                "--regenerate-key",
                "--passphrase",
                SECOND_PASSPHRASE,
            ],
        ),
    ];
    commands
        .into_iter()
        .map(|(label, args)| {
            let output = machine.joy(&args);
            Step {
                label,
                ok: output.status.success(),
                text: redact(&text(&output)),
            }
        })
        .collect()
}

/// The identity call sites the script above cannot host, because each takes
/// something away: a zone grant, a zone, a member's authentication. They run in
/// one order that leaves each reachable, ending with the acting member's own
/// reset: `joy auth reset`, `joy auth delegation rotate`, `joy crypt grant`,
/// `joy crypt revoke`, `joy crypt zone rm`. `joy auth reset` finds the acting
/// member through `acting_human_key`, which works where the member map is not
/// keyed by an address.
fn taking_something_away_script(machine: &Machine) -> Vec<Step> {
    let commands: Vec<(&'static str, Vec<&str>)> = vec![
        ("add an item", vec!["add", "task", "First thing"]),
        (
            "crypt add",
            vec!["crypt", "add", "LG-0001", "--passphrase", PASSPHRASE],
        ),
        (
            "crypt grant",
            vec!["crypt", "grant", "a@b.c", "--passphrase", PASSPHRASE],
        ),
        (
            "member add",
            vec![
                "project",
                "member",
                "add",
                "b@c.d",
                "--passphrase",
                PASSPHRASE,
            ],
        ),
        // A member with no access: the early return, which still had to
        // know who was asking.
        ("crypt revoke a stranger", vec!["crypt", "revoke", "b@c.d"]),
        // Resetting somebody ELSE needs the manage capability, and the
        // acting member has to be found for it to be checked at all.
        (
            "auth reset another member",
            vec!["auth", "reset", "b@c.d", "--passphrase", PASSPHRASE],
        ),
        (
            "ai member add",
            vec![
                "project",
                "member",
                "add",
                "claude",
                "--capabilities",
                "conceive",
                "plan",
                "design",
                "implement",
                "test",
                "review",
                "document",
                "create",
                "assign",
                "jobs",
                "delete",
                "--passphrase",
                PASSPHRASE,
            ],
        ),
        (
            "token add",
            vec!["auth", "token", "add", "claude", "--passphrase", PASSPHRASE],
        ),
        (
            "delegation rotate",
            vec![
                "auth",
                "delegation",
                "rotate",
                "claude",
                "--passphrase",
                PASSPHRASE,
            ],
        ),
        (
            "crypt rm",
            vec!["crypt", "rm", "LG-0001", "--passphrase", PASSPHRASE],
        ),
        ("crypt revoke myself", vec!["crypt", "revoke", "a@b.c"]),
        ("crypt zone rm", vec!["crypt", "zone", "rm", "default"]),
        (
            "auth reset myself",
            vec!["auth", "reset", "--passphrase", PASSPHRASE],
        ),
    ];
    commands
        .into_iter()
        .map(|(label, args)| {
            let output = machine.joy(&args);
            Step {
                label,
                ok: output.status.success(),
                text: redact(&text(&output)),
            }
        })
        .collect()
}

/// The privacy migration and the erasure behind it (`joy project set privacy`,
/// `joy project member erase`): the migration rekeys every human member, so the
/// address a machine was founded with stops being a member key halfway through.
/// `member_key_for_email` resolves a CLEARTEXT address against an anonymous
/// project's `email_tag` verifier, so git config still names the founder after
/// the rekey.
fn privacy_migration_script(machine: &Machine) -> Vec<Step> {
    // The third field says whether this step carries `JOY_PASSPHRASE`:
    // the member resolver's own door into an anonymous member map, which
    // also has to know who acts here.
    let commands: Vec<(&'static str, Vec<&str>, bool)> = vec![
        (
            "set privacy anonymous",
            vec![
                "project",
                "set",
                "privacy",
                "anonymous",
                "--passphrase",
                PASSPHRASE,
            ],
            false,
        ),
        // The rekey invalidated the session, because it was bound to the old
        // member key. Authenticating again needs no `--user`: the same git
        // config that named the founder before the rekey still does after it.
        (
            "auth again",
            vec!["auth", "--passphrase", PASSPHRASE],
            false,
        ),
        ("auth status", vec!["auth", "status"], false),
        // The member resolver, through its passphrase door: an opaque id
        // is shown as the person's address again, and the seed it
        // derives to open the map is the acting member's.
        (
            "member show",
            vec!["project", "member", "show", "a@b.c"],
            true,
        ),
        (
            "member erase",
            vec![
                "project",
                "member",
                "erase",
                "a@b.c",
                "--passphrase",
                PASSPHRASE,
            ],
            false,
        ),
        (
            "set privacy open",
            vec![
                "project",
                "set",
                "privacy",
                "open",
                "--passphrase",
                PASSPHRASE,
            ],
            false,
        ),
    ];
    commands
        .into_iter()
        .map(|(label, args, with_passphrase_env)| {
            let output = match with_passphrase_env {
                true => machine.joy_with_a_passphrase_in_the_environment(&args),
                false => machine.joy(&args),
            };
            Step {
                label,
                ok: output.status.success(),
                text: redact(&text(&output)),
            }
        })
        .collect()
}

/// Take out what differs between two equal runs by nature: a session countdown,
/// the one-time password, the recovery key, a delegation token, the clock in
/// front of a chat line and the milliseconds a chat write took. Each is
/// replaced BY VALUE, never by dropping its line, so a changed identity on a
/// line that carries "Expires:" is still compared.
fn redact(output: &str) -> String {
    output
        .lines()
        .map(redact_line)
        .collect::<Vec<_>>()
        .join("\n")
}

fn redact_line(line: &str) -> String {
    let line = without_a_timestamp(line);
    // `Expires:   23h 59m`: the label stays, the countdown goes.
    if let Some((head, _)) = line.split_once("Expires:") {
        return format!("{head}Expires: <countdown>");
    }
    // `message sent (10 ms)`: how long a chat write took.
    if let Some((head, _)) = line.split_once(" (") {
        if head.trim_start().starts_with("message sent") {
            return format!("{head} (<duration>)");
        }
    }
    // Word by word for the rest, so the spacing and every other word of the
    // line are preserved exactly.
    line.split(' ')
        .map(redact_word)
        .collect::<Vec<_>>()
        .join(" ")
}

/// One word, with whatever punctuation joy printed around it kept in
/// place: a recovery key, a delegation token and a one-time password are
/// fresh on every run and nothing else about them is asserted here.
fn redact_word(word: &str) -> String {
    let bare = word.trim_matches(|c: char| !c.is_ascii_alphanumeric() && c != '_' && c != '-');
    if bare.is_empty() {
        return word.to_string();
    }
    for (prefix, token) in [("joy_r_", "<recovery-key>"), ("joy_t_", "<token>")] {
        if bare.starts_with(prefix) {
            // The whole word, quotes and base64 padding included: the padding
            // is part of the value and its length is not compared.
            return token.to_string();
        }
    }
    if is_a_one_time_password(bare) {
        return word.replace(bare, "<otp>");
    }
    // An opaque member id is derived from the member's verify_key, so two
    // machines that enrolled the same person hold different ones. The id is
    // replaced; an address printed beside it is not.
    match joy_core::member_id::is_opaque_member_id(bare) {
        true => word.replace(bare, "<member-id>"),
        false => word.to_string(),
    }
}

/// A one-time password as `joy project member add` prints it: three groups of
/// four upper-case letters and digits, joined by dashes. No member key has that
/// shape (an address carries an `@`, an opaque id is `m-` and one hex group).
fn is_a_one_time_password(word: &str) -> bool {
    let groups: Vec<&str> = word.split('-').collect();
    groups.len() == 3
        && groups.iter().all(|group| {
            group.len() == 4
                && group
                    .chars()
                    .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit())
        })
}

/// A chat message prints as `<date> <time>  <member>  <text>`. Replace the
/// clock in front of it, keeping the rest. The shape is checked at all sixteen
/// characters, so a line that merely begins with "20" keeps its text.
fn without_a_timestamp(line: &str) -> String {
    let bytes = line.as_bytes();
    if bytes.len() < 16 {
        return line.to_string();
    }
    let digits = [0, 1, 2, 3, 5, 6, 8, 9, 11, 12, 14, 15];
    let punctuation = [(4, b'-'), (7, b'-'), (10, b' '), (13, b':')];
    let stamped = digits.iter().all(|&at| bytes[at].is_ascii_digit())
        && punctuation.iter().all(|&(at, c)| bytes[at] == c);
    match stamped {
        true => format!("<time>{}", &line[16..]),
        false => line.to_string(),
    }
}

/// No git config and no forge account, the founder enrolled by name: their
/// session answers every identity call site in this terminal until the `auth
/// passphrase` that ends it (a passphrase change signs the member out). The
/// steps after it, `deauth`, bare `joy auth` and `joy auth recover`, have
/// nothing left to read and say so.
#[test]
fn the_session_answers_every_identity_call_site_until_it_ends() {
    let machine = Machine::new();
    found_and_enrol(&machine);

    for step in identity_script(&machine) {
        match step.label {
            "deauth" | "auth again" | "auth recover" => {
                assert!(
                    !step.ok && step.text.contains("not signed in"),
                    "`joy {}` after the session ended, with no git config: {}",
                    step.label,
                    step.text
                );
            }
            _ => assert!(
                step.ok,
                "`joy {}` failed with a session and no git config: {}",
                step.label, step.text
            ),
        }
    }
}

/// A machine with no session, no git config and no forge account does not know
/// who is acting, exactly as if nobody had ever authenticated here. Reading
/// needs no member.
#[test]
fn every_identity_command_needs_a_session_a_git_config_or_a_forge_account() {
    let machine = Machine::new();
    found_and_enrol(&machine);
    // Another machine, or a fresh clone: the session stays behind.
    machine.forget_the_device_state();

    assert_every_step_needed_an_identity(&identity_script(&machine));

    let ls = machine.joy(&["ls"]);
    assert!(
        ls.status.success(),
        "reading needs no member: {}",
        text(&ls)
    );
}

/// With `user.email` set the binary knows the member; without it and without a
/// forge account it does not. Two identical machines run the same script: one
/// keeps the git config, the other loses it once the member is known, together
/// with the session the enrolment left.
#[test]
fn keeping_user_email_answers_who_acts_removing_it_does_not() {
    let with_config = Machine::new();
    with_config.git_config_says("a@b.c");
    found_and_enrol(&with_config);

    let without_config = Machine::new();
    without_config.git_config_says("a@b.c");
    found_and_enrol(&without_config);
    without_config.forget_the_git_config();
    without_config.forget_the_device_state();

    for step in identity_script(&with_config) {
        assert!(
            step.ok,
            "`joy {}` failed with a git config in place: {}",
            step.label, step.text
        );
    }
    assert_every_step_needed_an_identity(&identity_script(&without_config));
}

/// The verbs that take something away need a session, a git config or a forge
/// account like every other write. One comparison for both machines, since the
/// script can run once per machine: each command removes what the next would
/// need.
#[test]
fn the_verbs_that_take_something_away_need_git_config_too() {
    let with_config = Machine::new();
    with_config.git_config_says("a@b.c");
    found_and_enrol(&with_config);

    let without_config = Machine::new();
    without_config.git_config_says("a@b.c");
    found_and_enrol(&without_config);
    without_config.forget_the_git_config();
    without_config.forget_the_device_state();

    for step in taking_something_away_script(&with_config) {
        assert!(
            step.ok,
            "`joy {}` failed with a git config in place: {}",
            step.label, step.text
        );
    }
    for step in taking_something_away_script(&without_config) {
        assert!(
            !step.ok,
            "`joy {}` succeeded with no git config and no forge account: {}",
            step.label, step.text
        );
    }
}

/// The privacy migration with git config works straight through the rekey
/// (`member_key_for_email` resolves a cleartext address against an anonymous
/// project's `email_tag` verifier); without git config and a forge account it
/// cannot start. Only its first step is checked without git config: once
/// refused, the project stays in open mode.
#[test]
fn the_privacy_migration_needs_git_config_too() {
    let with_config = Machine::new();
    with_config.git_config_says("a@b.c");
    found_and_enrol(&with_config);

    let without_config = Machine::new();
    without_config.git_config_says("a@b.c");
    found_and_enrol(&without_config);
    without_config.forget_the_git_config();
    without_config.forget_the_device_state();

    for step in privacy_migration_script(&with_config) {
        assert!(
            step.ok,
            "`joy {}` failed with a git config in place: {}",
            step.label, step.text
        );
    }

    let anonymous = without_config.joy(&[
        "project",
        "set",
        "privacy",
        "anonymous",
        "--passphrase",
        PASSPHRASE,
    ]);
    assert!(
        !anonymous.status.success(),
        "succeeded with no git config and no forge account: {}",
        text(&anonymous)
    );
    assert!(
        text(&anonymous).contains("not signed in"),
        "{}",
        text(&anonymous)
    );
}

/// A fresh clone or a second machine WITH a git config that names a registered
/// member of this very project: git config alone decides who acts, and `joy
/// auth status` names it as the source.
#[test]
fn a_git_config_alone_decides_who_acts() {
    let machine = Machine::new();
    machine.git_config_says("a@b.c");
    found_and_enrol(&machine);
    // The project file travels to the new machine; this device's own
    // session state does not. The git config stays, and it names the
    // founder.
    machine.forget_the_device_state();

    // `joy auth status` names the founder and the source of the answer before
    // anybody has authenticated on this machine. It exits non-zero whenever
    // there is no ACTIVE session, so this checks the words it prints, not its
    // exit code.
    let status = machine.joy(&["auth", "status"]);
    assert!(
        text(&status).contains("a@b.c"),
        "the founder is named: {}",
        text(&status)
    );
    assert!(
        text(&status).contains("Source:     git config user.email"),
        "the source of the answer is named: {}",
        text(&status)
    );

    let ls = machine.joy(&["ls"]);
    assert!(ls.status.success(), "{}", text(&ls));

    let add = machine.joy(&["add", "task", "First thing"]);
    assert!(add.status.success(), "{}", text(&add));

    // Authenticating once creates a real session and `joy auth status` answers
    // with it: the session stands in front of git config in the order, so it is
    // the source named.
    let auth = machine.joy(&["auth", "--passphrase", PASSPHRASE]);
    assert!(auth.status.success(), "{}", text(&auth));
    let status = machine.joy(&["auth", "status"]);
    assert!(status.status.success(), "{}", text(&status));
    assert!(text(&status).contains("a@b.c"), "{}", text(&status));
    assert!(
        text(&status).contains("Source:     your session in this terminal"),
        "{}",
        text(&status)
    );
}

/// A delegation session answers WHO acts, not what they may do: the guard
/// decides rights, and the crypt verbs that change who can read a zone ask it.
/// With git config naming the founder, an AI session with no manage capability
/// and one with every capability are both refused, and no passphrase is asked.
#[test]
fn a_delegation_session_cannot_change_who_reads_a_zone() {
    let machine = Machine::new();
    found_and_enrol(&machine);
    machine.git_config_says("a@b.c");
    let item = machine.joy(&["add", "task", "First thing"]);
    assert!(item.status.success(), "{}", text(&item));
    let encrypted = machine.joy(&["crypt", "add", "LG-0001", "--passphrase", PASSPHRASE]);
    assert!(encrypted.status.success(), "{}", text(&encrypted));
    let session = machine.a_delegation_session("claude");

    for (label, args) in [
        (
            "crypt revoke",
            vec!["crypt", "revoke", "a@b.c", "--zone", "default"],
        ),
        (
            "crypt grant",
            vec![
                "crypt",
                "grant",
                "claude",
                "--zone",
                "default",
                "--passphrase",
                PASSPHRASE,
            ],
        ),
        ("crypt zone rm", vec!["crypt", "zone", "rm", "default"]),
    ] {
        let output = machine.joy_with_session(&args, Some(&session));
        assert!(
            !output.status.success(),
            "`joy {label}` let a delegation session change a zone's readers: {}",
            text(&output)
        );
        assert!(
            text(&output).contains("claude") && text(&output).contains("manage"),
            "`joy {label}` names the AI and the right it lacks: {}",
            text(&output)
        );
    }

    let status = machine.joy(&["crypt", "status"]);
    assert!(status.status.success(), "{}", text(&status));
    let zone_still_readable = machine.joy(&["crypt", "ls"]);
    assert!(
        zone_still_readable.status.success(),
        "{}",
        text(&zone_still_readable)
    );
}

/// A delegation session outranks git config. `joy deauth` under an AI session
/// ends THAT session, and the operator whose address the git config carries
/// keeps theirs.
#[test]
fn a_delegation_session_outranks_the_git_config() {
    let machine = Machine::new();
    machine.git_config_says("a@b.c");
    found_and_enrol(&machine);

    let session_env = machine.a_delegation_session("claude");

    let deauth = machine.joy_with_session(&["deauth"], Some(&session_env));
    assert!(deauth.status.success(), "{}", text(&deauth));
    assert!(
        text(&deauth).contains("claude"),
        "the AI's own session is the one that ends: {}",
        text(&deauth)
    );

    let status = machine.joy(&["auth", "status"]);
    assert!(
        text(&status).contains("a@b.c") && !text(&status).contains("No active session"),
        "{}",
        text(&status)
    );
}

/// With no session, no git config and no forge account joy says it does not
/// know who acts and names the remedy: `joy auth --user <address>` leaves a
/// session that names the member for later commands in this terminal, with no
/// git config set, until `deauth` or 24 hours.
#[test]
fn without_a_session_or_a_config_joy_names_the_remedy() {
    let machine = Machine::new();
    machine.git_config_says("a@b.c");
    found_and_enrol(&machine);
    // Another machine, or a fresh clone: the project file travels, this
    // device's own session state does not, and there is no git config either.
    // That is the only state in which nothing can answer.
    machine.forget_the_device_state();
    machine.forget_the_git_config();

    let refused = machine.joy(&["auth", "--passphrase", PASSPHRASE]);
    assert!(!refused.status.success(), "{}", text(&refused));
    assert!(
        text(&refused).contains("not signed in"),
        "{}",
        text(&refused)
    );
    assert!(
        text(&refused).contains("--user <address>"),
        "the refusal names the remedy: {}",
        text(&refused)
    );

    // A command that takes no `--user` of its own says the same thing, and the
    // remedy it names is one it can be given.
    let crypt = machine.joy(&["crypt", "status"]);
    assert!(!crypt.status.success(), "{}", text(&crypt));
    assert!(
        text(&crypt).contains("--user <address>"),
        "{}",
        text(&crypt)
    );

    let named = machine.joy(&["auth", "--user", "a@b.c", "--passphrase", PASSPHRASE]);
    assert!(named.status.success(), "{}", text(&named));
    assert!(text(&named).contains("a@b.c"), "{}", text(&named));

    // Authenticating with --user leaves the session behind, which names the
    // member for every later bare command in this terminal, still with no git
    // config, including one that has no `--user` of its own.
    let status = machine.joy(&["auth", "status"]);
    assert!(status.status.success(), "{}", text(&status));
    assert!(text(&status).contains("a@b.c"), "{}", text(&status));
    assert!(
        text(&status).contains("Source:     your session in this terminal"),
        "{}",
        text(&status)
    );
    let crypt = machine.joy(&["crypt", "status"]);
    assert!(crypt.status.success(), "{}", text(&crypt));

    let deauth = machine.joy(&["deauth"]);
    assert!(deauth.status.success(), "{}", text(&deauth));
    let status = machine.joy(&["auth", "status"]);
    assert!(!status.status.success(), "{}", text(&status));
    assert!(text(&status).contains("not signed in"), "{}", text(&status));
    machine.git_config_says("a@b.c");
    let crypt = machine.joy(&["crypt", "status"]);
    assert!(crypt.status.success(), "{}", text(&crypt));
}

/// Under a delegation session every command that needs a PASSPHRASE acts for
/// the operator who delegated, never for the AI: an AI member has no
/// `kdf_nonce`, so resolving it there would refuse the operator work they may
/// do. The session outranks git config for the AI without handing it a
/// passphrase question.
#[test]
fn a_delegation_session_acts_for_the_operator_where_a_passphrase_is_needed() {
    let machine = Machine::new();
    found_and_enrol(&machine);
    machine.git_config_says("a@b.c");
    let item = machine.joy(&["add", "task", "First thing"]);
    assert!(item.status.success(), "{}", text(&item));
    let session = machine.a_delegation_session("claude");

    // The zone commands: the operator's passphrase opens the operator's seed,
    // under the AI's session.
    let crypt_add = machine.joy_with_session(
        &["crypt", "add", "LG-0001", "--passphrase", PASSPHRASE],
        Some(&session),
    );
    assert!(crypt_add.status.success(), "{}", text(&crypt_add));
    let crypt_status = machine.joy_with_session(&["crypt", "status"], Some(&session));
    assert!(crypt_status.status.success(), "{}", text(&crypt_status));

    // A member write is different: the guard refuses an AI manage action
    // whatever the passphrase says, and names the AI in the refusal, because
    // the AI is who is acting. Identity and rights are two questions.
    let member_add = machine.joy_with_session(
        &[
            "project",
            "member",
            "add",
            "b@c.d",
            "--passphrase",
            PASSPHRASE,
        ],
        Some(&session),
    );
    assert!(!member_add.status.success(), "{}", text(&member_add));
    assert!(
        text(&member_add).contains("claude"),
        "{}",
        text(&member_add)
    );

    // The passphrase change names the operator in what it prints, not the AI.
    let changed = machine.joy_with_session(
        &[
            "auth",
            "passphrase",
            "--passphrase",
            PASSPHRASE,
            "--new-passphrase",
            SECOND_PASSPHRASE,
        ],
        Some(&session),
    );
    assert!(changed.status.success(), "{}", text(&changed));
    assert!(
        text(&changed).contains("a@b.c") && !text(&changed).contains("claude"),
        "the operator is the one whose passphrase changed: {}",
        text(&changed)
    );
}

/// An anonymous project hands every command the operator's OPAQUE id, because
/// the member map is keyed by it. Token path writes keyed by ADDRESS would
/// match nothing: `joy auth token add` would skip the `ai_delegations` entry
/// and redeeming would mint a session without the delegating operator, which
/// the F2 check refuses.
#[test]
fn an_ai_token_of_an_anonymous_project_redeems_and_the_ai_acts() {
    let machine = Machine::new();
    found_anonymously(&machine);
    // The registration write below is the founder's own, and needs a git config
    // naming them.
    machine.git_config_says(FOUNDER);

    // Every step asserts its own success, so the one that breaks names itself.
    let session = machine.a_delegation_session("claude");

    // The delegation the token was issued from is written down under the
    // operator's own member entry, which is the entry redemption looks for.
    let project = joy_test_env::project_text(&machine.root);
    assert!(
        project.contains("ai_delegations:") && project.contains("delegation_verifier:"),
        "the issued delegation is recorded in project.yaml: {project}"
    );

    // The AI acts. The item has to be written BY the AI, for the operator
    // behind it; a succeeding command could be the fallback identity standing
    // in for a refused session.
    let written = machine.joy_with_session(&["add", "task", "Work of an AI"], Some(&session));
    assert!(written.status.success(), "{}", text(&written));
    assert!(
        !text(&written).contains("names no delegating operator"),
        "the session was refused: {}",
        text(&written)
    );
    let actor = the_actor_of_the_only_item(&machine);
    assert!(
        actor.starts_with("claude delegated-by:m-"),
        "the AI acts for the operator, by opaque id: {actor}"
    );

    // Naming the operator at rest wrote no address anywhere under .joy/.
    assert!(
        !joy_dir_mentions(&machine, FOUNDER),
        "the founder's address must not reach a project file"
    );
}

/// A delegation token names its operator by their at-rest member key (the
/// opaque id in an anonymous project), in both spellings the issuing command
/// accepts. `identity::acting_member` returns whatever it was given, so the
/// claim is resolved once at issuance: no cleartext address travels in a token
/// pasted into chats, CI variables and agent configuration.
#[test]
fn a_token_names_its_operator_by_key_however_the_operator_was_named() {
    let machine = Machine::new();
    found_anonymously(&machine);
    // The registration write below is the founder's own, and needs a git config
    // naming them.
    machine.git_config_says(FOUNDER);

    let add = machine.joy(&[
        "project",
        "member",
        "add",
        "claude",
        "--capabilities",
        "conceive",
        "plan",
        "design",
        "implement",
        "test",
        "review",
        "document",
        "create",
        "assign",
        "jobs",
        "delete",
        "--passphrase",
        PASSPHRASE,
    ]);
    assert!(add.status.success(), "{}", text(&add));

    // Named by address, the spelling that would reach the claim unresolved.
    let issued = machine.joy(&[
        "auth",
        "token",
        "add",
        "claude",
        "--user",
        FOUNDER,
        "--passphrase",
        PASSPHRASE,
        "--json",
    ]);
    assert!(issued.status.success(), "{}", text(&issued));
    let token = json_string(&text(&issued), "token");

    let claims = joy_core::auth::token::decode_token(&token)
        .expect("the token decodes")
        .claims;
    assert!(
        claims.delegated_by.starts_with("m-"),
        "the operator is claimed by opaque id: {}",
        claims.delegated_by
    );
    assert!(
        !token.contains(FOUNDER) && !claims.delegated_by.contains(FOUNDER),
        "no address rides in the token: {token}"
    );

    // And the token still works: the key form is what redemption and the F2
    // check read, and the AI acts for the operator behind it.
    let redeemed = machine.joy(&["auth", "--token", &token, "--json"]);
    assert!(redeemed.status.success(), "{}", text(&redeemed));
    let session = json_string(&text(&redeemed), "session_env");
    let written = machine.joy_with_session(&["add", "task", "Work of an AI"], Some(&session));
    assert!(written.status.success(), "{}", text(&written));
    let actor = the_actor_of_the_only_item(&machine);
    assert_eq!(
        actor,
        format!("claude delegated-by:{}", claims.delegated_by),
        "the item names the operator by the very id the token claimed"
    );
    assert!(
        !joy_dir_mentions(&machine, FOUNDER),
        "the founder's address must not reach a project file"
    );
}

/// Naming themselves once settles it: git config remembers the member. In an
/// ANONYMOUS project git config carries the real address while the member map
/// key is the opaque `m-<hex>` id, so the login path translates: the
/// attestation check uses the identifier the attestation SIGNED (never an
/// opaque id), the re-lock of unlocked files looks the member up by address,
/// and the printed line shows the address.
#[test]
fn an_anonymous_project_knows_its_members_from_git_config() {
    let machine = Machine::new();
    found_and_enrol(&machine);
    // The founder's own invite write needs a git config naming them;
    // `a_second_enrolled_member` rewrites it to name the second member once
    // they redeem.
    machine.git_config_says("a@b.c");
    let second = machine.a_second_enrolled_member("b@c.d");
    assert!(second.status.success(), "{}", text(&second));

    // The second member's enrolment reverse-attested the founder, so from here
    // on both members carry an attestation over their address.
    let anonymous = machine.joy(&[
        "project",
        "set",
        "privacy",
        "anonymous",
        "--passphrase",
        SECOND_PASSPHRASE,
    ]);
    assert!(anonymous.status.success(), "{}", text(&anonymous));

    // b@c.d is who this repository's git config names
    // (`a_second_enrolled_member` set it) and who the plain `joy auth` speaks
    // for: no address is typed anywhere below.
    let returning = machine.joy(&["auth", "--passphrase", SECOND_PASSPHRASE]);
    assert!(
        returning.status.success(),
        "the member git config names in an anonymous project authenticates: {}",
        text(&returning)
    );
    assert!(
        text(&returning).contains("Authenticated as b@c.d"),
        "{}",
        text(&returning)
    );
    assert!(
        !text(&returning).contains("Authenticated as m-"),
        "an opaque id is never what a person is shown (ADR-042): {}",
        text(&returning)
    );

    // The founder, named in git config again, is equally known: a bare `joy
    // auth` reads the config, never the session b just made, and replaces that
    // session with the founder's.
    machine.git_config_says("a@b.c");
    let again = machine.joy(&["auth", "--passphrase", PASSPHRASE]);
    assert!(again.status.success(), "{}", text(&again));
    assert!(
        text(&again).contains("Authenticated as a@b.c"),
        "{}",
        text(&again)
    );
}

/// When members.yaml is missing, the login says THAT instead of going on with
/// the opaque id. An anonymous project keeps every address in the encrypted
/// members.yaml; without it the caller holds only the opaque id, which would
/// give a false "tampered with" message or "Authenticated as m-...".
#[test]
fn a_login_says_when_an_anonymous_project_cannot_name_its_member() {
    let machine = Machine::new();
    found_and_enrol(&machine);
    machine.git_config_says("a@b.c");
    let second = machine.a_second_enrolled_member("b@c.d");
    assert!(second.status.success(), "{}", text(&second));
    let anonymous = machine.joy(&[
        "project",
        "set",
        "privacy",
        "anonymous",
        "--passphrase",
        SECOND_PASSPHRASE,
    ]);
    assert!(anonymous.status.success(), "{}", text(&anonymous));

    // A checkout that has the project file but not the members file: the shape
    // of a stale pull, or of a member whose access was never wrapped.
    std::fs::remove_file(machine.root.join(".joy").join("members.yaml")).unwrap();

    let returning = machine.joy(&["auth", "--passphrase", SECOND_PASSPHRASE]);
    assert!(
        !returning.status.success(),
        "a login that cannot name its member does not succeed: {}",
        text(&returning)
    );
    assert!(
        text(&returning).contains("cannot name the member")
            && text(&returning).contains("members.yaml"),
        "the refusal names the member it cannot place and the file that \
         would have placed them: {}",
        text(&returning)
    );
    assert!(
        !text(&returning).contains("tampered"),
        "the member's own entry is not what is wrong: {}",
        text(&returning)
    );
    assert!(
        !text(&returning).contains("Authenticated as"),
        "nobody is told they authenticated: {}",
        text(&returning)
    );
}

/// Pull one string field out of a `--json` payload without a JSON parser
/// in the dev dependencies. The payloads here are machine written and
/// carry no escapes in these fields.
fn json_string(payload: &str, field: &str) -> String {
    let needle = format!("\"{field}\":\"");
    let start = payload
        .find(&needle)
        .unwrap_or_else(|| panic!("{field} in {payload}"))
        + needle.len();
    let rest = &payload[start..];
    let end = rest.find('"').expect("the field ends");
    rest[..end].to_string()
}
