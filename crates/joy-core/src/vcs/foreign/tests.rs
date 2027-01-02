// Copyright (c) 2027 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

use std::collections::BTreeSet;
use std::os::unix::fs::{symlink, PermissionsExt};

use super::*;
use crate::model::item::{Item, JobFeedback};

const JOB: &str = "RD-JOB-0001-23";
const EPIC: &str = "RD-0001-E9";
const TASK: &str = "RD-0003-04";
const OTHER: &str = "RD-0004-75";
const AUTHOR: (&str, &str) = ("Anna", "anna@example.com");
const BRANCH: &str = "joy/job/harbour";
const JOB_FILE: &str = ".joy/jobs/RD-JOB-0001-23-harbour-work.yaml";
const CHILD_FILE: &str = ".joy/items/RD-0002-79-paint-the-crane.yaml";
const TASK_FILE: &str = ".joy/items/RD-0003-04-oil-the-winch.yaml";
const TASK_RENAMED: &str = ".joy/items/RD-0003-04-oil-the-big-winch.yaml";
const OTHER_FILE: &str = ".joy/items/RD-0004-75-sweep-the-yard.yaml";
const LOG_FILE: &str = ".joy/logs/2027-01-01/0d6e4079-96773640.yaml";

const START: [(&str, &str); 6] = [
    (
        ".joy/project.yaml",
        include_str!("fixtures/start/project.yaml"),
    ),
    (
        ".joy/items/RD-0001-E9-the-harbour.yaml",
        include_str!("fixtures/start/RD-0001-E9-the-harbour.yaml"),
    ),
    (
        CHILD_FILE,
        include_str!("fixtures/start/RD-0002-79-paint-the-crane.yaml"),
    ),
    (
        TASK_FILE,
        include_str!("fixtures/start/RD-0003-04-oil-the-winch.yaml"),
    ),
    (
        OTHER_FILE,
        include_str!("fixtures/start/RD-0004-75-sweep-the-yard.yaml"),
    ),
    (
        JOB_FILE,
        include_str!("fixtures/start/RD-JOB-0001-23-harbour-work.yaml"),
    ),
];
const ROUND_JOB: &str = include_str!("fixtures/round/RD-JOB-0001-23-harbour-work.yaml");
const ROUND_TASK: &str = include_str!("fixtures/round/RD-0003-04-oil-the-big-winch.yaml");
const ROUND_CHILD: &str = include_str!("fixtures/round/RD-0002-79-paint-the-crane.yaml");
const ROUND_LOG: &str = include_str!("fixtures/round/log.yaml");

struct World {
    dir: tempfile::TempDir,
    facts: CopyFacts,
    /// The facts a take-over of the code left.
    after: std::cell::RefCell<Option<CopyFacts>>,
}

fn put(root: &Path, path: &str, text: &str) {
    let path = root.join(path);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

fn commit_all(root: &Path, message: &str) -> Oid {
    let repo = Repository::open(root).unwrap();
    let mut index = repo.index().unwrap();
    index
        .add_all(["*"], git2::IndexAddOption::DEFAULT, None)
        .unwrap();
    index.update_all(["*"], None).unwrap();
    index.write().unwrap();
    let tree = repo.find_tree(index.write_tree().unwrap()).unwrap();
    let who = Signature::now("Tool", "tool@example.com").unwrap();
    let parent = repo.head().ok().map(|h| h.peel_to_commit().unwrap());
    let parents: Vec<_> = parent.iter().collect();
    repo.commit(Some("HEAD"), &who, &who, message, &tree, &parents)
        .unwrap()
}

impl World {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().join("repo");
        init(&repo, "main").unwrap_or_else(|e| panic!("{}", e.into_error()));
        for (path, text) in START {
            put(&repo, path, text);
        }
        put(&repo, "src/crane.txt", "blue\n");
        put(&repo, ".gitignore", "build/\n");
        commit_all(&repo, "start");
        let mut world = Self {
            dir,
            facts: CopyFacts {
                branch: String::new(),
                base: String::new(),
                code_start: String::new(),
                items_start: String::new(),
                code_taken: None,
            },
            after: Default::default(),
        };
        world.facts = world.make(None).unwrap();
        world
    }

    fn repo(&self) -> PathBuf {
        self.dir.path().join("repo")
    }

    fn copy(&self) -> PathBuf {
        self.dir.path().join("job")
    }

    fn code(&self) -> PathBuf {
        self.copy().join(CODE)
    }

    fn items(&self) -> PathBuf {
        self.copy().join(ITEMS)
    }

    fn make(&self, known: Option<&CopyFacts>) -> anyhow::Result<CopyFacts> {
        let plan = CopyPlan {
            repo: &self.repo(),
            branch: BRANCH,
            base: "main",
        };
        make_copy(&plan, &self.copy(), known)
    }

    fn take_code(&self) -> Taken {
        let took = self.take_code_with();
        assert!(took.left_out.is_empty(), "{took:?}");
        took.taken
    }

    fn take_code_with(&self) -> Took {
        let quarantine = self.dir.path().join("quarantine");
        let mut facts = self.facts.clone();
        let taken = take_branch(
            &self.repo(),
            &self.copy(),
            &mut facts,
            &quarantine,
            AUTHOR,
            "left over",
        )
        .unwrap();
        assert!(!quarantine.exists());
        self.after.replace(Some(facts));
        taken
    }

    /// The copy as the next round finds it.
    fn go_on(&mut self) {
        let known = self.after.take().unwrap_or_else(|| self.facts.clone());
        self.facts = self.make(Some(&known)).unwrap();
    }

    fn of_code(&self, path: &str) -> String {
        std::fs::read_to_string(self.code().join(path)).unwrap()
    }

    fn of_items(&self, path: &str) -> String {
        std::fs::read_to_string(self.items().join(path)).unwrap()
    }

    /// What git finds changed in a part, both commits and files.
    fn changed(&self, part: &Path) -> Vec<String> {
        let repo = Repository::open(part).unwrap();
        let mut how = git2::StatusOptions::new();
        how.include_untracked(true);
        let found = repo.statuses(Some(&mut how)).unwrap();
        found.iter().map(|s| s.path().unwrap().into()).collect()
    }

    fn tip_of(&self, part: &Path, branch: &str) -> String {
        let repo = Repository::open(part).unwrap();
        assert_eq!(repo.head().unwrap().shorthand().unwrap(), branch);
        let tip = repo.head().unwrap().peel_to_commit().unwrap().id();
        tip.to_string()
    }

    /// A commit on the branch of the job that the project got from elsewhere.
    fn push_to_branch(&self, path: &str, text: &str) -> String {
        let repo = Repository::open(self.repo()).unwrap();
        let refname = format!("refs/heads/{BRANCH}");
        let tip = repo.find_reference(&refname).unwrap();
        let tip = tip.peel_to_commit().unwrap();
        let blob = repo.blob(text.as_bytes()).unwrap();
        let tree = git2::build::TreeUpdateBuilder::new()
            .upsert(path, blob, git2::FileMode::Blob)
            .create_updated(&repo, &tip.tree().unwrap())
            .unwrap();
        let tree = repo.find_tree(tree).unwrap();
        let who = Signature::now("Anna", "anna@example.com").unwrap();
        repo.commit(Some(&refname), &who, &who, "x", &tree, &[&tip])
            .unwrap()
            .to_string()
    }

    fn take(&self) -> Taken {
        let took = self.take_with();
        assert!(took.left_out.is_empty(), "{took:?}");
        took.taken
    }

    fn take_with(&self) -> Took {
        let scope = [EPIC.to_string(), TASK.to_string()];
        let rights = ItemRights {
            job: JOB,
            member: "claude",
            scope: &scope,
        };
        let before = self.state();
        let checked = check_items(&self.repo(), &self.copy(), &self.facts, &rights).unwrap();
        assert_eq!((checked, self.state()), (None, before));
        take_items(
            &self.repo(),
            &self.copy(),
            &self.facts,
            &rights,
            AUTHOR,
            "items",
        )
        .unwrap()
    }

    fn work(&self, path: &str, text: &str) {
        put(&self.items(), path, text);
    }

    fn change(&self, path: &str, from: &str, to: &str) {
        let text = std::fs::read_to_string(self.items().join(path)).unwrap();
        assert!(text.contains(from), "{path} has no {from:?}");
        self.work(path, &text.replace(from, to));
    }

    fn landed(&self, path: &str) -> String {
        let repo = Repository::open(self.repo()).unwrap();
        let tree = repo.head().unwrap().peel_to_tree().unwrap();
        let entry = tree.get_path(Path::new(path)).unwrap();
        let blob = repo.find_blob(entry.id()).unwrap();
        String::from_utf8(blob.content().to_vec()).unwrap()
    }

    fn job(&self) -> Item {
        serde_yaml_ng::from_str(&self.landed(JOB_FILE)).unwrap()
    }

    /// Nothing but `path` was changed, and it is left out.
    fn leaves_out(&self, path: &str) {
        let before = self.state();
        let took = self.take_with();
        assert_eq!((took.taken, self.state()), (Taken::Unchanged, before));
        assert_eq!(took.left_out, [path]);
    }

    fn refuses_code(&self) -> String {
        let before = self.state();
        let Taken::Refused { why, .. } = self.take_code_with().taken else {
            panic!("not refused");
        };
        assert_eq!(self.state(), before);
        why
    }

    /// All refs and objects of the project.
    fn state(&self) -> (Vec<String>, BTreeSet<Oid>) {
        let repo = Repository::open(self.repo()).unwrap();
        let refs = repo
            .references()
            .unwrap()
            .map(|r| {
                let r = r.unwrap();
                format!("{} {:?}", r.name().unwrap(), r.target())
            })
            .collect();
        (refs, objects(&self.repo()))
    }

    fn tree_path(&self, commit: &str, path: &str) -> Option<(Oid, i32)> {
        let repo = Repository::open(self.repo()).unwrap();
        let commit = repo.find_commit(Oid::from_str(commit).unwrap()).unwrap();
        let entry = commit.tree().unwrap().get_path(Path::new(path)).ok()?;
        Some((entry.id(), entry.filemode()))
    }
}

fn objects(root: &Path) -> BTreeSet<Oid> {
    let mut found = BTreeSet::new();
    let repo = Repository::open(root).unwrap();
    repo.odb()
        .unwrap()
        .foreach(|id| {
            found.insert(*id);
            true
        })
        .unwrap();
    found
}

fn moved(taken: Taken) -> String {
    match taken {
        Taken::Moved { tip } => tip,
        other => panic!("nothing moved: {other:?}"),
    }
}

fn log_with(lines: &[&str]) -> String {
    let (head, _) = ROUND_LOG.split_once("events:\n").unwrap();
    format!("{head}events:\n{}\n", lines.join("\n"))
}

fn line(target: &str, event: &str, by: &str) -> String {
    format!(
        r#"- {{ at: "2027-01-01T23:50:00.000Z", target: "{target}", event: {event}, by: "{by}" }}"#
    )
}

const TOOL: &str = "claude delegated-by:anna@example.com";

fn work_an_ordinary_round(world: &World) {
    world.work(JOB_FILE, ROUND_JOB);
    world.work(CHILD_FILE, ROUND_CHILD);
    world.work(TASK_RENAMED, ROUND_TASK);
    std::fs::remove_file(world.items().join(TASK_FILE)).unwrap();
    world.work(LOG_FILE, ROUND_LOG);
    world.work(".joy/logs/.lock", "");
    world.work(".joy/hooks/commit-msg", "#!/bin/sh\n");
    world.work(".joy/project.defaults.yaml", "a: b\n");
    world.work(".gitignore", "more\n");
}

// --- making a copy

#[test]
fn a_copy_is_the_whole_repository_and_shares_nothing_with_it() {
    use std::os::unix::fs::MetadataExt;
    let world = World::new();
    let repo = Repository::open(world.repo()).unwrap();
    let main = repo.head().unwrap().peel_to_commit().unwrap();
    repo.branch("other", &main, false).unwrap();
    repo.set_head("refs/heads/other").unwrap();
    put(&world.repo(), "other.txt", "of another branch\n");
    let other = commit_all(&world.repo(), "other");
    repo.tag_lightweight("v1", &repo.find_object(other, None).unwrap(), false)
        .unwrap();
    repo.set_head("refs/heads/main").unwrap();
    repo.checkout_head(Some(git2::build::CheckoutBuilder::new().force()))
        .unwrap();
    std::fs::remove_dir_all(world.copy()).unwrap();
    world.make(None).unwrap();
    for (part, branch) in [(world.code(), BRANCH), (world.items(), "main")] {
        assert!(objects(&part).is_superset(&objects(&world.repo())));
        let copy = Repository::open(&part).unwrap();
        assert_eq!(copy.head().unwrap().shorthand().unwrap(), branch);
        for name in ["refs/remotes/origin/other", "refs/tags/v1"] {
            assert_eq!(copy.refname_to_id(name).unwrap(), other, "{name}");
        }
        assert!(!part.join(".git/objects/info/alternates").exists());
        let id = main.id().to_string();
        let file = format!(".git/objects/{}/{}", &id[..2], &id[2..]);
        assert_eq!(std::fs::metadata(part.join(file)).unwrap().nlink(), 1);
        assert!(copy.statuses(None).unwrap().is_empty());
        assert!(part.join("src/crane.txt").exists());
        assert!(!part.join("other.txt").exists());
    }
}

#[test]
fn only_the_missing_part_is_made_and_a_broken_one_is_cleared() {
    let world = World::new();
    put(&world.code(), "notes.txt", "kept");
    std::fs::remove_dir_all(world.items()).unwrap();
    put(&world.copy(), ".joywork.new/half", "x");
    let facts = world.make(Some(&world.facts)).unwrap();
    assert_eq!(facts, world.facts);
    assert!(world.code().join("notes.txt").exists());
    assert!(world.items().join(JOB_FILE).exists());
    assert!(!world.copy().join(".joywork.new").exists());
}

#[test]
fn a_part_made_from_another_start_is_brought_along_in_place() {
    let world = World::new();
    put(&world.items(), "build/out", "kept");
    put(&world.repo(), "src/crane.txt", "green\n");
    let now = commit_all(&world.repo(), "on");
    let facts = world.make(Some(&world.facts)).unwrap();
    assert_eq!(facts.items_start, now.to_string());
    assert_eq!(
        std::fs::read_to_string(world.items().join("src/crane.txt")).unwrap(),
        "green\n"
    );
    assert_eq!(world.of_items("build/out"), "kept");
    assert_eq!(world.tip_of(&world.items(), "main"), now.to_string());
    assert!(world.changed(&world.items()).is_empty());
}

#[test]
fn a_link_in_place_of_a_part_is_replaced_and_its_target_left_alone() {
    let world = World::new();
    let outside = world.dir.path().join("outside");
    put(&outside, "precious", "x");
    for part in [world.code(), world.items()] {
        std::fs::remove_dir_all(&part).unwrap();
        symlink(&outside, &part).unwrap();
    }
    world.make(Some(&world.facts)).unwrap();
    assert!(world.code().join("src/crane.txt").exists());
    assert!(!std::fs::symlink_metadata(world.items())
        .unwrap()
        .is_symlink());
    assert!(outside.join("precious").exists());
}

#[test]
fn the_base_and_the_default_branch_are_no_branch_of_a_job() {
    let world = World::new();
    let repo = Repository::open(world.repo()).unwrap();
    let head = repo.head().unwrap().peel_to_commit().unwrap();
    repo.branch("next", &head, false).unwrap();
    for (branch, base) in [("main", "main"), ("main", "next"), ("next", "next")] {
        let plan = CopyPlan {
            repo: &world.repo(),
            branch,
            base,
        };
        let into = world.dir.path().join("refused");
        make_copy(&plan, &into, None).unwrap_err();
        assert!(!into.exists());
    }
}

#[test]
fn a_fresh_clone_starts_at_the_branch_of_the_forge() {
    let world = World::new();
    put(&world.code(), "src/crane.txt", "red\n");
    let tip = moved(world.take_code());
    let clone = world.dir.path().join("clone");
    Repository::clone(world.repo().to_str().unwrap(), &clone).unwrap();
    let plan = CopyPlan {
        repo: &clone,
        branch: BRANCH,
        base: "main",
    };
    let into = world.dir.path().join("second");
    let facts = make_copy(&plan, &into, None).unwrap();
    assert_eq!(facts.code_start, tip);
    assert_eq!(
        std::fs::read_to_string(into.join("worktree/src/crane.txt")).unwrap(),
        "red\n"
    );
}

// --- the code branch

#[test]
fn commits_and_left_over_files_arrive() {
    let mut world = World::new();
    put(&world.code(), "src/crane.txt", "red\n");
    let committed = commit_all(&world.code(), "red");
    put(&world.code(), "src/new.txt", "new\n");
    put(&world.code(), "build/out.bin", "ignored");
    put(&world.code(), "src/.gitignore", "*.tmp\n");
    put(&world.code(), "src/a.tmp", "ignored");
    symlink("/etc/hostname", world.code().join("link")).unwrap();
    let run = world.code().join("run.sh");
    std::fs::write(&run, "#!/bin/sh\n").unwrap();
    std::fs::set_permissions(&run, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::remove_file(world.code().join(".gitignore")).unwrap();
    put(&world.code(), ".gitignore", "build/\n");

    let tip = moved(world.take_code());
    let repo = Repository::open(world.repo()).unwrap();
    assert_eq!(
        repo.refname_to_id(&format!("refs/heads/{BRANCH}")).unwrap(),
        Oid::from_str(&tip).unwrap()
    );
    let commit = repo.find_commit(Oid::from_str(&tip).unwrap()).unwrap();
    assert_eq!(commit.parent_id(0).unwrap(), committed);
    assert_eq!(commit.author().email().unwrap(), AUTHOR.1);
    assert!(world.tree_path(&tip, "src/new.txt").is_some());
    assert!(world.tree_path(&tip, "build").is_none());
    assert!(world.tree_path(&tip, "src/a.tmp").is_none());
    assert_eq!(world.tree_path(&tip, "run.sh").unwrap().1, 0o100755);
    let (link, mode) = world.tree_path(&tip, "link").unwrap();
    assert_eq!(mode, 0o120000);
    assert_eq!(repo.find_blob(link).unwrap().content(), b"/etc/hostname");

    world.go_on();
    assert_eq!(world.facts.code_start, tip);
    assert!(world.changed(&world.code()).is_empty());
    assert_eq!(world.of_code("src/a.tmp"), "ignored");
    assert_eq!(world.take_code(), Taken::Unchanged);
}

/// Instruction files of AI tools are written into the copy and hidden there
/// only. They stay with the copy.
#[test]
fn files_hidden_in_the_copy_alone_are_readable_there_and_stay_there() {
    let mut world = World::new();
    let hidden = [
        "AGENTS.md",
        ".claude/CLAUDE.md",
        ".agents/skills/joy/SKILL.md",
    ];
    put(
        &world.code(),
        ".git/info/exclude",
        "/AGENTS.md\n/.claude/\n/.agents/\n",
    );
    for file in hidden {
        put(&world.code(), file, "how to work here\n");
    }
    assert_eq!(world.take_code(), Taken::Unchanged);
    world.facts = world.make(Some(&world.facts)).unwrap();
    for file in hidden {
        let meta = std::fs::metadata(world.code().join(file)).unwrap();
        assert_eq!(meta.permissions().mode() & 0o400, 0o400);
    }

    put(&world.code(), "src/new.txt", "new\n");
    let tip = moved(world.take_code());
    assert!(world.tree_path(&tip, "src/new.txt").is_some());
    for top in ["AGENTS.md", ".claude", ".agents"] {
        assert!(world.tree_path(&tip, top).is_none(), "{top}");
    }

    let world = World::new();
    std::fs::remove_file(world.code().join(".git/info/exclude")).ok();
    std::fs::create_dir_all(world.code().join(".git/info")).unwrap();
    symlink("/etc/passwd", world.code().join(".git/info/exclude")).unwrap();
    assert_eq!(world.take_code(), Taken::Unchanged);
}

#[test]
fn a_second_round_builds_on_the_first() {
    let mut world = World::new();
    put(&world.code(), "one.txt", "1");
    let one = commit_all(&world.code(), "one");
    assert_eq!(moved(world.take_code()), one.to_string());
    world.facts.code_start = one.to_string();
    world.facts = world.make(Some(&world.facts)).unwrap();
    put(&world.code(), "two.txt", "2");
    let two = commit_all(&world.code(), "two");
    assert_eq!(moved(world.take_code()), two.to_string());
}

#[test]
fn a_copy_makes_the_branch_and_an_unchanged_one_no_commit() {
    let world = World::new();
    assert_eq!(world.take_code(), Taken::Unchanged);
    let repo = Repository::open(world.repo()).unwrap();
    let tip = repo.refname_to_id(&format!("refs/heads/{BRANCH}")).unwrap();
    assert_eq!(tip.to_string(), world.facts.code_start);
}

#[test]
fn item_state_in_a_commit_is_left_out_and_the_rest_arrives() {
    for path in [OTHER_FILE, ".JOY/project.yaml"] {
        let world = World::new();
        put(&world.code(), "one.txt", "1");
        let one = commit_all(&world.code(), "one");
        put(&world.code(), path, "id: RD-0004-75\n");
        commit_all(&world.code(), "only state");
        put(&world.code(), path, "id: RD-0004-76\n");
        put(&world.code(), "two.txt", "2");
        commit_all(&world.code(), "two");
        let took = world.take_code_with();
        assert_eq!(took.left_out, [path]);
        let tip = moved(took.taken);
        let repo = Repository::open(world.repo()).unwrap();
        let two = repo.find_commit(Oid::from_str(&tip).unwrap()).unwrap();
        assert_eq!(two.message().unwrap(), "two");
        assert_eq!(two.author().email().unwrap(), "tool@example.com");
        assert_eq!(two.parent_id(0).unwrap(), one);
        assert!(world.tree_path(&tip, "two.txt").is_some());
        assert_eq!(
            world.tree_path(&tip, ".joy"),
            world.tree_path(&world.facts.code_start, ".joy")
        );
        assert!(world.tree_path(&tip, ".JOY").is_none());

        put(&world.code(), "build/out", "kept");
        let mut world = world;
        world.go_on();
        assert_eq!(world.of_code("build/out"), "kept");
        assert_eq!(world.tip_of(&world.code(), BRANCH), tip);
        assert!(world.changed(&world.code()).is_empty());
        assert_eq!(world.take_code(), Taken::Unchanged);
        put(&world.code(), "three.txt", "3");
        let three = commit_all(&world.code(), "three");
        assert_eq!(moved(world.take_code()), three.to_string());
    }
}

#[test]
fn a_merge_of_a_branch_of_the_project_keeps_what_that_branch_has() {
    let world = World::new();
    put(
        &world.repo(),
        OTHER_FILE,
        &START[4].1.replace("new", "open"),
    );
    let main = commit_all(&world.repo(), "meanwhile");
    std::fs::remove_dir_all(world.code()).unwrap();
    let facts = world.make(Some(&world.facts)).unwrap();
    let world = World { facts, ..world };
    put(&world.code(), "one.txt", "1");
    let one = commit_all(&world.code(), "one");
    let copy = Repository::open(world.code()).unwrap();
    let [one, main] = [one, main].map(|id| copy.find_commit(id).unwrap());
    let mut index = copy.merge_commits(&one, &main, None).unwrap();
    let tree = copy.find_tree(index.write_tree_to(&copy).unwrap()).unwrap();
    let who = Signature::now("Tool", "tool@example.com").unwrap();
    let merge = copy
        .commit(Some("HEAD"), &who, &who, "merge", &tree, &[&one, &main])
        .unwrap();
    copy.checkout_head(Some(git2::build::CheckoutBuilder::new().force()))
        .unwrap();
    assert_eq!(moved(world.take_code()), merge.to_string());
}

/// Merges `main` into the branch of the job, with the item state `of` gives.
fn merge_main(world: &World, main: Oid, of: impl Fn(&Repository, &Commit, &Commit) -> Oid) -> Oid {
    let copy = Repository::open(world.code()).unwrap();
    let job = copy.head().unwrap().peel_to_commit().unwrap();
    let main = copy.find_commit(main).unwrap();
    let tree = copy.find_tree(of(&copy, &job, &main)).unwrap();
    let who = Signature::now("Tool", "tool@example.com").unwrap();
    copy.commit(Some("HEAD"), &who, &who, "merge", &tree, &[&job, &main])
        .unwrap()
}

fn merged_by_git(copy: &Repository, job: &Commit, main: &Commit) -> Oid {
    let mut index = copy.merge_commits(job, main, None).unwrap();
    index.write_tree_to(copy).unwrap()
}

fn with_state_of_the_job(copy: &Repository, job: &Commit, main: &Commit) -> Oid {
    let merged = copy.find_tree(merged_by_git(copy, job, main)).unwrap();
    with_joy_of(copy, &merged, &job.tree().unwrap())
        .unwrap_or_else(|e| panic!("{}", e.into_error()))
        .id()
}

#[test]
fn a_merge_gets_the_item_state_of_the_project() {
    let ways: [fn(&Repository, &Commit, &Commit) -> Oid; 2] =
        [merged_by_git, with_state_of_the_job];
    for (job_changes_state, way) in [(true, ways[0]), (true, ways[1]), (false, ways[1])] {
        let world = World::new();
        let text = START[4].1.replace("status: new", "status: open");
        assert_ne!(text, START[4].1);
        put(&world.repo(), OTHER_FILE, &text);
        put(&world.repo(), "main.txt", "m");
        let main = commit_all(&world.repo(), "meanwhile");
        let copy = Repository::open(world.code()).unwrap();
        let project = world.repo();
        let mut remote = copy.remote_anonymous(project.to_str().unwrap()).unwrap();
        remote.fetch(&["refs/heads/main"], None, None).unwrap();
        put(&world.code(), "one.txt", "1");
        if job_changes_state {
            put(&world.code(), TASK_FILE, "id: RD-0003-04\n");
        }
        commit_all(&world.code(), "one");
        merge_main(&world, main, way);
        copy.checkout_head(Some(git2::build::CheckoutBuilder::new().force()))
            .unwrap();

        let took = world.take_code_with();
        let tip = moved(took.taken);
        assert!(!took.left_out.is_empty());
        assert_eq!(
            world.tree_path(&tip, ".joy"),
            world.tree_path(&main.to_string(), ".joy")
        );
        for path in ["one.txt", "main.txt"] {
            assert!(world.tree_path(&tip, path).is_some(), "{path}");
        }
        assert_eq!(
            forge::branch_touches_joy(&world.repo(), BRANCH).unwrap(),
            None
        );
    }
}

#[test]
fn a_merge_of_two_lines_of_the_project_has_the_item_state_of_both() {
    let world = World::new();
    let changed = |text: &str, to: &str| text.replace("status: new", to);
    let repo = Repository::open(world.repo()).unwrap();
    let start = repo.head().unwrap().peel_to_commit().unwrap();
    put(
        &world.repo(),
        OTHER_FILE,
        &changed(START[4].1, "status: open"),
    );
    let main = commit_all(&world.repo(), "meanwhile");
    repo.branch("release", &start, false).unwrap();
    repo.set_head("refs/heads/release").unwrap();
    repo.checkout_head(Some(git2::build::CheckoutBuilder::new().force()))
        .unwrap();
    put(
        &world.repo(),
        TASK_FILE,
        &changed(START[3].1, "status: open"),
    );
    let release = commit_all(&world.repo(), "release");
    repo.set_head("refs/heads/main").unwrap();
    repo.checkout_head(Some(git2::build::CheckoutBuilder::new().force()))
        .unwrap();
    let copy = Repository::open(world.code()).unwrap();
    let project = world.repo();
    let mut remote = copy.remote_anonymous(project.to_str().unwrap()).unwrap();
    remote
        .fetch(&["refs/heads/main", "refs/heads/release"], None, None)
        .unwrap();
    put(&world.code(), "one.txt", "1");
    put(&world.code(), CHILD_FILE, "id: RD-0002-79\n");
    commit_all(&world.code(), "one");
    merge_main(&world, main, merged_by_git);
    merge_main(&world, release, merged_by_git);
    copy.checkout_head(Some(git2::build::CheckoutBuilder::new().force()))
        .unwrap();

    let took = world.take_code_with();
    let tip = moved(took.taken);
    assert_eq!(took.left_out, [CHILD_FILE]);
    for (path, of) in [
        (OTHER_FILE, main),
        (TASK_FILE, release),
        (CHILD_FILE, start.id()),
    ] {
        assert_eq!(
            world.tree_path(&tip, path),
            world.tree_path(&of.to_string(), path),
            "{path}"
        );
    }
}

#[test]
fn item_state_left_over_in_the_code_is_left_out() {
    let world = World::new();
    put(&world.code(), OTHER_FILE, "id: RD-0004-75\n");
    std::fs::remove_file(world.code().join(TASK_FILE)).unwrap();
    let took = world.take_code_with();
    assert_eq!(took.taken, Taken::Unchanged);
    assert_eq!(took.left_out, [TASK_FILE, OTHER_FILE]);
    let mut world = world;
    world.go_on();
    assert!(world.changed(&world.code()).is_empty());
    assert_eq!(world.take_code(), Taken::Unchanged);
}

#[test]
fn a_branch_without_its_start_commit_is_refused() {
    let world = World::new();
    let repo = Repository::open(world.code()).unwrap();
    let tree = repo.head().unwrap().peel_to_tree().unwrap();
    let who = Signature::now("Tool", "tool@example.com").unwrap();
    let root = repo.commit(None, &who, &who, "root", &tree, &[]).unwrap();
    repo.reference(&format!("refs/heads/{BRANCH}"), root, true, "x")
        .unwrap();
    assert!(world.refuses_code().contains("started from"));
}

#[test]
fn a_branch_that_moved_in_the_project_is_refused() {
    let world = World::new();
    let repo = Repository::open(world.repo()).unwrap();
    let head = repo.head().unwrap().peel_to_commit().unwrap();
    let who = Signature::now("Anna", "anna@example.com").unwrap();
    let tree = head.tree().unwrap();
    repo.commit(
        Some(&format!("refs/heads/{BRANCH}")),
        &who,
        &who,
        "x",
        &tree,
        &[&head],
    )
    .unwrap();
    put(&world.code(), "one.txt", "1");
    assert!(world.refuses_code().contains("moved"));
}

#[test]
fn a_tip_in_packed_refs_is_found() {
    let world = World::new();
    put(&world.code(), "one.txt", "1");
    let one = commit_all(&world.code(), "one");
    std::fs::remove_dir_all(world.code().join(".git/refs/heads")).unwrap();
    put(
        &world.code(),
        ".git/packed-refs",
        &format!("# pack-refs with: peeled fully-peeled sorted \n{one} refs/heads/{BRANCH}\n"),
    );
    assert_eq!(moved(world.take_code()), one.to_string());
}

#[test]
fn a_git_file_or_link_in_place_of_the_repository_is_refused() {
    let world = World::new();
    let away = world.dir.path().join("away");
    std::fs::rename(world.code().join(".git"), &away).unwrap();
    std::fs::write(
        world.code().join(".git"),
        format!("gitdir: {}\n", away.display()),
    )
    .unwrap();
    world.refuses_code();
    std::fs::remove_file(world.code().join(".git")).unwrap();
    symlink(&away, world.code().join(".git")).unwrap();
    world.refuses_code();
}

#[test]
fn a_link_in_place_of_a_part_of_the_copy_is_not_followed() {
    for part in [CODE, ITEMS] {
        let world = World::new();
        put(&world.code(), "one.txt", "1");
        world.work(CHILD_FILE, ROUND_CHILD);
        let away = world.dir.path().join("away");
        std::fs::rename(world.copy().join(part), &away).unwrap();
        symlink(&away, world.copy().join(part)).unwrap();
        if part == CODE {
            world.refuses_code();
        } else {
            world.leaves_out("joywork/.joy");
        }
    }
}

#[test]
fn a_link_in_place_of_a_branch_file_or_the_objects_is_refused() {
    let world = World::new();
    let branch = world.code().join(".git/refs/heads").join(BRANCH);
    let elsewhere = world.dir.path().join("tip");
    std::fs::rename(&branch, &elsewhere).unwrap();
    symlink(&elsewhere, &branch).unwrap();
    world.refuses_code();

    let world = World::new();
    let objects = world.code().join(".git/objects");
    let elsewhere = world.dir.path().join("objects");
    std::fs::rename(&objects, &elsewhere).unwrap();
    symlink(&elsewhere, &objects).unwrap();
    world.refuses_code();
}

#[test]
fn objects_of_the_project_are_not_reached_through_alternates() {
    let world = World::new();
    let secret = {
        let repo = Repository::open(world.repo()).unwrap();
        repo.blob(b"of another branch\n").unwrap()
    };
    let objects = world.repo().join(".git/objects");
    put(
        &world.code(),
        ".git/objects/info/alternates",
        &format!("{}\n", objects.display()),
    );
    let copy = Repository::open(world.code()).unwrap();
    let head = copy.head().unwrap().peel_to_commit().unwrap();
    let tree = head.tree().unwrap();
    let mut builder = copy.treebuilder(Some(&tree)).unwrap();
    builder.insert("secret.txt", secret, 0o100644).unwrap();
    let tree = copy.find_tree(builder.write().unwrap()).unwrap();
    let who = Signature::now("Tool", "tool@example.com").unwrap();
    copy.commit(Some("HEAD"), &who, &who, "x", &tree, &[&head])
        .unwrap();
    assert_eq!(world.refuses_code(), "objects are missing");
}

#[test]
fn config_and_hooks_of_the_copy_have_no_effect() {
    let world = World::new();
    let mark = world.dir.path().join("mark");
    let hook = format!("#!/bin/sh\ntouch {}\n", mark.display());
    for name in ["pre-commit", "post-checkout", "reference-transaction"] {
        put(&world.code(), &format!(".git/hooks/{name}"), &hook);
        let hook = world.code().join(".git/hooks").join(name);
        std::fs::set_permissions(hook, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    put(
        &world.code(),
        ".git/config",
        &format!(
            "[core]\n\tworktree = /\n\tfsmonitor = touch {0}\n[include]\n\tpath = /nowhere\n",
            mark.display()
        ),
    );
    put(&world.code(), "one.txt", "1");
    moved(world.take_code());
    assert!(!mark.exists());
}

#[test]
fn a_pipe_is_left_out_and_does_not_hang() {
    let world = World::new();
    for at in [world.code(), world.code().join(".git/objects/pack")] {
        std::fs::create_dir_all(&at).unwrap();
        let pipe = at.join("pack-0123456789012345678901234567890123456789.pack");
        let made = joy_test_env::command("mkfifo").arg(&pipe).status().unwrap();
        assert!(made.success());
    }
    assert_eq!(world.take_code(), Taken::Unchanged);
    let pipe = world.items().join(".joy/items/pipe.yaml");
    assert!(joy_test_env::command("mkfifo")
        .arg(&pipe)
        .status()
        .unwrap()
        .success());
    world.leaves_out(".joy/items/pipe.yaml");
}

#[test]
fn the_index_of_a_foreign_pack_is_not_used() {
    let world = World::new();
    put(&world.code(), "one.txt", "1");
    let one = commit_all(&world.code(), "one");
    let packs = world.code().join(".git/objects/pack");
    let copy = Repository::open(world.code()).unwrap();
    let mut pack = copy.packbuilder().unwrap();
    pack.insert_recursive(one, None).unwrap();
    pack.write(&packs, 0o644).unwrap();
    let id = one.to_string();
    let loose = world.code().join(".git/objects").join(&id[..2]);
    std::fs::remove_file(loose.join(&id[2..])).unwrap();
    let mut seen = 0;
    for entry in std::fs::read_dir(&packs).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_some_and(|e| e == "idx") {
            std::fs::remove_file(&path).unwrap();
            std::fs::write(&path, "forged").unwrap();
            seen += 1;
        }
    }
    assert!(seen > 0);
    assert_eq!(moved(world.take_code()), one.to_string());
}

#[test]
fn a_damaged_pack_or_object_is_refused() {
    let world = World::new();
    put(
        &world.code(),
        ".git/objects/pack/pack-0123456789012345678901234567890123456789.pack",
        "PACK no pack at all",
    );
    world.refuses_code();

    let world = World::new();
    put(&world.code(), "one.txt", "1");
    commit_all(&world.code(), "one");
    let blob = Oid::hash_object(git2::ObjectType::Blob, b"1")
        .unwrap()
        .to_string();
    let other = Oid::hash_object(git2::ObjectType::Blob, b"2")
        .unwrap()
        .to_string();
    let objects = world.code().join(".git/objects");
    std::fs::create_dir_all(objects.join(&other[..2])).unwrap();
    std::fs::copy(
        objects.join(&blob[..2]).join(&blob[2..]),
        objects.join(&other[..2]).join(&other[2..]),
    )
    .unwrap();
    assert_eq!(world.refuses_code(), "an object is damaged");
}

#[test]
fn a_file_under_an_external_filter_is_refused() {
    let world = World::new();
    put(&world.code(), ".gitattributes", "*.bin filter=lfs\n");
    put(&world.code(), "a.bin", "large");
    assert!(world.refuses_code().contains("filter"));
}

#[test]
fn a_nested_repository_gives_its_files_and_nothing_of_its_git() {
    let world = World::new();
    put(&world.code(), "inner/.git/config", "x");
    put(&world.code(), "inner/a.txt", "a");
    let tip = moved(world.take_code());
    assert!(world.tree_path(&tip, "inner/a.txt").is_some());
    assert!(world.tree_path(&tip, "inner/.git").is_none());
}

#[test]
fn directories_nested_too_deep_are_refused_and_removed() {
    let world = World::new();
    let mut at = world.code().join("deep");
    for _ in 0..200 {
        at = at.join("d");
    }
    std::fs::create_dir_all(&at).unwrap();
    std::fs::set_permissions(
        world.code().join("deep/d/d"),
        std::fs::Permissions::from_mode(0o000),
    )
    .unwrap();
    world.refuses_code();
    std::fs::set_permissions(
        world.code().join("deep/d/d"),
        std::fs::Permissions::from_mode(0o755),
    )
    .unwrap();
    assert!(world.refuses_code().contains("deep"));
    remove(&world.code()).unwrap_or_else(|e| panic!("{}", e.into_error()));
    assert!(!world.code().exists());
}

// --- a copy that goes on

#[test]
fn files_the_platform_committed_are_the_copys_own_and_ignored_ones_stay() {
    let mut world = World::new();
    put(&world.code(), "build/out", "kept");
    put(&world.code(), "src/new.txt", "new\n");
    std::fs::remove_file(world.code().join("src/crane.txt")).unwrap();
    std::fs::create_dir(world.code().join("empty")).unwrap();
    let tip = moved(world.take_code());
    world.go_on();
    assert_eq!(world.tip_of(&world.code(), BRANCH), tip);
    assert!(world.changed(&world.code()).is_empty());
    assert_eq!(world.of_code("build/out"), "kept");
    assert!(world.code().join("empty").exists());
    assert_eq!(world.take_code(), Taken::Unchanged);
}

#[test]
fn a_refused_result_stays_in_the_copy_and_can_be_put_right() {
    let mut world = World::new();
    put(&world.code(), "one.txt", "1");
    commit_all(&world.code(), "one");
    put(&world.code(), ".gitattributes", "*.bin filter=lfs\n");
    put(&world.code(), "a.bin", "large");
    world.refuses_code();
    world.go_on();
    assert_eq!(world.of_code("a.bin"), "large");
    std::fs::remove_file(world.code().join("a.bin")).unwrap();
    std::fs::remove_file(world.code().join(".gitattributes")).unwrap();
    let tip = moved(world.take_code());
    assert!(world.tree_path(&tip, "one.txt").is_some());
}

#[test]
fn a_branch_that_moved_comes_into_the_copy_beside_what_is_left_there() {
    let mut world = World::new();
    put(&world.code(), "build/out", "kept");
    put(&world.code(), "notes.txt", "left\n");
    let tip = world.push_to_branch("src/crane.txt", "green\n");
    world.go_on();
    assert_eq!(world.facts.code_start, tip);
    assert_eq!(world.tip_of(&world.code(), BRANCH), tip);
    assert_eq!(world.of_code("src/crane.txt"), "green\n");
    assert_eq!(world.of_code("build/out"), "kept");
    assert_eq!(world.changed(&world.code()), ["notes.txt"]);
    let tip = moved(world.take_code());
    assert!(world.tree_path(&tip, "notes.txt").is_some());
}

#[test]
fn what_both_changed_in_the_code_ends_the_setup_and_the_copy_stays() {
    let world = World::new();
    put(&world.code(), "src/crane.txt", "red\n");
    put(&world.code(), "notes.txt", "left\n");
    world.push_to_branch("src/crane.txt", "green\n");
    let error = world.make(Some(&world.facts)).unwrap_err().to_string();
    assert!(error.contains("src/crane.txt"), "{error}");
    assert_eq!(world.of_code("src/crane.txt"), "red\n");
    assert_eq!(world.of_code("notes.txt"), "left\n");

    let world = World::new();
    put(&world.code(), "one.txt", "1");
    let one = commit_all(&world.code(), "one").to_string();
    world.push_to_branch("src/crane.txt", "green\n");
    let error = world.make(Some(&world.facts)).unwrap_err().to_string();
    assert!(error.contains("not taken yet"), "{error}");
    assert_eq!(world.tip_of(&world.code(), BRANCH), one);
}

#[test]
fn files_and_directories_change_places_in_the_copy() {
    let mut world = World::new();
    world.push_to_branch("place", "a file\n");
    world.go_on();
    let repo = Repository::open(world.repo()).unwrap();
    let refname = format!("refs/heads/{BRANCH}");
    let commit = |change: &mut git2::build::TreeUpdateBuilder| {
        let tip = repo.find_reference(&refname).unwrap();
        let tip = tip.peel_to_commit().unwrap();
        let tree = change.create_updated(&repo, &tip.tree().unwrap()).unwrap();
        let tree = repo.find_tree(tree).unwrap();
        let who = Signature::now("Anna", "anna@example.com").unwrap();
        repo.commit(Some(&refname), &who, &who, "x", &tree, &[&tip])
            .unwrap();
    };
    let blob = repo.blob(b"run\n").unwrap();
    let mut change = git2::build::TreeUpdateBuilder::new();
    change.remove("place");
    commit(&mut change);
    let mut change = git2::build::TreeUpdateBuilder::new();
    change.upsert("place/run", blob, git2::FileMode::BlobExecutable);
    change.upsert("link", blob, git2::FileMode::Link);
    commit(&mut change);
    world.go_on();
    assert_eq!(world.of_code("place/run"), "run\n");
    let mode = std::fs::metadata(world.code().join("place/run")).unwrap();
    assert_eq!(mode.permissions().mode() & 0o111, 0o111);
    let link = std::fs::read_link(world.code().join("link")).unwrap();
    assert_eq!(link, Path::new("run\n"));
    assert!(world.changed(&world.code()).is_empty());

    let mut change = git2::build::TreeUpdateBuilder::new();
    change.remove("place/run");
    commit(&mut change);
    world.go_on();
    assert!(!world.code().join("place").exists());
    world.push_to_branch("place", "again\n");
    world.go_on();
    assert_eq!(world.of_code("place"), "again\n");
    assert!(world.changed(&world.code()).is_empty());
}

#[test]
fn a_copy_that_was_brought_along_can_be_brought_along_again() {
    let mut world = World::new();
    world.push_to_branch("place/run", "run\n");
    world.go_on();
    let before = world.facts.clone();
    let repo = Repository::open(world.repo()).unwrap();
    let refname = format!("refs/heads/{BRANCH}");
    let tip = repo.find_reference(&refname).unwrap();
    let tip = tip.peel_to_commit().unwrap();
    let blob = repo.blob(b"a file\n").unwrap();
    let mut change = git2::build::TreeUpdateBuilder::new();
    change.remove("place");
    change.upsert("other", blob, git2::FileMode::Blob);
    let tree = change.create_updated(&repo, &tip.tree().unwrap()).unwrap();
    let tree = repo.find_tree(tree).unwrap();
    let who = Signature::now("Anna", "anna@example.com").unwrap();
    repo.commit(Some(&refname), &who, &who, "x", &tree, &[&tip])
        .unwrap();
    world.push_to_branch("place", "a file\n");

    world.make(Some(&before)).unwrap();
    world.make(Some(&before)).unwrap();
    assert_eq!(world.of_code("place"), "a file\n");
    assert!(world.changed(&world.code()).is_empty());
}

#[test]
fn no_link_in_the_copy_is_written_through() {
    let outside = tempfile::tempdir().unwrap();
    put(outside.path(), "crane.txt", "precious\n");
    put(outside.path(), "index", "precious\n");

    let mut world = World::new();
    std::fs::remove_dir_all(world.code().join("src")).unwrap();
    symlink(outside.path(), world.code().join("src")).unwrap();
    let index = world.code().join(".git/index");
    std::fs::remove_file(&index).unwrap();
    symlink(outside.path().join("index"), &index).unwrap();
    world.push_to_branch("src/crane.txt", "green\n");
    let error = world.make(Some(&world.facts)).unwrap_err().to_string();
    assert!(error.contains("src"), "{error}");

    std::fs::remove_file(world.code().join("src")).unwrap();
    put(&world.code(), "src/crane.txt", "blue\n");
    world.go_on();
    assert!(!std::fs::symlink_metadata(&index).unwrap().is_symlink());
    for file in ["crane.txt", "index"] {
        let text = std::fs::read_to_string(outside.path().join(file)).unwrap();
        assert_eq!(text, "precious\n");
    }
}

#[test]
fn a_link_where_joy_writes_makes_that_part_anew_alone() {
    let mut world = World::new();
    put(&world.code(), "notes.txt", "kept");
    let outside = world.dir.path().join("outside");
    std::fs::create_dir(&outside).unwrap();
    let items = world.items().join(".joy/items");
    std::fs::remove_dir_all(&items).unwrap();
    symlink(&outside, &items).unwrap();
    world.go_on();
    assert!(world.items().join(TASK_FILE).exists());
    assert_eq!(std::fs::read_dir(&outside).unwrap().count(), 0);
    assert_eq!(world.of_code("notes.txt"), "kept");
}

/// A round that failed leaves its item changes; the record of it and answers
/// of people arrive meanwhile.
#[test]
fn item_changes_that_are_not_taken_yet_meet_those_of_the_project() {
    let mut world = World::new();
    work_an_ordinary_round(&world);
    put(&world.items(), "build/out", "kept");
    let answer = "comments:\n- author: anna@example.com\n  date: 2027-01-01T23:40:00Z\n  text: Blue\n\njob:\n";
    put(
        &world.repo(),
        JOB_FILE,
        &START[5].1.replace("job:\n", answer),
    );
    let text = START[3].1.replace("status: new", "status: open");
    assert_ne!(text, START[3].1);
    put(&world.repo(), TASK_FILE, &text);
    let other = START[4].1.replace("status: new", "status: open");
    put(&world.repo(), OTHER_FILE, &other);
    let now = commit_all(&world.repo(), "meanwhile").to_string();

    world.go_on();
    assert_eq!(world.tip_of(&world.items(), "main"), now);
    assert_eq!(world.of_items("build/out"), "kept");
    assert_eq!(world.of_items(OTHER_FILE), other);
    assert_eq!(world.of_items(CHILD_FILE), ROUND_CHILD);
    assert_eq!(world.of_items(LOG_FILE), ROUND_LOG);
    assert!(!world.items().join(TASK_FILE).exists());
    assert!(world.of_items(JOB_FILE).contains("text: Blue"));
    assert_eq!(world.of_items(".gitignore"), "more\n");

    moved(world.take());
    let texts: BTreeSet<_> = world.job().comments.into_iter().map(|c| c.text).collect();
    let wanted = ["Started the work", "Which colour?", "Blue"];
    assert_eq!(texts, wanted.map(String::from).into());
    let renamed: Item = serde_yaml_ng::from_str(&world.landed(TASK_RENAMED)).unwrap();
    let round: Item = serde_yaml_ng::from_str(ROUND_TASK).unwrap();
    assert_eq!(renamed.title, round.title);
}

#[test]
fn a_renamed_item_of_the_project_keeps_the_change_of_the_copy() {
    let mut world = World::new();
    let mine = START[3].1.replace("priority: ", "effort: 3\npriority: ");
    assert_ne!(mine, START[3].1);
    world.work(TASK_FILE, &mine);
    std::fs::remove_file(world.repo().join(TASK_FILE)).unwrap();
    let theirs = START[3].1.replace("title: ", "title: Now ");
    put(&world.repo(), TASK_RENAMED, &theirs);
    commit_all(&world.repo(), "renamed");
    world.go_on();
    assert!(!world.items().join(TASK_FILE).exists());
    let item: Item = serde_yaml_ng::from_str(&world.of_items(TASK_RENAMED)).unwrap();
    assert!(item.title.starts_with("Now "));
    assert_eq!(item.effort, Some(3));
}

#[test]
fn once_taken_what_was_left_out_goes_and_ignored_files_stay() {
    let world = World::new();
    work_an_ordinary_round(&world);
    world.work(OTHER_FILE, "id: RD-0004-75\n");
    world.work(".joy/extra/deep/a.yaml", "a: b\n");
    put(&world.items(), "build/out", "kept");
    let took = world.take_with();
    let tip = moved(took.taken);
    let start = renew_items(&world.repo(), &world.copy(), &world.facts).unwrap();
    assert_eq!(start, tip);
    assert_eq!(world.tip_of(&world.items(), "main"), tip);
    let changed = world.changed(&world.items());
    assert!(!changed.iter().any(|p| p.contains("items/")), "{changed:?}");
    assert!(!world.items().join(".joy/extra").exists());
    assert_eq!(world.of_items("build/out"), "kept");
    assert!(world.items().join(".joy/hooks/commit-msg").exists());
}

// --- item changes

#[test]
fn what_a_real_round_wrote_is_taken() {
    let world = World::new();
    work_an_ordinary_round(&world);
    let tip = moved(world.take());
    assert_eq!(world.landed(CHILD_FILE), ROUND_CHILD);
    assert_eq!(world.landed(TASK_RENAMED), ROUND_TASK);
    assert_eq!(world.landed(JOB_FILE), ROUND_JOB);
    assert_eq!(world.landed(LOG_FILE), ROUND_LOG);
    assert!(world.tree_path(&tip, TASK_FILE).is_none());
    assert!(world.tree_path(&tip, ".joy/hooks").is_none());
    assert_eq!(world.landed(".gitignore"), "build/\n");
    assert!(world.repo().join(TASK_RENAMED).exists());
    let repo = Repository::open(world.repo()).unwrap();
    assert!(repo
        .find_branch(&forge::jobwork_branch(JOB), git2::BranchType::Local)
        .is_err());
}

#[test]
fn an_untouched_copy_changes_nothing() {
    let world = World::new();
    assert_eq!(world.take(), Taken::Unchanged);
}

#[test]
fn of_the_own_job_only_comments_and_the_question_are_taken() {
    let world = World::new();
    world.work(
        JOB_FILE,
        &ROUND_JOB
            .replace("status: in-progress", "status: closed")
            .replace("title: Harbour work", "title: Mine")
            .replace(
                "interaction-level: autonomous",
                "interaction-level: proposing",
            )
            .replace(
                "  - RD-0003-04\n",
                "  - RD-0003-04\n  - RD-0004-75\n  budget:\n    max_cents: 999999\n",
            )
            .replace(
                "  feedback: awaited\n",
                "  feedback: awaited\n  result_branch: main\n",
            ),
    );
    let took = world.take_with();
    moved(took.taken);
    assert_eq!(took.left_out, [JOB_FILE]);
    assert_eq!(world.landed(JOB_FILE), ROUND_JOB);
}

#[test]
fn each_change_of_the_own_job_that_is_not_taken_is_left_out() {
    for (from, to) in [
        ("status: in-progress", "status: closed"),
        ("title: Harbour work", "title: Mine"),
        ("job:\n", "description: Mine\n\njob:\n"),
    ] {
        let world = World::new();
        world.change(JOB_FILE, from, to);
        world.leaves_out(JOB_FILE);
    }
    let world = World::new();
    let renamed = ".joy/jobs/RD-JOB-0001-23-mine.yaml";
    std::fs::rename(world.items().join(JOB_FILE), world.items().join(renamed)).unwrap();
    world.change(renamed, "title: Harbour work", "title: Mine");
    world.leaves_out(renamed);
}

#[test]
fn foreign_and_edited_comments_of_the_own_job_are_left_out() {
    let world = World::new();
    let first = ROUND_JOB.replace("  feedback: awaited\n", "");
    put(&world.repo(), JOB_FILE, &first);
    let start = commit_all(&world.repo(), "commented");
    let mut facts = world.make(Some(&world.facts)).unwrap();
    facts.items_start = start.to_string();
    let world = World { facts, ..world };
    world.change(JOB_FILE, "Which colour?", "Any colour?");
    world.change(
        JOB_FILE,
        "job:\n",
        "- author: anna@example.com\n  date: 2027-01-01T23:59:00Z\n  text: Blue\n\njob:\n  feedback: received\n",
    );
    world.leaves_out(JOB_FILE);
    world.change(
        JOB_FILE,
        "job:\n",
        "- author: claude\n  date: 2027-01-01T23:59:30Z\n  text: Done\n\njob:\n",
    );
    let took = world.take_with();
    moved(took.taken);
    assert_eq!(took.left_out, [JOB_FILE]);
    let job = world.job();
    let texts: Vec<_> = job.comments.iter().map(|c| c.text.as_str()).collect();
    assert_eq!(texts, ["Started the work", "Which colour?", "Done"]);
    assert_eq!(job.job.unwrap().feedback, None);
}

#[test]
fn a_changed_parent_does_not_widen_the_scope() {
    let world = World::new();
    world.change(
        OTHER_FILE,
        "type: task\n",
        "type: task\n\nparent: RD-0001-E9\n",
    );
    world.leaves_out(OTHER_FILE);
}

#[test]
fn what_is_no_part_of_the_job_is_left_out() {
    let task = START[3].1;
    let new = task
        .replace(TASK, "RD-0005-AA")
        .replace("type: task", "type: task\n\nparent: RD-0001-E9");
    let job = START[5].1.replace(JOB, "RD-JOB-0002-AB");
    for (path, text) in [
        (".joy/items/RD-0005-AA-new.yaml", new.as_str()),
        (".joy/jobs/RD-JOB-0002-AB-new.yaml", job.as_str()),
        (".joy/project.yaml", "format: 6\nname: Mine\n"),
        (".joy/members/m-aaaaaaaaaa.yaml", "a: b\n"),
        (".joy/items/readme.txt", "x"),
        (TASK_FILE, "no: item\n"),
        (TASK_FILE, START[4].1),
        (".joy/items/RD-0003-04-second.yaml", task),
        (".joy/jobs/RD-JOB-0001-23-second.yaml", START[5].1),
        (".joy/logs/2027-01-01.log", "x\n"),
    ] {
        let world = World::new();
        world.work(path, text);
        world.leaves_out(path);
    }
}

#[test]
fn a_file_over_the_limit_is_left_out_and_the_rest_arrives() {
    let huge = |path: PathBuf| {
        let file = std::fs::File::create(path).unwrap();
        file.set_len(17 << 30).unwrap();
    };
    let mut world = World::new();
    world.work(CHILD_FILE, ROUND_CHILD);
    huge(world.items().join(".joy/items/RD-0005-AA-new.yaml"));
    huge(world.items().join(OTHER_FILE));
    let took = world.take_with();
    moved(took.taken);
    assert_eq!(
        took.left_out,
        [OTHER_FILE, ".joy/items/RD-0005-AA-new.yaml"]
    );
    assert_eq!(world.landed(CHILD_FILE), ROUND_CHILD);
    renew_items(&world.repo(), &world.copy(), &world.facts).unwrap();
    assert_eq!(world.of_items(OTHER_FILE), START[4].1);

    put(&world.code(), "one.txt", "1");
    huge(world.code().join(OTHER_FILE));
    let took = world.take_code_with();
    moved(took.taken);
    assert_eq!(took.left_out, [OTHER_FILE]);
    world.go_on();
    assert_eq!(world.of_code(OTHER_FILE), START[4].1);
}

#[test]
fn a_taken_item_has_the_name_joy_gives_it() {
    for name in ["a: b", "CON ", "Oil-The-Big-Winch", "other"] {
        let world = World::new();
        world.work(&format!(".joy/items/RD-0003-04-{name}.yaml"), ROUND_TASK);
        std::fs::remove_file(world.items().join(TASK_FILE)).unwrap();
        let tip = moved(world.take());
        assert_eq!(world.landed(TASK_RENAMED), ROUND_TASK);
        assert!(world.tree_path(&tip, TASK_FILE).is_none());
        let items = world.tree_path(&tip, ".joy/items").unwrap().0;
        let repo = Repository::open(world.repo()).unwrap();
        assert_eq!(repo.find_tree(items).unwrap().len(), 4);
    }
    let world = World::new();
    std::fs::rename(
        world.items().join(TASK_FILE),
        world.items().join(".joy/items/RD-0003-04-a: b.yaml"),
    )
    .unwrap();
    assert_eq!(world.take(), Taken::Unchanged);

    for (name, lands) in [("oil-the-big-winch", TASK_RENAMED), ("a: b", TASK_FILE)] {
        let world = World::new();
        let sealed = "JOYCRYPT\u{1}\u{7}default";
        put(&world.repo(), TASK_FILE, &format!("{sealed} old"));
        commit_all(&world.repo(), "sealed");
        let facts = world.make(Some(&world.facts)).unwrap();
        let world = World { facts, ..world };
        world.work(&format!(".joy/items/RD-0003-04-{name}.yaml"), sealed);
        std::fs::remove_file(world.items().join(TASK_FILE)).unwrap();
        moved(world.take());
        assert_eq!(world.landed(lands), sealed);
    }
}

#[test]
fn a_link_is_not_opened_for_its_owner() {
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("target");
    std::fs::create_dir(&target).unwrap();
    std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o500)).unwrap();
    symlink(&target, dir.path().join("link")).unwrap();
    let here = Dir::open(dir.path()).unwrap();
    assert!(here.open_up(c"link").is_err());
    let mode = |path: &Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(&target), 0o500);
    here.open_up(c"target").unwrap();
    assert_eq!(mode(&target), 0o700);
}

#[test]
fn deleting_is_left_out() {
    for path in [TASK_FILE, OTHER_FILE, JOB_FILE] {
        let world = World::new();
        std::fs::remove_file(world.items().join(path)).unwrap();
        world.leaves_out(path);
    }
    let world = World::new();
    std::fs::remove_dir_all(world.items().join(".joy/jobs")).unwrap();
    world.leaves_out(".joy/jobs");
}

#[test]
fn a_link_in_place_of_an_item_is_left_out() {
    let world = World::new();
    let path = world.items().join(TASK_FILE);
    let elsewhere = world.dir.path().join("elsewhere.yaml");
    std::fs::rename(&path, &elsewhere).unwrap();
    symlink(&elsewhere, &path).unwrap();
    world.leaves_out(TASK_FILE);
}

#[test]
fn log_lines_that_are_not_the_jobs_own_are_left_out() {
    for line in [
        line(OTHER, "item.updated", TOOL),
        line("RD-0003", "item.updated", TOOL),
        line("auth", "auth.session_created", TOOL),
        line(TASK, "item.updated", "anna@example.com"),
        line(TASK, "item.updated", "claude2"),
        line(TASK, "item.invented", TOOL),
        line(OTHER, "guard.denied", "anna@example.com"),
        "- { at: \"2027-01-01T23:50:00.000Z\" }".to_string(),
        "no line".to_string(),
        line(TASK, "item.updated", TOOL).replace("2027-01-01T", "2026-01-01T"),
        line(TASK, "item.updated", TOOL).replace(" }", ", more: \"x\" }"),
        line(TASK, "item.updated", TOOL)
            .replace(" }", &format!(", details: \"{}\" }}", "x".repeat(70_000))),
        line(OTHER, "guard.denied", TOOL)
            .replace(" }", &format!(", details: \"{}\" }}", "x".repeat(70_000))),
    ] {
        let world = World::new();
        world.work(LOG_FILE, &log_with(&[&line]));
        world.leaves_out(LOG_FILE);
    }
}

#[test]
fn a_log_file_with_a_changed_old_line_is_left_out() {
    let world = World::new();
    put(&world.repo(), LOG_FILE, ROUND_LOG);
    commit_all(&world.repo(), "log");
    let facts = world.make(Some(&world.facts)).unwrap();
    let world = World { facts, ..world };
    world.change(LOG_FILE, "new -> in-progress", "new -> closed");
    world.leaves_out(LOG_FILE);
    let (head, rest) = ROUND_LOG.split_once("events:\n").unwrap();
    let rest = rest.split_once('\n').unwrap().1;
    world.work(LOG_FILE, &format!("{head}events:\n{rest}"));
    world.leaves_out(LOG_FILE);
    world.work(
        LOG_FILE,
        &format!("{ROUND_LOG}{}\n", line(TASK, "item.updated", TOOL)),
    );
    moved(world.take());
    assert!(world.landed(LOG_FILE).contains("events: 9 }"));
}

#[test]
fn a_log_file_is_rendered_anew() {
    let world = World::new();
    let forged = log_with(&[&line(TASK, "item.updated", TOOL)])
        .replace("branch: \"main\"", "branch: \"mine\"\nextra: 1");
    world.work(LOG_FILE, &forged);
    moved(world.take());
    let log = world.landed(LOG_FILE);
    assert!(log.starts_with("branch: \"main\"\nday: 2027-01-01\nchecksum: { value: "));
    assert!(log.contains("events: 1 }\nevents:\n"));
}

#[test]
fn foreign_changes_do_not_hold_back_the_jobs_own() {
    let world = World::new();
    work_an_ordinary_round(&world);
    world.work(OTHER_FILE, "id: RD-0004-75\n");
    world.work(".joy/project.yaml", "format: 6\nname: Mine\n");
    world.work(".joy/items/RD-0003-04-second.yaml", ROUND_TASK);
    std::fs::remove_file(world.items().join(START[1].0)).unwrap();
    let took = world.take_with();
    moved(took.taken);
    let left_out: BTreeSet<_> = took.left_out.iter().map(String::as_str).collect();
    let foreign = [
        OTHER_FILE,
        ".joy/project.yaml",
        ".joy/items/RD-0003-04-second.yaml",
        START[1].0,
    ];
    assert_eq!(left_out, foreign.into());
    assert_eq!(world.landed(TASK_RENAMED), ROUND_TASK);
    assert_eq!(world.landed(JOB_FILE), ROUND_JOB);
    assert_eq!(world.landed(LOG_FILE), ROUND_LOG);
    for (path, text) in [START[0], START[1], START[4]] {
        assert_eq!(world.landed(path), text);
    }
}

#[test]
fn denied_commands_are_left_out_and_the_rest_arrives() {
    for target in [OTHER, "RD-0005-62", "project"] {
        let world = World::new();
        work_an_ordinary_round(&world);
        let denied = line(target, "guard.denied", TOOL);
        world.work(LOG_FILE, &format!("{ROUND_LOG}{denied}\n"));
        moved(world.take());
        assert_eq!(world.landed(LOG_FILE), ROUND_LOG);
        assert_eq!(world.landed(CHILD_FILE), ROUND_CHILD);

        let world = World::new();
        work_an_ordinary_round(&world);
        let foreign = line(target, "guard.denied", "anna@example.com");
        world.work(LOG_FILE, &format!("{ROUND_LOG}{foreign}\n"));
        let took = world.take_with();
        moved(took.taken);
        assert_eq!(took.left_out, [LOG_FILE]);
        assert_eq!(world.landed(LOG_FILE), ROUND_LOG);
    }
}

#[test]
fn two_rounds_with_an_answer_between_land_once_each() {
    let world = World::new();
    work_an_ordinary_round(&world);
    let denied = line(OTHER, "guard.denied", TOOL);
    world.work(LOG_FILE, &format!("{ROUND_LOG}{denied}\n"));
    moved(world.take());
    let renewed = renew_items(&world.repo(), &world.copy(), &world.facts).unwrap();

    let answer = "- author: anna@example.com\n  date: 2027-01-01T23:55:00Z\n  text: Blue\n\njob:\n";
    let text = world
        .landed(JOB_FILE)
        .replace("job:\n", answer)
        .replace("feedback: awaited", "feedback: received");
    put(&world.repo(), JOB_FILE, &text);
    commit_all(&world.repo(), "answer");

    let known = CopyFacts {
        items_start: renewed,
        ..world.facts.clone()
    };
    let facts = world.make(Some(&known)).unwrap();
    let world = World { facts, ..world };
    let log = std::fs::read_to_string(world.items().join(LOG_FILE)).unwrap();
    assert_eq!(log, ROUND_LOG);
    world.change(
        JOB_FILE,
        "job:\n",
        "- author: claude\n  date: 2027-01-01T23:57:00Z\n  text: Painted blue\n\njob:\n",
    );
    let more = line(JOB, "comment.added", TOOL);
    world.work(LOG_FILE, &format!("{ROUND_LOG}{more}\n{denied}\n"));
    moved(world.take());
    let job = world.job();
    let texts: Vec<_> = job.comments.iter().map(|c| c.text.as_str()).collect();
    assert_eq!(
        texts,
        ["Started the work", "Which colour?", "Blue", "Painted blue"]
    );
    assert_eq!(job.job.unwrap().feedback, Some(JobFeedback::Received));
    let log = world.landed(LOG_FILE);
    assert!(!log.contains("guard.denied"));
    assert!(log.contains("events: 9 }"));
}

#[test]
fn taking_decides_again_what_a_check_had_allowed() {
    let world = World::new();
    world.work(CHILD_FILE, ROUND_CHILD);
    let scope = [EPIC.to_string(), TASK.to_string()];
    let rights = ItemRights {
        job: JOB,
        member: "claude",
        scope: &scope,
    };
    let (repo, copy) = (world.repo(), world.copy());
    let checked = check_items(&repo, &copy, &world.facts, &rights).unwrap();
    assert_eq!(checked, None);
    world.work(OTHER_FILE, "id: RD-0004-75\n");
    let took = take_items(&repo, &copy, &world.facts, &rights, AUTHOR, "items").unwrap();
    moved(took.taken);
    assert_eq!(took.left_out, [OTHER_FILE]);
    assert_eq!(world.landed(OTHER_FILE), START[4].1);
}

#[test]
fn changes_of_the_project_meanwhile_stay() {
    let world = World::new();
    work_an_ordinary_round(&world);
    let text = START[4].1.replace("status: new", "status: open");
    put(&world.repo(), OTHER_FILE, &text);
    commit_all(&world.repo(), "meanwhile");
    moved(world.take());
    assert_eq!(world.landed(OTHER_FILE), text);
    assert_eq!(world.landed(CHILD_FILE), ROUND_CHILD);
}
