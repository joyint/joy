// Copyright (c) 2026 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! What the commits joy writes for itself carry
//! (JOY-0297-1A), driven through the real
//! binary because both rules are only true if they hold on the paths the
//! commands actually take.
//!
//! The auth commands are the interesting ones: a host may still name the
//! member to them as a raw address (`--user`, the desktop's mask), so
//! they are the ones that would put a person's address into a commit of
//! an anonymous project if the signature gate decided by the shape of the
//! string it was handed instead of by the project.

use std::path::Path;
use std::process::Output;

const PASSPHRASE: &str = "correct horse battery staple";

/// Run `joy` in `root` with an isolated home, so no git identity of this
/// machine can answer for the person under test.
fn joy(root: &Path, home: &Path, args: &[&str]) -> Output {
    joy_test_env::command(crate::product::bin("joy"))
        .args(args)
        .current_dir(root)
        .env("HOME", home)
        .env("XDG_STATE_HOME", home.join(".state"))
        .env("XDG_CONFIG_HOME", home.join(".config"))
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .output()
        .expect("joy runs")
}

fn text(output: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}

/// A release is made of closed items: give the next one something to hold.
fn close_an_item(root: &Path, home: &Path) {
    let added = joy(root, home, &["add", "task", "Done"]);
    assert!(added.status.success(), "{}", text(&added));
    // in a pipe `joy add` hands on the new ID, alone (JOY-02E1-10)
    let said = String::from_utf8_lossy(&added.stdout);
    let id = said.trim();
    let closed = joy(root, home, &["close", id]);
    assert!(closed.status.success(), "{}", text(&closed));
}

fn machine() -> (tempfile::TempDir, std::path::PathBuf, std::path::PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("project");
    let home = dir.path().join("home");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::create_dir_all(&home).unwrap();
    (dir, root, home)
}

/// Give the checkout a git identity naming `email`: since the operator's
/// 2026-09-19 correction (JOY-02AE-1A) resolve_identity
/// reads git config again, so every one of joy's own commit paths below
/// needs a real one to know who is acting, exactly as a working checkout
/// would have. The tests here are about what joy's commits carry,
/// not about identity resolution itself, so this is the same
/// fixture, applied uniformly, rather than a pin nobody can see any more.
fn git_config_names(root: &Path, email: &str) {
    let repo = git2::Repository::open(root).unwrap();
    let mut config = repo.config().unwrap();
    config.set_str("user.email", email).unwrap();
}

/// joy commits its own writes from here on.
fn auto_git_commit(root: &Path) {
    std::fs::write(
        root.join(".joy/config.yaml"),
        "workflow:\n  auto-git: commit\n",
    )
    .unwrap();
}

/// The four signature fields of the commit at HEAD.
fn head_fields(root: &Path) -> [String; 4] {
    let repo = git2::Repository::open(root).unwrap();
    let head = repo.head().unwrap().peel_to_commit().unwrap();
    let author = head.author();
    let committer = head.committer();
    let fields = [
        author.name().unwrap().to_string(),
        author.email().unwrap().to_string(),
        committer.name().unwrap().to_string(),
        committer.email().unwrap().to_string(),
    ];
    fields
}

/// A command that holds the person's ADDRESS: `joy auth
/// passphrase` names the member by address, and in an anonymous project
/// the commit it writes must still carry the opaque id in all four
/// signature fields. Deciding by the shape of that string signed the
/// address instead, which is how ADR-042 was undone by a git2 commit.
#[test]
fn an_auth_command_in_an_anonymous_project_commits_under_the_opaque_id() {
    let (_dir, root, home) = machine();

    let init = joy(
        &root,
        &home,
        &[
            "init",
            "--name",
            "Anon",
            "--user",
            "scotty@example.com",
            "--anonymous",
            "--passphrase",
            PASSPHRASE,
        ],
    );
    assert!(init.status.success(), "{}", text(&init));

    // This checkout HAS a git identity, and it is the one `git commit`
    // would have signed with.
    let repo = git2::Repository::open(&root).unwrap();
    let mut config = repo.config().unwrap();
    config.set_str("user.name", "Scotty Real").unwrap();
    config.set_str("user.email", "scotty@example.com").unwrap();
    auto_git_commit(&root);

    let changed = joy(
        &root,
        &home,
        &[
            "auth",
            "passphrase",
            "--passphrase",
            PASSPHRASE,
            "--new-passphrase",
            "another horse battery staple entirely",
        ],
    );
    assert!(changed.status.success(), "{}", text(&changed));

    let fields = head_fields(&root);
    for field in &fields {
        assert!(
            field.starts_with("m-"),
            "every signature field is the opaque member id, got {fields:?}"
        );
        assert!(!field.contains('@'), "no address in {fields:?}");
        assert!(!field.contains("Scotty"), "no person's name in {fields:?}");
    }

    // The message must not leak the anonymous member's address or
    // manufacture a co-author for a human commit.
    let repo = git2::Repository::open(&root).unwrap();
    let head = repo.head().unwrap().peel_to_commit().unwrap();
    let message = head.message().unwrap_or_default().to_string();
    assert!(!message.contains("Co-Authored-By:"), "{message}");
    assert!(!message.contains("scotty@example.com"), "{message}");
}

/// A commit joy writes carries the paths joy wrote and nothing
/// else. The person's half staged work stays theirs, and it does not
/// defeat the "nothing to commit" answer either.
#[test]
fn a_joy_commit_leaves_the_persons_staged_work_where_it_was() {
    let (_dir, root, home) = machine();

    let init = joy(
        &root,
        &home,
        &["init", "--name", "Scoped", "--user", "scotty@example.com"],
    );
    assert!(init.status.success(), "{}", text(&init));
    git_config_names(&root, "scotty@example.com");
    auto_git_commit(&root);

    // The person is in the middle of something and has staged part of it.
    std::fs::write(root.join("src.rs"), "half finished\n").unwrap();
    let repo = git2::Repository::open(&root).unwrap();
    let mut index = repo.index().unwrap();
    index.add_path(Path::new("src.rs")).unwrap();
    index.write().unwrap();

    let add = joy(&root, &home, &["add", "task", "First thing"]);
    assert!(add.status.success(), "{}", text(&add));

    let head = repo.head().unwrap().peel_to_commit().unwrap();
    let tree = head.tree().unwrap();
    let summary = head
        .summary()
        .ok()
        .flatten()
        .unwrap_or_default()
        .to_string();
    assert!(
        summary.starts_with("joy: add"),
        "joy wrote the commit at HEAD: {summary}"
    );
    assert!(
        tree.get_path(Path::new("src.rs")).is_err(),
        "the person's staged file is not joy's to commit"
    );
    assert!(
        tree.get_path(Path::new(".joy/project.yaml")).is_ok(),
        "joy's own files are in the commit"
    );

    // ...and it is still staged, where the person left it.
    let index = repo.index().unwrap();
    assert!(index.get_path(Path::new("src.rs"), 0).is_some());
}

/// The earlier acceptance was that removing ONLY `user.email` and keeping
/// `user.name` changed nothing, because the member this device pinned
/// backstopped the address once it was known. The operator's 2026-09-19
/// correction (JOY-02AE-1A) retires that backstop: `resolve_identity`
/// reads git config again, so removing the ONE key it actually reads
/// (`user.email`) now takes the acting member away with it, `user.name`
/// or not. This is the inverse of what this test asserted before the
/// correction, checked on the same fixture. One thing stands in front
/// of git config since 2026-09-27: the session Alice's enrolment left
/// behind at this terminal, which names her by itself, so it is ended
/// first; while it stands, the config may say what it likes.
#[test]
fn removing_user_email_takes_the_acting_member_with_it() {
    let (_dir, root, home) = machine();

    // A machine whose git config names the person by both name and
    // address, the way a working checkout does.
    std::fs::write(
        home.join(".gitconfig"),
        "[user]\n\temail = alice@example.com\n\tname = Alice Anderson\n",
    )
    .unwrap();

    let init = joy(
        &root,
        &home,
        &["init", "--name", "Ledger", "--user", "alice@example.com"],
    );
    assert!(init.status.success(), "{}", text(&init));
    let auth = joy(&root, &home, &["auth", "init", "--passphrase", PASSPHRASE]);
    assert!(auth.status.success(), "{}", text(&auth));
    auto_git_commit(&root);

    let first = joy(&root, &home, &["add", "task", "First thing"]);
    assert!(first.status.success(), "{}", text(&first));
    assert_eq!(
        head_fields(&root),
        [
            "Alice Anderson".to_string(),
            "alice@example.com".to_string(),
            "Alice Anderson".to_string(),
            "alice@example.com".to_string(),
        ],
        "the configured name rides along while the address names the member"
    );

    // Only `user.email` goes. While Alice's session stands it names her
    // on its own (operator, 2026-09-27), and the commit still carries
    // her address, from the member, with the configured name beside it.
    std::fs::write(home.join(".gitconfig"), "[user]\n\tname = Alice Anderson\n").unwrap();
    let still = joy(&root, &home, &["add", "task", "Still hers"]);
    assert!(still.status.success(), "{}", text(&still));
    assert_eq!(
        head_fields(&root)[1],
        "alice@example.com",
        "the session names the member without any address in the config"
    );

    // Signed out, `user.name` alone names nobody: the display name
    // check is a question about a member ALREADY resolved, and with no
    // address in the config (and no forge account, no remote here)
    // nothing resolves one any more.
    let deauth = joy(&root, &home, &["deauth"]);
    assert!(deauth.status.success(), "{}", text(&deauth));

    let second = joy(&root, &home, &["add", "task", "Second thing"]);
    assert!(
        !second.status.success(),
        "removing user.email now takes the acting member with it: {}",
        text(&second)
    );
    assert!(
        text(&second).contains("--user <address>"),
        "the refusal names the remedy: {}",
        text(&second)
    );
}

/// The release path. `joy release record` ran `git add -A` and
/// then committed the whole index, so a person's half staged work went
/// up inside a "bump to vX" commit; with no pre-commit hook left to
/// stand in the way that is now the commit path's own job. It
/// stages joy's own directory and the version files
/// `release.version-files` names, and nothing else.
#[test]
fn a_release_commit_carries_joys_own_paths_only() {
    let (_dir, root, home) = machine();

    let init = joy(
        &root,
        &home,
        &["init", "--name", "Rel", "--user", "scotty@example.com"],
    );
    assert!(init.status.success(), "{}", text(&init));
    git_config_names(&root, "scotty@example.com");

    // A version file, which is joy's because `joy release bump` patches it.
    std::fs::write(root.join("Cargo.toml"), "[package]\nversion = \"0.0.1\"\n").unwrap();
    let set = joy(
        &root,
        &home,
        &[
            "project",
            "set",
            "release.version-files",
            "--add",
            "Cargo.toml",
        ],
    );
    assert!(set.status.success(), "{}", text(&set));

    // The person is in the middle of something and has staged part of it.
    std::fs::write(root.join("src.rs"), "half finished\n").unwrap();
    let repo = git2::Repository::open(&root).unwrap();
    let mut index = repo.index().unwrap();
    index.add_path(Path::new("src.rs")).unwrap();
    index.write().unwrap();

    close_an_item(&root, &home);
    let record = joy(&root, &home, &["release", "record", "patch", "--force"]);
    assert!(record.status.success(), "{}", text(&record));

    let head = repo.head().unwrap().peel_to_commit().unwrap();
    let summary = head
        .summary()
        .ok()
        .flatten()
        .unwrap_or_default()
        .to_string();
    assert!(summary.starts_with("bump to v"), "{summary}");
    let tree = head.tree().unwrap();
    assert!(
        tree.get_path(Path::new("src.rs")).is_err(),
        "the person's staged file is not joy's to commit"
    );
    assert!(
        tree.get_path(Path::new("Cargo.toml")).is_ok(),
        "the version file joy patches is joy's"
    );
    assert!(
        tree.get_path(Path::new(".joy/project.yaml")).is_ok(),
        "joy's own directory is in the commit"
    );
    // The person's work is still staged, where they left it, and joy
    // said so rather than leaving them to find out.
    let index = repo.index().unwrap();
    assert!(index.get_path(Path::new("src.rs"), 0).is_some());
    assert!(
        text(&record).contains("joy commits only what it wrote"),
        "{}",
        text(&record)
    );

    // The annotated tag is on that commit, written by libgit2 and
    // signed for the acting member, not by `git tag -a`.
    let tag = repo.revparse_single("v0.0.1").unwrap();
    let tag = tag.as_tag().expect("an annotated tag object");
    assert_eq!(tag.target_id(), head.id());
    assert_eq!(tag.tagger().unwrap().email().unwrap(), "scotty@example.com");
}

/// Libgit2 runs no hooks, so the item rule of
/// `.joy/hooks/commit-msg` would be enforced for nobody on the commits
/// joy writes for itself. The in-process validator enforces it instead,
/// and for an AUTOMATIC commit it warns and proceeds: refusing would
/// strand the write with uncommitted `.joy` changes and a message the
/// person never typed.
#[test]
fn an_automatic_commit_without_an_item_warns_and_still_happens() {
    let (_dir, root, home) = machine();

    let init = joy(
        &root,
        &home,
        &["init", "--name", "Warned", "--user", "scotty@example.com"],
    );
    assert!(init.status.success(), "{}", text(&init));
    git_config_names(&root, "scotty@example.com");
    auto_git_commit(&root);

    // `joy project set` writes "joy: project set ...": no item id, and
    // no `[no-item]` bypass either.
    let set = joy(
        &root,
        &home,
        &[
            "project",
            "set",
            "release.version-files",
            "--add",
            "Cargo.toml",
        ],
    );
    assert!(set.status.success(), "{}", text(&set));
    let said = text(&set);
    assert!(
        said.contains("references no") && said.contains("item:"),
        "joy warned about the missing item reference: {said}"
    );

    // ...and the commit is there, which is the "proceeds" half.
    let repo = git2::Repository::open(&root).unwrap();
    let head = repo.head().unwrap().peel_to_commit().unwrap();
    assert!(
        head.summary()
            .ok()
            .flatten()
            .unwrap_or_default()
            .starts_with("joy: project set"),
        "{:?}",
        head.summary()
    );
}

/// The last contact that sat outside the one vocabulary. With
/// `workflow.auto-git: push` a forge contact runs after nearly every
/// joy write, and a refused one said `Warning: auto-git push failed:
/// <prose>`: no state word, no next step, and no object under `--json`,
/// so the widest contact path in the product was the one an agent could
/// not read. It says the same words as every other contact now, and it
/// is still never fatal.
#[test]
fn a_refused_auto_git_push_speaks_the_one_failure_vocabulary() {
    let (_dir, root, home) = machine();

    let init = joy(
        &root,
        &home,
        &["init", "--name", "Pushed", "--user", "scotty@example.com"],
    );
    assert!(init.status.success(), "{}", text(&init));
    git_config_names(&root, "scotty@example.com");

    // A remote nothing answers, so the push after the commit is refused
    // for certain, with no network anywhere near it.
    let repo = git2::Repository::open(&root).unwrap();
    repo.remote("origin", root.join("no-such-forge.git").to_str().unwrap())
        .unwrap();
    std::fs::write(
        root.join(".joy/config.yaml"),
        "workflow:\n  auto-git: push\n",
    )
    .unwrap();

    let added = joy(&root, &home, &["add", "task", "First thing"]);
    assert!(
        added.status.success(),
        "a refused push never fails the write: {}",
        text(&added)
    );
    let said = String::from_utf8_lossy(&added.stderr).to_string();
    assert!(said.contains("auto-git push failed"), "{said}");
    assert!(said.contains("= note: state "), "{said}");

    // The commit is there: what failed is the delivery.
    let head = repo.head().unwrap().peel_to_commit().unwrap();
    assert!(
        head.summary()
            .ok()
            .flatten()
            .unwrap_or_default()
            .starts_with("joy: add"),
        "{:?}",
        head.summary()
    );

    // And for an agent: one object on stderr, while stdout stays the
    // command's own answer (ADR-036).
    let json = joy(&root, &home, &["--json", "add", "task", "Second thing"]);
    assert!(json.status.success(), "{}", text(&json));
    let answer = String::from_utf8_lossy(&json.stdout).to_string();
    assert!(
        !answer.contains("\"state\""),
        "the refusal never reaches stdout: {answer:?}"
    );
    let stderr = String::from_utf8_lossy(&json.stderr).to_string();
    let line = stderr
        .lines()
        .find(|line| line.starts_with('{'))
        .unwrap_or_else(|| panic!("a machine readable refusal on stderr: {stderr:?}"));
    let refusal: serde_json::Value = serde_json::from_str(line).unwrap();
    assert!(
        !refusal["state"].as_str().unwrap_or_default().is_empty(),
        "the object carries the state word: {line}"
    );
}

/// ...and it says nothing when nothing of the person's was skipped. The
/// test used to be `!is_clean()`, which counts untracked files and
/// answers dirty on an unreadable checkout, so `joy release record`
/// told the person their work had been left behind in nearly every real
/// repository, including ones where they had staged nothing at all.
#[test]
fn a_release_commit_stays_quiet_when_nothing_of_the_persons_was_skipped() {
    let (_dir, root, home) = machine();

    let init = joy(
        &root,
        &home,
        &["init", "--name", "Quiet", "--user", "scotty@example.com"],
    );
    assert!(init.status.success(), "{}", text(&init));
    git_config_names(&root, "scotty@example.com");

    // `joy init` stages SECURITY.md and no joy command commits it, so
    // the person's first commit is where it lands. After it this
    // checkout carries nothing but untracked noise, of the kind every
    // real one has.
    let repo = git2::Repository::open(&root).unwrap();
    let mut index = repo.index().unwrap();
    let tree = index.write_tree().unwrap();
    let signature = git2::Signature::now("Scotty", "scotty@example.com").unwrap();
    repo.commit(
        Some("HEAD"),
        &signature,
        &signature,
        "seed [no-item]",
        &repo.find_tree(tree).unwrap(),
        &[],
    )
    .unwrap();
    std::fs::create_dir_all(root.join("target/debug")).unwrap();
    std::fs::write(root.join("target/debug/joy"), "a build artefact").unwrap();
    std::fs::write(root.join(".notes.md.swp"), "an editor's scratch file").unwrap();

    close_an_item(&root, &home);
    let record = joy(&root, &home, &["release", "record", "patch", "--force"]);
    assert!(record.status.success(), "{}", text(&record));
    assert!(
        text(&record).contains("Tag v0.0.1 created"),
        "{}",
        text(&record)
    );
    assert!(
        !text(&record).contains("joy commits only what it wrote"),
        "nothing of the person's was staged, so nothing was skipped: {}",
        text(&record)
    );
}
