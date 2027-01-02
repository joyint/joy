// Copyright (c) 2027 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! The instructions all AI tools share: what a fresh setup writes, how a
//! checkout of the former layout gets there, and what a reset takes away.

use std::collections::BTreeMap;
use std::path::Path;

use joy_ai::ai_setup::{
    apply_reset, configure_tool, is_tool_configured, is_tool_stale, plan_reset,
    untrack_gitignored_tool_files, update_gitignore,
};
use joy_core::init;
use joy_core::update::{before, changed_since};

const TOOLS: &[&str] = &["claude", "qwen", "vibe", "agy", "copilot"];
const START: &str = "<!-- joy:start -->";
const END: &str = "<!-- joy:end -->";
const ABOVE: &str = "# Our rules \n\n\n";
const BELOW: &str = "\n\n\n  Our last words";

/// The block as joy wrote it before, with the files of every tool in it.
const FORMER_GITIGNORE: &str = "### joy:start -- managed by joy, do not edit manually
.joy/config.yaml
.joy/chat-state.yaml
.joy/credentials.yaml
.joy/hooks/
.joy/project.defaults.yaml
.joy/logs/.lock
.joy/logs/*/*.tmp
.claude/
.qwen/
.vibe/
AGENTS.md
.agents/skills/joy/SKILL.md
.agents/skills/joy/setup.md
.agents/agents/joy-conceiver/agent.md
.agents/agents/joy-planner/agent.md
.agents/agents/joy-designer/agent.md
.agents/agents/joy-implementer/agent.md
.agents/agents/joy-tester/agent.md
.agents/agents/joy-reviewer/agent.md
.agents/agents/joy-documenter/agent.md
.github/copilot-instructions.md
.github/copilot/
.github/agents/
.github/skills/
.github/prompts/
### joy:end
";

fn project(members: &[&str]) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let repo = git2::Repository::init(root).unwrap();
    let mut config = repo.config().unwrap();
    config.set_str("user.name", "Dev").unwrap();
    config.set_str("user.email", "dev@example.com").unwrap();
    let mut yaml = String::from(
        "name: Test\ncreated: 2026-01-01T00:00:00Z\nmembers:\n  dev@example.com:\n    capabilities: all\n",
    );
    for member in members {
        yaml.push_str(&format!("  {member}:\n    capabilities: all\n"));
    }
    write(root, ".joy/project.yaml", &yaml);
    dir
}

fn write(root: &Path, path: &str, content: &str) {
    let full = root.join(path);
    std::fs::create_dir_all(full.parent().unwrap()).unwrap();
    std::fs::write(full, content).unwrap();
}

fn read(root: &Path, path: &str) -> String {
    std::fs::read_to_string(root.join(path)).unwrap()
}

/// The instruction file of a tool in the former layout.
fn former_file(tool: &str) -> &'static str {
    match tool {
        "claude" => ".claude/CLAUDE.md",
        "qwen" => ".qwen/QWEN.md",
        "copilot" => ".github/copilot-instructions.md",
        _ => "AGENTS.md",
    }
}

fn former_layout(root: &Path, tool: &str, above: &str, below: &str) {
    let old = "## Joy Integration\n\nformer instructions";
    write(
        root,
        former_file(tool),
        &format!("{above}{START}\n{old}\n{END}{below}"),
    );
    let (skill, agent) = match tool {
        "claude" => (".claude/skills/joy", ".claude/agents/implementer.md"),
        "qwen" => (".qwen/skills/joy", ".qwen/agents/implementer.md"),
        "vibe" => (".vibe/skills/joy", ".vibe/agents/implementer.toml"),
        "agy" => (
            ".agents/skills/joy",
            ".agents/agents/joy-implementer/agent.md",
        ),
        _ => (".github/skills/joy", ".github/agents/implementer.agent.md"),
    };
    write(root, &format!("{skill}/SKILL.md"), "former skill\n");
    write(root, &format!("{skill}/setup.md"), "former setup\n");
    write(root, agent, "former agent\n");
    if tool == "copilot" {
        write(
            root,
            ".github/copilot/settings.json",
            "{\n  \"allowTools\": [\n    \"shell(joy:*)\",\n    \"shell(jyn:*)\"\n  ]\n}\n",
        );
    }
}

/// What `joy update` does with the configured tools.
fn refresh(root: &Path) -> bool {
    init::ensure_gitignore(root).unwrap();
    let mut changed = false;
    for tool in TOOLS {
        if is_tool_configured(root, tool) {
            changed |= configure_tool(root, tool, &mut |_| {}).unwrap();
            update_gitignore(root, &[]).unwrap();
        }
    }
    changed
}

fn set_up(root: &Path, tools: &[&str]) {
    for tool in tools {
        configure_tool(root, tool, &mut |_| {}).unwrap();
    }
    update_gitignore(root, &[]).unwrap();
    untrack_gitignored_tool_files(root);
}

/// Every file of the checkout but git's own, and the clone's exclude file.
fn files(root: &Path) -> BTreeMap<String, String> {
    fn walk(root: &Path, dir: &Path, out: &mut BTreeMap<String, String>) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            let rel = path.strip_prefix(root).unwrap();
            let rel = rel.to_str().unwrap().replace('\\', "/");
            if rel == ".git" || rel == ".joy" {
                continue;
            }
            if path.is_dir() {
                out.insert(format!("{rel}/"), String::new());
                walk(root, &path, out);
            } else {
                out.insert(rel, std::fs::read_to_string(&path).unwrap());
            }
        }
    }
    let mut out = BTreeMap::new();
    walk(root, root, &mut out);
    out.insert("exclude".into(), read(root, ".git/info/exclude"));
    out
}

fn blocks(root: &Path) -> Vec<String> {
    files(root)
        .into_iter()
        .filter(|(_, text)| text.contains(START))
        .map(|(path, _)| path)
        .collect()
}

fn untracked(root: &Path) -> Vec<String> {
    let repo = git2::Repository::open(root).unwrap();
    let mut opts = git2::StatusOptions::new();
    opts.include_untracked(true).recurse_untracked_dirs(true);
    let statuses = repo.statuses(Some(&mut opts)).unwrap();
    statuses
        .iter()
        .filter(|e| e.status().contains(git2::Status::WT_NEW))
        .map(|e| e.path().unwrap().to_string())
        .filter(|path| !path.starts_with(".joy/") && path != ".gitignore")
        .collect()
}

fn commit(root: &Path, paths: &[&str]) {
    let repo = git2::Repository::open(root).unwrap();
    let mut index = repo.index().unwrap();
    for path in paths {
        index.add_path(Path::new(path)).unwrap();
    }
    index.write().unwrap();
    let tree = repo.find_tree(index.write_tree().unwrap()).unwrap();
    let who = git2::Signature::now("Dev", "dev@example.com").unwrap();
    repo.commit(Some("HEAD"), &who, &who, "seed", &tree, &[])
        .unwrap();
}

fn tool_sets() -> Vec<Vec<&'static str>> {
    let mut sets: Vec<Vec<&str>> = TOOLS.iter().map(|tool| vec![*tool]).collect();
    sets.push(TOOLS.to_vec());
    sets
}

#[test]
fn a_fresh_setup_writes_the_instructions_once_for_every_tool() {
    for tools in tool_sets() {
        let dir = project(&tools);
        let root = dir.path();
        set_up(root, &tools);

        let claude = tools.contains(&"claude");
        let mut expected = vec!["AGENTS.md"];
        if claude {
            expected.insert(0, ".claude/CLAUDE.md");
            assert_eq!(
                read(root, ".claude/CLAUDE.md"),
                format!("{START}\n@../AGENTS.md\n{END}\n")
            );
        }
        expected.sort();
        let mut found = blocks(root);
        found.sort();
        assert_eq!(found, expected, "{tools:?}");
        assert!(read(root, "AGENTS.md").contains("data.session_env"));

        let skills: Vec<String> = files(root)
            .into_keys()
            .filter(|path| path.ends_with("SKILL.md"))
            .collect();
        let mut wanted = Vec::new();
        if tools != ["claude"] {
            wanted.push(".agents/skills/joy/SKILL.md");
        }
        if claude {
            wanted.push(".claude/skills/joy/SKILL.md");
        }
        assert_eq!(skills, wanted, "{tools:?}");
        for tool in TOOLS {
            assert_eq!(
                is_tool_configured(root, tool),
                tools.contains(tool),
                "{tool}"
            );
        }
        assert!(untracked(root).is_empty(), "{tools:?}");
    }
}

#[test]
fn an_update_of_the_former_layout_gives_what_a_fresh_setup_gives() {
    for tools in tool_sets() {
        for own in ["", "# Our rules\n"] {
            let old = project(&tools);
            write(old.path(), ".gitignore", FORMER_GITIGNORE);
            let fresh = project(&tools);
            for tool in &tools {
                let above = if own.is_empty() {
                    String::new()
                } else {
                    format!("{own}\n")
                };
                former_layout(old.path(), tool, &above, "");
                if !own.is_empty() {
                    write(fresh.path(), former_file(tool), own);
                }
                assert!(is_tool_configured(old.path(), tool), "{tool}");
                assert!(is_tool_stale(old.path(), tool, tool).unwrap(), "{tool}");
            }

            assert!(refresh(old.path()));
            set_up(fresh.path(), &tools);
            assert_eq!(files(old.path()), files(fresh.path()), "{tools:?} {own:?}");

            let after = files(old.path());
            for tool in &tools {
                assert!(!is_tool_stale(old.path(), tool, tool).unwrap(), "{tool}");
            }
            assert!(!refresh(old.path()), "{tools:?}");
            assert_eq!(files(old.path()), after);
        }
    }
}

#[test]
fn own_text_around_every_block_stays_byte_for_byte() {
    for tools in tool_sets() {
        for (above, below) in [
            (ABOVE.to_string(), BELOW.to_string()),
            (ABOVE.replace('\n', "\r\n"), BELOW.replace('\n', "\r\n")),
        ] {
            let dir = project(&tools);
            let root = dir.path();
            for tool in &tools {
                former_layout(root, tool, &above, &below);
            }
            refresh(root);
            let without_block = format!("{above}{}", below.trim_start_matches('\r').split_at(1).1);
            for tool in &tools {
                let path = former_file(tool);
                let text = read(root, path);
                match *tool {
                    "qwen" | "copilot" => assert_eq!(text, without_block, "{path}"),
                    _ => {
                        assert!(text.starts_with(&format!("{above}{START}")), "{path}");
                        assert!(text.ends_with(&format!("{END}{below}")), "{path}");
                        assert_eq!(text.matches(START).count(), 1, "{path}");
                        assert!(!text.contains("former instructions"), "{path}");
                        if above.contains('\r') {
                            assert_eq!(
                                text.matches('\n').count(),
                                text.matches("\r\n").count(),
                                "{path}"
                            );
                        }
                    }
                }
            }

            let plan = plan_reset(root, None).unwrap();
            apply_reset(root, &plan, &mut |_| {}).unwrap();
            for tool in &tools {
                assert_eq!(read(root, former_file(tool)), without_block, "{tool}");
            }
            assert!(blocks(root).is_empty());
        }
    }
}

#[test]
fn a_setup_and_a_reset_leave_a_teams_own_files_as_they_were() {
    for own in ["# Ours\n", "no line end", "crlf\r\n\r\nmore\r\n"] {
        let dir = project(&[]);
        let root = dir.path();
        for path in ["AGENTS.md", ".claude/CLAUDE.md", ".qwen/QWEN.md"] {
            write(root, path, own);
        }
        write(root, ".github/copilot-instructions.md", own);
        write(root, ".claude/agents/ours.md", "ours");
        write(root, ".github/agents/ours.agent.md", "ours");
        write(root, ".github/prompts/ours.prompt.md", "ours");
        write(root, ".github/skills/ours/SKILL.md", "ours");
        write(root, ".agents/skills/ours/SKILL.md", "ours");
        let before = files(root);
        set_up(root, TOOLS);
        assert!(read(root, "AGENTS.md").starts_with(own));
        assert_eq!(read(root, ".qwen/QWEN.md"), own);
        assert_eq!(read(root, ".github/copilot-instructions.md"), own);

        let plan = plan_reset(root, None).unwrap();
        apply_reset(root, &plan, &mut |_| {}).unwrap();
        let mut after = files(root);
        for left in [
            ".gitignore",
            ".claude/settings.json",
            ".qwen/settings.json",
            ".vibe/",
            ".vibe/config.toml",
        ] {
            after.remove(left);
        }
        assert_eq!(after, before, "{own:?}");
    }
}

#[test]
fn a_broken_block_loses_no_text() {
    for broken in [
        format!("top\n{START}\nmiddle\nbottom\n"),
        format!("top\n{END}\nmiddle\nbottom\n"),
        format!("top\n{END}\nmiddle\n{START}\nbottom\n"),
    ] {
        let dir = project(TOOLS);
        let root = dir.path();
        for tool in TOOLS {
            former_layout(root, tool, "", "");
            write(root, former_file(tool), &broken);
        }
        refresh(root);
        assert!(!refresh(root), "{broken:?}");
        for path in ["AGENTS.md", ".claude/CLAUDE.md"] {
            assert!(read(root, path).starts_with(&broken), "{path}");
        }
        for path in [".qwen/QWEN.md", ".github/copilot-instructions.md"] {
            assert_eq!(read(root, path), broken, "{path}");
        }
        let plan = plan_reset(root, None).unwrap();
        apply_reset(root, &plan, &mut |_| {}).unwrap();
        for path in ["AGENTS.md", ".claude/CLAUDE.md"] {
            assert_eq!(read(root, path), broken, "{path}");
        }
    }
}

#[test]
fn a_reset_keeps_what_the_other_tools_read() {
    for last in TOOLS {
        let dir = project(&[]);
        let root = dir.path();
        set_up(root, TOOLS);
        for tool in TOOLS.iter().filter(|tool| *tool != last) {
            let plan = plan_reset(root, Some(tool)).unwrap();
            apply_reset(root, &plan, &mut |_| {}).unwrap();
            assert!(!is_tool_configured(root, tool), "{tool}");
            assert!(is_tool_configured(root, last), "{last}");
            assert!(!is_tool_stale(root, last, last).unwrap(), "{last}");
            assert!(root.join("AGENTS.md").is_file());
        }
        assert_eq!(
            root.join(".agents/skills/joy/SKILL.md").is_file(),
            *last != "claude"
        );
        let plan = plan_reset(root, Some(last)).unwrap();
        apply_reset(root, &plan, &mut |_| {}).unwrap();
        for path in ["AGENTS.md", ".agents", ".claude/CLAUDE.md", ".github"] {
            assert!(!root.join(path).exists(), "{last}: {path}");
        }
        assert!(!read(root, ".git/info/exclude").contains("AGENTS.md"));
    }
}

#[test]
fn a_reset_takes_the_former_layout_away_too() {
    for tool in TOOLS {
        let dir = project(&[]);
        let root = dir.path();
        former_layout(root, tool, "", "");
        let plan = plan_reset(root, Some(tool)).unwrap();
        apply_reset(root, &plan, &mut |_| {}).unwrap();
        assert!(!is_tool_configured(root, tool), "{tool}");
        let left: Vec<String> = files(root).into_keys().collect();
        assert_eq!(left, [".gitignore", "exclude"], "{tool}");
    }
}

#[test]
fn committed_instruction_files_stay_tracked() {
    let dir = project(TOOLS);
    let root = dir.path();
    for tool in TOOLS {
        former_layout(root, tool, "", "");
    }
    write(
        root,
        ".github/copilot-instructions.md",
        &format!("# Ours\n\n{START}\nformer\n{END}"),
    );
    write(root, ".gitignore", FORMER_GITIGNORE);
    commit(root, &["AGENTS.md", ".github/copilot-instructions.md"]);

    refresh(root);
    set_up(root, TOOLS);
    let index = git2::Repository::open(root).unwrap().index().unwrap();
    for path in ["AGENTS.md", ".github/copilot-instructions.md"] {
        assert!(index.get_path(Path::new(path), 0).is_some(), "{path}");
    }
    assert_eq!(read(root, ".github/copilot-instructions.md"), "# Ours\n");
}

#[test]
fn a_teams_own_agents_md_is_seen_by_git_and_a_generated_one_is_not() {
    let dir = project(&["vibe"]);
    let root = dir.path();
    set_up(root, &["vibe"]);
    assert!(!untracked(root).contains(&"AGENTS.md".to_string()));

    let generated = read(root, "AGENTS.md");
    write(root, "AGENTS.md", &format!("# Ours\n{generated}"));
    init::ensure_gitignore(root).unwrap();
    assert!(untracked(root).contains(&"AGENTS.md".to_string()));

    write(root, "AGENTS.md", &generated);
    init::ensure_gitignore(root).unwrap();
    assert!(!untracked(root).contains(&"AGENTS.md".to_string()));
}

#[test]
fn the_ignore_block_is_the_same_whatever_is_set_up() {
    let mut seen = Vec::new();
    for tools in tool_sets() {
        let dir = project(&["claude"]);
        write(dir.path(), ".gitignore", "target/  \n\n");
        set_up(dir.path(), &tools);
        seen.push(read(dir.path(), ".gitignore"));
    }
    assert!(seen.iter().all(|text| *text == seen[0]));
}

#[test]
fn the_former_ignore_block_is_replaced_and_the_lines_around_it_stay() {
    for eol in ["\n", "\r\n"] {
        let dir = project(&["claude"]);
        let root = dir.path();
        let above = "target/  \n\n\n# ours\n".replace('\n', eol);
        let below = "\n\n*.log\n!keep.log".replace('\n', eol);
        let former = FORMER_GITIGNORE.trim_end().replace('\n', eol);
        write(root, ".gitignore", &format!("{above}{former}{below}"));
        assert!(!init::gitignore_is_current(root));

        init::ensure_gitignore(root).unwrap();
        let text = read(root, ".gitignore");
        assert!(text.starts_with(&format!("{above}### joy:start")));
        assert!(text.ends_with(&format!("### joy:end{below}")));
        let lines: Vec<&str> = text.lines().collect();
        for gone in [
            "AGENTS.md",
            ".github/copilot-instructions.md",
            ".github/copilot/",
            ".github/skills/",
            ".github/prompts/",
        ] {
            assert!(!lines.contains(&gone), "{gone}");
        }
        assert!(init::gitignore_is_current(root));
        init::ensure_gitignore(root).unwrap();
        assert_eq!(read(root, ".gitignore"), text);
    }
}

#[test]
fn a_checkout_still_in_the_former_layout_shows_nothing_as_untracked() {
    let dir = project(TOOLS);
    let root = dir.path();
    for tool in TOOLS {
        former_layout(root, tool, "", "");
    }
    write(root, ".github/prompts/joy.prompt.md", "former prompt");
    init::ensure_gitignore(root).unwrap();
    assert!(untracked(root).is_empty(), "{:?}", untracked(root));
}

#[test]
fn a_file_the_former_block_hid_is_left_to_the_person() {
    let dir = project(TOOLS);
    let root = dir.path();
    write(root, ".gitignore", FORMER_GITIGNORE);
    for tool in TOOLS {
        former_layout(root, tool, "# Ours\n\n", "");
    }
    write(root, ".github/prompts/ours.prompt.md", "ours");
    commit(root, &[".gitignore", ".joy/project.yaml"]);

    let picture = before(root);
    refresh(root);
    let changed = changed_since(root, &picture);
    assert_eq!(changed.paths, [".gitignore"]);
    assert_eq!(
        changed.left,
        [
            ".github/copilot-instructions.md",
            ".github/prompts/ours.prompt.md",
            "AGENTS.md"
        ]
    );
}

#[test]
fn copilot_settings_keep_what_is_not_joys() {
    let dir = project(&[]);
    let root = dir.path();
    former_layout(root, "copilot", "", "");
    write(
        root,
        ".github/copilot/settings.json",
        "{\"allowTools\":[\"shell(joy:*)\",\"shell(jyn:*)\"],\"model\":\"x\"}",
    );
    refresh(root);
    assert_eq!(
        read(root, ".github/copilot/settings.json"),
        "{\n  \"model\": \"x\"\n}\n"
    );
}

#[cfg(unix)]
#[test]
fn one_file_under_both_names_keeps_the_instructions() {
    let dir = project(&[]);
    let root = dir.path();
    write(root, "AGENTS.md", "# Ours\n");
    std::fs::create_dir_all(root.join(".claude")).unwrap();
    std::os::unix::fs::symlink("../AGENTS.md", root.join(".claude/CLAUDE.md")).unwrap();
    set_up(root, &["claude"]);
    let text = read(root, ".claude/CLAUDE.md");
    assert!(text.contains("data.session_env") && !text.contains("@../AGENTS.md"));
    assert!(!is_tool_stale(root, "claude", "claude").unwrap());
}

#[cfg(unix)]
#[test]
fn a_link_to_the_shared_files_in_a_former_place_stays() {
    for (tool, link, target) in [
        ("qwen", ".qwen/QWEN.md", "../AGENTS.md"),
        ("copilot", ".github/copilot-instructions.md", "../AGENTS.md"),
        ("qwen", ".qwen/skills", "../.agents/skills"),
        ("qwen", ".qwen/skills/joy", "../../.agents/skills/joy"),
        ("vibe", ".vibe/skills", "../.agents/skills"),
        ("copilot", ".github/skills", "../.agents/skills"),
        ("qwen", ".qwen/QWEN.md", "../.claude/CLAUDE.md"),
        ("qwen", ".qwen/skills", "../.claude/skills"),
    ] {
        let dir = project(&[]);
        let root = dir.path();
        write(root, "AGENTS.md", "# Ours\n");
        std::fs::create_dir_all(root.join(link).parent().unwrap()).unwrap();
        std::os::unix::fs::symlink(target, root.join(link)).unwrap();
        for _ in 0..2 {
            set_up(root, &["claude", tool]);
            for tool in ["claude", tool] {
                assert!(!is_tool_stale(root, tool, tool).unwrap(), "{link}: {tool}");
            }
            let text = read(root, "AGENTS.md");
            assert!(text.starts_with("# Ours\n"), "{link}");
            assert!(text.contains("data.session_env"), "{link}");
            assert!(root.join(".agents/skills/joy/SKILL.md").is_file(), "{link}");
            assert!(root.join(link).is_symlink(), "{link}");
        }
    }
}

#[test]
fn a_project_below_the_top_of_its_repository_hides_its_own_file_only() {
    let dir = tempfile::tempdir().unwrap();
    git2::Repository::init(dir.path()).unwrap();
    let root = dir.path().join("apps/[one]");
    write(
        &root,
        ".joy/project.yaml",
        "name: Test\ncreated: 2026-01-01T00:00:00Z\n",
    );
    write(dir.path(), "AGENTS.md", "# Ours\n");
    set_up(&root, &["agy"]);
    let shown = untracked(dir.path());
    assert!(shown.contains(&"AGENTS.md".to_string()), "{shown:?}");
    assert!(
        !shown.contains(&"apps/[one]/AGENTS.md".to_string()),
        "{shown:?}"
    );
}
