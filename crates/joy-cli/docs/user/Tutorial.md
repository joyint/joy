# Joy Tutorial

A reference walk-through for terminal-native product management with Joy.

This tutorial covers a complete project setup, from `joy init` through encryption, AI delegation, and updates. Each chapter focuses on one verb (or small group of verbs) and shows the commands, expected output, and the decisions you typically make at that stage.

On Windows, call `joy.exe`, never a bare `joy`: in PowerShell a bare `joy` opens the Windows Game Controllers panel (`joy.cpl`).

## Contents

- [TL;DR](#tldr)
- [1. Initializing a Project](#1-initializing-a-project) - `init`
- [2. Creating Items](#2-creating-items) - `add`
- [3. Listing, Searching, and Showing Items](#3-listing-searching-and-showing-items) - `ls`, `show`, `find`
- [4. Dependencies](#4-dependencies) - `deps`
- [5. Status Transitions](#5-status-transitions) - `status`, `start`, `submit`, `close`
- [6. Milestones](#6-milestones) - `milestone`
- [7. Audit Log and Releases](#7-audit-log-and-releases) - `log`, `release`
- [8. AI Tool Integration](#8-ai-tool-integration) - `ai`
- [9. Project Configuration](#9-project-configuration) - `project`, `config`
- [10. Updating joy](#10-updating-joy) - `update`
- [11. Encryption with Crypt](#11-encryption-with-crypt) - `crypt`
- [12. Chats](#12-chats) - `chat`
- [13. Merging branches](#13-merging-branches) - pull requests, forges
- [14. Plugins](#14-plugins) - `plugins`, `github`, `gitlab`, `gitea`
- [Bonus: Cross-Directory Queries](#bonus-cross-directory-queries--w)
- [Bonus: Shell Completions](#bonus-shell-completions)
- [Bonus: Machine-Readable Output](#bonus-machine-readable-output)
- [Command Reference](#command-reference)

## TL;DR

```sh
mkdir cookbox && cd cookbox && git init
joy init --acronym CB
joy add epic "Recipe Management"
joy add story "Add a recipe" --parent CB-0001 --priority high
joy add task "Set up database" --parent CB-0001 --priority critical
joy start CB-0003
joy deps CB-0002 --add CB-0003
joy milestone add "MVP" --date 2026-04-01
joy milestone link CB-0002 CB-MS-01
joy submit CB-0003
joy close CB-0003
joy
```

That's the whole loop. Read on for the details.

---

## 1. Initializing a Project

`joy init` creates the `.joy/` directory that holds every Joy artefact for the project: items, milestones, configuration, and the event log.

Create a fresh project:

```sh
mkdir cookbox && cd cookbox
git init
joy init --acronym CB
```

The acronym is the prefix of every ID (`CB-0001`). Without `--acronym`, joy derives it from the project name, which is the folder name here, and takes the first three letters of a single word: `COO` for `cookbox`.

Joy creates a `.joy/` directory inside your repo:

```
.joy/
├── project.yaml           Project name, acronym, members, settings
├── members/               One file per member
├── items/                 All your items live here (YAML files)
├── milestones/            Milestone definitions
├── releases/              Release records
├── logs/                  Event log (audit trail)
├── config.defaults.yaml   Project defaults (committed)
├── project.defaults.yaml  Joy's recommended project settings (not committed)
└── hooks/                 Git hooks of this clone (not committed)
```

Joy adds the rest when you need it, for example `jobs/` with your first job and your own `config.yaml` (not committed) with your first setting. Everything is plain text, versioned with git. No database, no cloud dependency: if the working tree survives, the project plan survives.

You can name the project as well:

```sh
joy init --name "Cookbox" --acronym CB
```

Joy also installs a commit-msg hook that enforces item references in every commit message. This is part of the audit trail - every code change must link to a Joy item. More on this in chapter 7.

### Joining an Existing Project

If you clone a repo that already uses Joy, run the same command:

```sh
git clone https://github.com/example/cookbox.git
cd cookbox
joy init
```

Joy detects the existing project and switches to onboarding mode: it installs the commit-msg hook and sets up your local environment without touching project data. Think of it as registering for the mission instead of creating a new one.

After onboarding, set up AI tool integration if you use one:

```sh
joy ai init
```

Joy knows who you are from your session, else from `git config user.email`. `joy auth` makes the session (one per project and device; a new `joy auth` replaces it), and `--user` works on every command: with `joy auth` it says who signs in, on any other command it names the member for that one call and remembers nothing:

```sh
joy auth --user you@example.com          # sign in as you, whatever git config says
joy ai init --user you@example.com       # this one call as you, no session
```

---

## 2. Creating Items

`joy add` creates items. The first positional argument is the type, the second is the title.

Start with an epic - the big picture:

```sh
joy add epic "Recipe Management"
```

Joy assigns ID `CB-0001` and creates `.joy/items/CB-0001-recipe-management.yaml`.

Now break it down into smaller items:

```sh
joy add story "Add a recipe" --parent CB-0001 --priority high
joy add story "Edit a recipe" --parent CB-0001 --priority high
joy add story "List recipes with filters" --parent CB-0001
joy add task "Set up SQLite database" --parent CB-0001 --priority critical --effort 3
```

### Effort

Estimate work with `--effort` on a 1-7 scale: 1=trivial, 2=small, 3=medium, 4=large, 5=major, 6=heavy, 7=massive. It's optional but helps with planning.

### Item Types

| Type | When to use |
|------|-------------|
| `epic` | Large initiative grouping multiple items |
| `story` | User-facing functionality ("As a user, I can...") |
| `task` | Technical work, not directly visible to users |
| `bug` | Something is broken |
| `rework` | Refactoring or improvement of existing code |
| `decision` | Architecture or product decision to document |
| `idea` | Not yet refined - just capture it before it escapes |
| `job` | An assignment of work over a scope of items, executed by an AI or human assignee |

All items start with status `new`. Priorities: `extreme`, `critical`, `high`, `medium` (default), `low`.

Jobs take the scope as a third positional argument (required, comma-separated item IDs; an epic means its subtree):

```sh
joy add job "Implement recipe basics" CB-0002,CB-0003
```

Jobs live in `.joy/jobs/` with IDs like `CB-JOB-0001-A3` and stay out of the normal views; `joy board show jobs` shows them (`-a` includes closed ones). A job is written with its assignee, its level and its budget, and it starts when you approve it (`joy approve <ID>`, new to open): on the Joyint platform an AI assignee then takes it at those terms, one job at a time, the most urgent first, and only between the start and the end the job was given (`--from` and `--until`, like on any item). Approving a job and accepting its result are always a person's steps. Start it yourself (`joy start <ID>`) to have exactly this job worked now. The assignee has to hold the `jobs` capability for you, and the level has to be one it may run at for you; joy checks that when the job is written or assigned, and again when you approve it, because a member can be changed in between. `joy show` on a job lists its scope, budget, and recorded activity; `joy show` on an item lists the jobs it belongs to. Closing a job asks per scope item whether to close that item too. Writing a job, or making an item one, and moving jobs through their gates are governed by the `jobs` capability, separate from `review`, so who accepts AI work and who accepts the product items can differ.

The job of an AI member runs on a platform, and the platform is a member of the project: a platform member, named by its domain. A manager adds it once, with `joy project member add --platform https://app.joyint.com`. Signing in a project on a Joyint platform does the same for you. `joy project member` lists persons, AI members, platforms and plugins in their own blocks.

Approving such a job also needs your delegation to the assignee (`joy auth token add <NAME>`); with more than one platform you name it (`joy approve <ID> --platform <DOMAIN>`). The approval holds for seven days, for this one job, with what you allow the AI member as it stands. Starting the job yourself, sending it back from review and answering its question renew it. When it has run out, or you have changed what the AI member may do for you, the platform sends the job back to new and says why: approve it again. In the job the AI can write the job and the items the job names, nothing else.

`joy job revoke <ID>` takes a job back from its platform: the job is new again, and a comment says so. The platform ends its round when it next fetches and keeps the result branch. How a job reaches the platform is described on [joyint.com](https://joyint.com/joy/docs/workflow#how-a-job-reaches-the-platform).

---

## 3. Listing, Searching, and Showing Items

Three commands cover most read paths: list, show one item, search by text.

```sh
joy ls
```

Filter to find exactly what you need:

```sh
joy ls --type story              # Only stories
joy ls --priority critical       # Only critical items
joy ls --parent CB-0001          # Children of an epic
joy ls --status open             # Only open items
joy ls --members alice@team.com  # Assigned to a specific member
joy ls --members me              # Assigned to you (or --mine)
joy ls --members none            # No assignees
joy ls --members '*'             # Has at least one assignee
joy ls --milestone CB-MS-01      # In a specific milestone
joy ls --blocked                 # Items with unfinished dependencies
joy ls -c from,until             # Their start and end as columns
joy ls --until ..2026-12-31      # Ending by the end of the year (--from likewise: a span, never a duration alone)
joy ls --until today..+1w        # Ends are points, read like --until on joy add: today, fri, +3d, -1w
joy ls --updated 7d              # Changed in the last 7 days (--created likewise)
joy ls --created 2026-11-01..2026-11-30   # Created in November, both days included; either side may be left out
joy ls --tag ui                  # Items tagged with "ui"
```

Search by text across all items:

```sh
joy find "database"              # Search titles and descriptions
```

### Tags

Tags are free-text labels for cross-cutting categories - things like `ui`, `backend`, `security`, or `tech-debt`:

```sh
joy add task "Fix layout" --tags "ui,urgent"
joy edit CB-0004 --tags "ui,search"
```

Tags are comma-separated. Using `--tags` replaces all existing tags. Use `--tags ""` to clear them.

### Saved boards

A saved board is a board you set up: what its groups are formed by (`--group`), the groups shown and their order (`--groups`), a pinned filter, and how it is laid out (`--tiles` or `--list`). `joy board show` and `joy kanban` take `--tree` to show children under their parents; no board stores it. A new board starts with every value of its group; an assignee board with you and the others assigned to items, a tag board with the first tags in use, five groups at most. Each board has an ID like `CB-BD-01-7C`. Its members see it and change it; with `everyone` all members see it, and only a member with the manage capability sets that. The fixed boards (`kanban`, `roadmap`, `jobs`, `decisions`, `ideas`) cannot be changed, and their names cannot be the title of a saved board. A project whose members are not brought over yet has to be updated first (`joy update`).

```sh
joy board add "By tag" --group tag --groups ui,api       # You become its member
joy board show CB-BD-01-7C -s open                       # The filter applies to this call; the groups are listed with their counts
joy board edit CB-BD-01-7C -s open --pin                 # Now it is written into the board
joy board edit CB-BD-01-7C --unpin --status open         # And taken back
joy board edit CB-BD-01-7C --updated 14d --pin           # A pinned duration moves with the day it is shown on
joy board edit CB-BD-01-7C --add-group docs              # One more group; --rm-group takes one away, --groups sets the order
joy board share CB-BD-01-7C dev@example.com
```

### From and until

Every item can say when it starts and when it ends: `joy add task "..." --from 2026-12-01 --until 2026-12-24` and `joy edit <ID> --until none`. Each is a day, a word that resolves to a day, or an instant (RFC 3339 or a date with a time): the words are `today`, `yesterday`, `tomorrow`, a weekday (`fri`, `next monday`, always the next such day), an offset (`+3d`, `+2w`, `-3d`, `-1w`; without its sign `3d` is a duration, the last three days, which only the filters `--created` and `--updated` take), `MM-DD`, `DD.MM` and `DD.MM.YYYY`. What you type decides what is kept: a day (a word, an offset or a date) is kept as the day, with no time, and shown as `YYYY-MM-DD`; a time you type makes a moment, read in your local time, stored in UTC and shown in your local time. Nothing adds a time you did not give. Compared, a day is the whole local day: an `until` that is 1 December runs through all of 1 December, a `from` that is 1 December starts at its beginning. `--json` shows a day as `YYYY-MM-DD` and a moment as the stored UTC instant. A negative offset needs the equals sign (`--from=-3d`). For a job they are the times it may run in, and its `until` is a hard limit; for any other item they are plain dates with no effect of their own. Nothing fills them in for you: an item without `until` takes nothing from its milestone, and a child takes nothing from its parent. In a filter, "today" and every day are your local days, and an instant belongs to the local day it falls on.

### Views

```sh
joy                              # Kanban board (items grouped by status)
joy kanban                       # The same, by name
joy roadmap                      # Roadmap board (items grouped by milestone)
joy board show decisions         # Decisions grouped by validity
joy board show jobs              # Jobs grouped by status
joy board show ideas             # Ideas grouped by status
joy board ls                     # The boards you see: fixed ones and saved ones
joy ls --tree                    # Hierarchy view (parent/child tree)
joy show CB-0002                 # Full detail view with comments
```

---

## 4. Dependencies

`joy deps` declares ordering between items. Recording "X depends on Y" is the project-management equivalent of "Y must finish before X can".

```sh
joy deps CB-0002 --add CB-0005
```

This means: `CB-0002` (Add a recipe) depends on `CB-0005` (Set up SQLite database). `CB-0005` must be completed first.

```sh
joy deps CB-0002                 # List dependencies
joy deps CB-0002 --tree          # Show full dependency tree
joy deps CB-0002 --rm CB-0005   # Remove a dependency
```

Joy detects circular dependencies and refuses to create them.

---

## 5. Status Transitions

Items move through a fixed state machine:

```
new --> open --> in-progress --> review --> closed
          \                        |
           +-----> deferred <------+
```

Move items through the pipeline:

```sh
joy status CB-0005 open          # Approve for work
joy start CB-0005                # Shortcut: set to in-progress
joy submit CB-0005               # Shortcut: set to review
joy stop CB-0005                 # Shortcut: back to open (aborts a running job)
joy close CB-0005                # Shortcut: set to closed
joy reopen CB-0005               # Reopen a closed/deferred item
```

If an item depends on something unfinished, Joy warns you but does not block.

Commands can be chained with a pipe. A command that makes or changes one item hands its ID to the command behind it, which is written without an ID:

```sh
joy add task "Write the import" | joy start       # create and start
joy add bug "Typo on the cover" | joy start | joy submit
joy add story "Tags" | joy edit --priority high
```

`joy add`, `joy edit`, `joy status` and the shortcuts hand the item on; `joy edit` and the shortcuts take it. Only the ID goes through the pipe: what each command says still appears on the screen. Typed alone, every command prints what it always printed. The same works in a script, where `ID=$(joy add task "...")` gives the new ID.

### Assignments and Comments

```sh
joy assign CB-0005               # Assign to yourself (git email)
joy assign CB-0005 pete@example.com  # Assign to someone else
joy comment CB-0005 "Schema looks good, all migrations pass."
joy comment CB-0005              # Opens $EDITOR for a longer note
joy comment edit CB-0005 1 "Schema looks good (verified all migrations)."
joy comment rm CB-0005 2 --force # Delete comment #2
```

`joy comment <ID>` without TEXT opens your editor on an empty tempfile; saving an empty buffer aborts. Editor resolution: `--editor <cmd>`, then `joy config set editor`, then `$VISUAL`, then `$EDITOR`. On Windows joy takes Microsoft's terminal editor `edit` when none of them names one. Comment indices for `edit` and `rm` are 1-based and match what `joy show <ID>` prints.

When starting an item (`joy start`), Joy auto-assigns it to you if no one is assigned yet.

---

## 6. Milestones

`joy milestone` groups items under a date target.

```sh
joy milestone add "MVP" --date 2026-04-01
```

Link items to the milestone:

```sh
joy milestone link CB-0002 CB-MS-01
joy milestone link CB-0003 CB-MS-01
joy milestone link CB-0005 CB-MS-01
```

Check progress:

```sh
joy milestone show CB-MS-01      # Progress, risks, blocked items
joy milestone ls                 # All milestones with counts
joy roadmap                      # Roadmap board: items by milestone, nested by parent
```

Children inherit their parent's milestone automatically. If `CB-0001` is linked to `CB-MS-01`, all its children are too - unless they override it.

---

## 7. Audit Log and Releases

Joy maintains a structured event log that records every state-changing action automatically.

```sh
joy log                          # Last 20 events
joy log --since 7d               # Last 7 days
joy log CB-0005                  # Events for a specific item
joy log --limit 50               # Show more entries
```

Every command that changes something leaves a trace in `.joy/logs/`, and `joy log` shows it in your local time. The files are committed with your project and merge without a conflict, because every clone writes its own. Never edit them by hand.

Once a day is over, `joy log flush` folds its files into one file per day. Run it where all work comes together, usually on the main branch. `joy log` mentions the flush when days more than a month back are still open. It also converts the day files of earlier joy versions.

```sh
joy log flush                    # Fold the closed UTC days into one file per day
joy log verify                   # Check the checksums and links of the log files
```

`joy log verify` shows the file and the problem where a line was changed by hand. What the files hold is described on [joyint.com](https://joyint.com/joy/docs/architecture#event-log).

The log also says when an item last changed and who changed it: `joy show`, `joy ls --updated 7d` and the boards show it.

The log records who did what, when, and on which item. Titles, descriptions and comment texts are not in it, so an item you encrypt later leaves no trace of its text there. When an AI tool acts on behalf of a human, the log shows both identities via `delegated-by`.

### Commit-Msg Hook

Joy installs a commit-msg hook (via `joy init`) that enforces every commit message references at least one item ID:

```sh
git commit -m "feat(db): add migration CB-0005"     # OK
git commit -m "fix typo"                             # REJECTED
```

The hook reads the project acronym from `.joy/project.yaml` and checks for the pattern `CB-XXXX`. For commits that genuinely have no item (CI config, dependency bumps), use the `[no-item]` tag:

```sh
git commit -m "chore: bump dependencies [no-item]"  # OK
```

In multi-repo setups (umbrella with submodules), each subproject has its own acronym.

**Your own hooks keep running.** husky, lefthook and pre-commit keep working: Joy's check runs first, then the hook you had. Joy says this once, at `joy init`:

```text
joy installed its hooks and kept yours: .husky still runs after joy's.
```

### Joy's git engine

Joy commits, tags, fetches and pushes by itself and needs no `git` program for it. Three things are worth knowing:

- **Joy's own commits are not signed.** The commits Joy writes for you (`joy: add ...`, `bump to v1.2.3`) carry no GPG or SSH signature. A branch with "require signed commits" will refuse them. Your own `git commit` is unaffected.
- **Joy commits only what Joy wrote.** A `joy` command stages its own files - `.joy/`, and for a release the version files you configured - and they go into your next commit. With `joy config set workflow.auto-git commit` joy commits them right away. Work you have staged yourself stays staged and stays yours.
- **A command may wait before it contacts a forge.** Joy spaces its requests per host so a forge does not throttle you. On Codeberg that can be up to about two seconds before a single contact starts.

### Releases

A release in Joy is three explicit steps. Joy never reaches into your build system; it just updates version strings, writes a release record, and talks to your forge. Anything ecosystem-specific (lockfile refresh, uploading to a package registry, running tests) happens between the Joy steps in your project's own release script.

```sh
joy release bump patch               # Step 1: replace "X.Y.Z" in configured files
# ... project-specific steps go here (e.g. refresh a lockfile) ...
joy release record patch             # Step 2: record + commit + tag (local only)
# ... project-specific steps go here (e.g. upload to a registry) ...
joy release publish                  # Step 3: push + forge release
```

`joy release bump` replaces every quoted occurrence of the current version with the next one across the files listed under `release.version-files` in `project.yaml`. It is a text-level operation, not a TOML/JSON/YAML edit, so it catches any workspace dependency pins that happen to reference the same version. In a `Cargo.toml`, a dependency without a `path` is a foreign crate and keeps its requirement, also when it carries the same number.

Both `bump` and `record` take an optional prerelease label (e.g. `alpha`, `beta`, `rc1`) as a second argument or via `--prerelease`/`--pre`: `joy release bump minor alpha` turns `v0.4.0` into `v0.5.0-alpha`, and bumping the same label again turns it into `v0.5.0-alpha.1`. A keyword bump (`patch`/`minor`/`major`) from a prerelease base with no label graduates it to the matching stable version instead of skipping or going backwards (`v0.30.0-beta` + `patch` -> `v0.30.0`). Releases sort by SemVer 2.0 precedence, so a stable version always sorts above its own prereleases, and recording the final stable release rolls up every item closed since the *first* prerelease of that cycle, not just since the last one.

`joy release record` collects all items closed since the last release, groups them by type, lists contributors, and writes a snapshot to `.joy/releases/`. It shows the release and asks before it records; `--force` records without asking. Without an item closed since the last release there is nothing to record: it says so and makes no commit and no tag. Otherwise it commits the bumped files and creates the tag locally. At this point nothing has been pushed, so a failed check or typo can be rolled back with `git reset --hard HEAD~1 && git tag -d vX.Y.Z`.

`joy release publish` pushes the commit and tag to the configured remote and creates the forge release. The forge is auto-detected from your git remotes - a single supported remote is used silently, multiple supported remotes prompt on a TTY (or require `--forge` in CI). The plugin for the forge has to be allowed, see [14. Plugins](#signing-in-to-a-forge). Today only GitHub gets a release; on GitLab and Gitea joy pushes the tag and says that it publishes no release there yet.

Override the auto-detection when you need to. The override lives in `project.yaml` for repeat runs, or on the command line for a one-shot:

```sh
joy project set forge github         # lock in a specific forge
joy project set forge none           # explicit opt-out: push the tag only
joy project set forge ""             # clear the override, return to auto-detect
joy project get forge                # read the current value (exit 1 when unset)
joy release publish --forge none     # one-shot opt-out for this run
```

Preview and browse without touching anything:

```sh
joy release show                     # Preview from event log
joy release show v1.0.0              # Show an existing release
joy release ls                       # List all releases
```

Configure which files Joy bumps in `.joy/project.yaml`:

```yaml
release:
  version-files:
  - package.json
  - server/Cargo.toml
```

### Editing and Deleting

```sh
joy edit CB-0002 --priority critical
joy edit CB-0002 --title "Add and validate a recipe"
joy edit CB-0002 --type bug          # Change item type
joy edit CB-0002 --description "Short text"   # Set the description
joy edit CB-0002 --description      # No text given: your editor opens on the current one
joy rm CB-0006                       # Delete (asks for confirmation)
joy rm CB-0001 -rf                   # Delete epic and all children
```

A `--description` written without its text opens your editor, the same one `joy comment` opens: on `joy add`, `joy edit`, `joy milestone add`, `joy milestone edit`, `joy project` and `joy release record`. Saving an empty text changes nothing. Where nobody sits at a terminal (a script, CI, an AI member, `--json`), the text has to stand on the command line.

---

## 8. AI Tool Integration

Joy integrates with AI coding tools so they can manage the backlog alongside you, under explicit delegation tokens and capability gates.

```sh
joy ai init
```

This does four things:

1. Checks if your project has the Vision, Architecture, and Contributing docs (offers to create templates if missing).
2. Bootstraps your authentication inline if `joy auth init` has not run yet, so the whole setup is one passphrase.
3. Detects your installed AI tools (Claude Code, Qwen Code, Mistral Vibe, Google Antigravity's `agy`, GitHub Copilot CLI) and writes the files they read (see below).
4. Registers each detected tool as an AI member under the tool's name (`claude`, `qwen`, `vibe`, ...), with what the project allows it signed by you.

All tools share one set of instructions and one `/joy` skill; only settings and agent definitions are per tool:

| File | Read by |
|------|---------|
| `AGENTS.md`, the block between `<!-- joy:start -->` and `<!-- joy:end -->` | all tools |
| `.agents/skills/joy/` | all tools except Claude Code |
| `.claude/CLAUDE.md`, a block that imports `AGENTS.md`, and `.claude/skills/joy/` | Claude Code |
| `.claude/`, `.qwen/`, `.vibe/`: settings and agents | the tool of that name |
| `.github/agents/`, `.agents/agents/joy-*/`: agents | GitHub Copilot, Google Antigravity |

These files are made in each checkout and stay out of your commits through the block joy manages in `.gitignore`. `AGENTS.md` can also be yours: joy only adds its block below your text and never changes the rest. As long as the file holds nothing but the block, joy lists it in `.git/info/exclude` of this clone; once it holds text of yours, Git shows it and you decide whether to commit it. A committed `AGENTS.md` or `.github/copilot-instructions.md` stays committed.

A project set up by an older joy moves to this layout with the next `joy update`: the blocks in `.qwen/QWEN.md` and `.github/copilot-instructions.md` and the skill copies in `.qwen/`, `.vibe/` and `.github/` go, your own text in those files stays. `joy update --check` names what would move.

GitHub Copilot has no project setting that allows `joy` commands in advance. It asks the first time, or you start it with `--allow-tool 'shell(joy:*)'`.

The generated instructions point agents at `joy ai tutorial` and tell them to use the `member`, `session_env`, and `delegated_by` fields returned by token redemption. No tool-specific identity or co-author attribution is required in shared instructions. `joy ai tutorial` covers the CLI surface, authentication, the item lifecycle, commit conventions, and minimum hygiene rules; together with the project's authoritative docs, that is everything the AI needs.

GitHub Copilot needs no special handling any more, in the editor or out of it. `joy ai init` finds it under `copilot`, under `gh copilot`, and in a VS Code-family editor even when neither command is installed: Copilot Chat is built into VS Code and reads the very files joy writes. All of it registers the one member `copilot`. If the run happens somewhere the editor cannot be seen from (inside tmux, over ssh, under sudo), name it directly:

```sh
joy ai init --tool copilot
```

If `agy` is not on your shell's PATH (for example, you only use the Antigravity editor), configure it explicitly with `joy ai init --tool agy`. It registers the member `agy`. The shared root `AGENTS.md` contains no tool identity; each agent uses the member and delegator returned by its own token redemption. `joy ai reset --tool <name>` keeps the shared block and skill while another tool still uses them; resetting the last one takes them along.

To add one AI member by itself, ready to work with one passphrase entry:

```sh
joy ai add claude                                   # the member claude, on the tool claude
joy ai add reviewer --adapter claude --model opus   # a second member on the same tool
```

`joy ai add` registers the member, sets its tool up in this checkout and prints its delegation token. A name that is a tool's name needs no `--adapter`.

For an AI joy genuinely cannot detect, such as a chat assistant with no CLI and no instruction files of its own, register a member by hand:

```sh
joy project member add my-assistant
```

`joy project member add` for a name (not an address) registers an AI member: no one-time password, and the next steps for issuing a delegation token are printed. `--with-token` issues it right away.

An AI member used to be written `claude`. That spelling still works wherever a member is named, and joy says once what the member is called now.

### AI Identity

AI tools are project members, known by a name instead of an address:

```sh
joy project member add claude          # detected automatically by `joy ai init`
joy project member add my-assistant    # manual entry for an AI joy cannot detect
```

When an AI runs a Joy command, it authenticates with the delegation token you handed it; the token tells the CLI which AI member is acting and which human delegated. There is no `--author` flag, and the AI does not need to repeat its identity per call. The event log traces accountability back to that human:

```
[claude delegated-by:you@example.com]
```

An AI member does what it is allowed and nothing else: an action whose capability it does not hold is refused, not just warned about. And **AI members never hold `manage`** (adding members, changing capabilities, modifying project settings). Management stays with people.

### Keeping Instructions Current

You usually do not have to run anything explicitly. Every joy invocation
checks whether this clone is in sync with the running binary and
quietly refreshes the AI instruction files (and the rest of the
joy-managed state) when it sees a version mismatch. When that happens
joy prints a one-line `joy X.Y.Z: synced this repo (...)` notice on
stderr; if your AI tool's instruction file is mentioned in that
output, re-read it before continuing the session. What the refresh
changed is committed as one commit, and the notice names it.

If you want an explicit audit, run:

```sh
joy update --check               # Read-only: every joy-managed artefact
joy update                       # Refresh anything that is stale
```

`joy update` also updates joy itself, or names the command that does.
See [10. Updating joy](#10-updating-joy).

---

## 9. Project Configuration

Joy starts with zero ceremony: no gates, no approvals. Add rules only when the project actually needs them.

### Project Metadata

```sh
joy project                      # View project metadata and members
joy project get language          # Get a specific value
joy project set name "Cookbox Pro"   # Set a value (requires manage)
joy project set language de       # Change project language
```

Settable keys: `name`, `description`, `language`, `forge`, `privacy`, `docs.*` and `release.version-files`. Read-only: `created`. `acronym` can be set too; existing items keep their ID, new ones get the new prefix, and everybody has to sign in again.

### Members and Capabilities

Joy tracks project members and their capabilities. The founding member is added during `joy init`: from `joy init --user <address>`, else from `git config user.email`, and on a terminal joy asks for the address when neither is set. Further members are added manually:

```sh
joy project member add pete@example.com
joy project member add claude --capabilities implement review
joy project member show pete@example.com
joy project member rm pete@example.com
```

Each member is a file of its own under `.joy/members/`; `project.yaml` lists them.

Joy defines twelve capabilities across two groups.

**Lifecycle capabilities** govern what a member can do on items:

| Capability | What it grants |
|---|---|
| `conceive` | Frame a problem and propose direction (typically on `idea`/`epic`). |
| `plan` | Break work down: scope, effort, milestones. |
| `design` | Settle the technical approach for an item. |
| `implement` | Write the code or content. |
| `test` | Verify behaviour and add tests. |
| `review` | Approve work from someone else and gate `submit -> closed`. |
| `document` | Update user- or developer-facing docs. |
| `jobs` | Take jobs, and move them through their statuses: approve a job so its assignee takes it, stop it, accept the result. |

**Management capabilities** govern project-level operations:

| Capability | What it grants |
|---|---|
| `create` | Create new items (`joy add`). |
| `assign` | Assign items to members (`joy assign`). |
| `manage` | Add/edit members, change project settings. |
| `delete` | Remove items (`joy rm`). |

`joy project member add` defaults to the seven work capabilities from `conceive` to `document` plus `create` and `assign`, for a person and for an AI member alike. `jobs`, `manage` and `delete` must be granted explicitly, and an AI member never holds `manage`.

Change what a member may do with `joy project member edit`:

```sh
joy project member edit pete@example.com --add-capability review
joy project member edit pete@example.com --capabilities plan implement test
```

### What an AI Member May Do

A person has capabilities. An AI member has two settings: its **capabilities** and one **interaction level**, which says how much it does on its own:

- `proposing` - proposes and waits; it changes nothing by itself
- `confirmed` - works and asks before each step that changes something
- `autonomous` - works on its own and reports the result

A new AI member starts `autonomous`. The level reaches the tool: joy puts the AI tool into the matching mode when the tool is set up and on every chat turn, and a job runs at the level it was released at.

Two people have a say, and both sign what they say with their own key:

1. **The project** says what the AI member may do at most. A member with `manage` sets it:

   ```sh
   joy project member edit claude --project --capabilities implement review --level confirmed
   joy project member edit claude --project --model opus
   ```

2. **You** say what it may do when it works for you, within what the project allows. You have to have delegated to it once (`joy auth token add claude`):

   ```sh
   joy project member edit claude --level proposing
   joy project member edit claude --rm-capability review
   ```

   Its token names what it may do for you, so issue a new one afterwards, again with `joy auth token add claude`.

The model works the same way round, without a signature, because a model is no permission. A member with `manage` sets it for everybody with `--project --model <model>`, and `--project --model ""` leaves the choice to each person. While the project names none, you pick your own:

```sh
joy project member edit claude --model sonnet   # for you
joy project member edit claude --model ""       # back to what the tool takes by itself
```

What comes out for you is the narrower of the two. Inspect it with:

```sh
joy project member show claude
```

```
               project      mine         effective
  implement    x            x            x
  review       x            -            -
  level        confirmed    proposing    proposing
```

`project` is what the project allows, `mine` what you allow for yourself (empty while you follow the project), `effective` what the AI member may do when it works for you. Tools and AI agents follow the effective column; they do not re-derive it.

A job runs at one of two levels: `proposing`, which is what every job has until you say otherwise, or `autonomous` (`joy add job ... --level autonomous`), and autonomous only where its assignee may run at autonomous for you. The level in between asks a person before a command runs, and a job has nobody there to ask. From the approval on the level is the job's own: a member changed later does not reach into the job. You can still switch it yourself as long as the job is not finished (`joy edit <ID> --level autonomous`). That is how a job that proposed goes on to do the work: at proposing the assignee first settles with you in the job's comments how the items are to be done, then writes its proposal into each scope item as a comment, and reports back in the job. Switch the job to autonomous once you agree.

A project from before this layout keeps working as it is. The first person who signs in with their passphrase brings it over to member files, once and without a question.

### Gates (Status Rules)

By default every status transition is allowed. Add gates only when the project needs them. Gates live in `.joy/project.yaml` under `status_rules`:

```yaml
status_rules:
  review -> closed:
    allow_ai: false        # AI members may not close items
  in-progress -> review:
    allow_ai: true
```

The key follows the pattern `<from> -> <to>` using the lower-case status names.

### Authentication and Onboarding

You sign in with a passphrase, once per 24-hour session.

Every command that needs proof behaves the same way: with a session, nothing is asked; without one, the command asks for your passphrase (or takes `--passphrase`) and then makes the session itself, exactly as `joy auth` would, so the next command asks nothing. A passphrase you pass explicitly is always checked, session or not. Only under `--user` does a passphrase prove that one call and leave no session behind. Without a terminal and without a passphrase, the command stops with `run `joy auth`, or pass --passphrase`.

**First time setup (solo):**

```sh
joy auth init                    # Choose a passphrase; your identity is now registered
# > Authentication initialized for you@example.com.
# > Public key registered. Session active (24h).
# >
# > RECOVERY KEY (write this down now, it is shown only once):
# >
# >     joy_r_<64-hex-characters>
# >
# > Use it with `joy auth recover --recovery-key` if you ever forget
# > your passphrase. Joy never stores the plaintext recovery key.
```

The recovery key is a one-shot escape hatch. It unlocks the
same identity keypair that your passphrase does, so you can reset the
passphrase from a new machine without losing access to anything you
have signed or encrypted under that identity.

**Passphrase strength:**

Any passphrase is accepted, from one character on. While you type a
new one, the line above the prompt shows how strong it is: five squares
and the level with the entropy in bits, from red to dark green. An
insufficient one is taken only after you confirm `I know and accept the
risk. (y/N)`; the default starts the entry over.

| Level | Entropy |
| --- | --- |
| insufficient | below 28 bit |
| sufficient | from 28 bit |
| good | from 45 bit |
| very good | from 60 bit |
| excellent | from 64 bit |

The estimate knows common passwords, names, keyboard walks, dates and
repeats. Four random words with spaces reach "excellent"; a proverb of
four words stays at "good". How it is made is described on
[joyint.com](https://joyint.com/joy/docs/features#passphrase-strength).

**Adding a human teammate:**

The admin adds the member and gets a one-time password back. The OTP is shared out-of-band (encrypted chat, in person, etc.).

```sh
joy project member add pete@example.com
# > Added member pete@example.com
# >
# >   One-time password: AB7X-K3M2-PQ9Z
# >
# > Share the OTP with pete@example.com via a trusted channel.
```

Pete redeems the OTP on his own machine, picks his own passphrase, and is ready to go:

```sh
joy auth --otp AB7X-K3M2-PQ9Z    # Prompts for a new passphrase
```

Always add members with `joy project member add`: you sign for each one, and Joy rejects a member that was written into the files by hand.

**Changing your passphrase:**

```sh
joy auth passphrase              # Prompts for current, then new passphrase
```

Everything you signed or encrypted stays valid, and so does your access
to encrypted items. Your sessions end; run `joy auth` once with the new
passphrase.

**Recovering after a forgotten passphrase:**

```sh
joy auth recover --recovery-key  # Prompts for the recovery key + new passphrase
```

You keep your identity and everything you have access to. Nobody has to
add you again.

**Non-interactive passphrase entry:**

Two global flags let you supply the passphrase without typing it at
the prompt, on any command:

```sh
joy auth --passphrase 'correct horse battery staple'   # value on the command line
echo 'correct horse battery staple' | joy auth --passphrase-stdin
joy add task "First thing" --passphrase '...'          # any command: proves, and signs you in
```

Use `--passphrase` for ad-hoc scripts and tests. Prefer
`--passphrase-stdin` when a GUI frontend or CI pipeline collects the
secret elsewhere: the value is read from a single stdin line and
never appears in the process listing the way `--passphrase <value>`
would. The flag is rejected together with `--passphrase`; pick one.
`JOY_PASSPHRASE` in the environment is the same as `--passphrase`.

To rotate the recovery key from an authenticated session:

```sh
joy auth recover --regenerate-key  # New recovery key; old one becomes useless
```

**Removing a member:**

```sh
joy project member rm pete@example.com    # Asks for your passphrase if the member had added others
```

You cannot remove yourself; Joy prints the project's other manage members so you know who to ask.

### Anonymous privacy mode

By default a project is `open`: the files under `.joy/members/` carry
each member's e-mail in cleartext. A project can instead run
`anonymous`, where no e-mail or name is written to the versioned files.

```bash
joy init --anonymous                 # start a new project anonymous (asks for a passphrase)
joy project set privacy anonymous    # or switch an existing project (needs auth + manage)
joy project set privacy open         # switch back
```

In anonymous mode each person goes by an opaque id, and the addresses
are stored encrypted for the members. Joy shows you the addresses while
your session is active, and asks a viewer who cannot decrypt to
authenticate.

What is and is not covered:

- **Anonymised:** every Joy artifact in the working tree (project.yaml,
  items, logs) and release-note contributor lists.
- **Out of scope:** the Git committer identity (`user.name` /
  `user.email` in each commit) and anything already in history before
  the switch. Joy keeps only its own files free of cleartext PII.

Adding a human member while anonymous is refused (it would write the
e-mail in cleartext); add them in open mode and switch back. To honour a
deletion request (GDPR Art. 17), erase a member's e-mail and name while
keeping the opaque id and the audit trail:

```bash
joy project member erase someone@example.com
```

### AI Delegation Tokens

AI members authenticate via short-lived delegation tokens rather than passphrases. A human with manage capability issues a token; the AI redeems it in its own shell.

You run:

```sh
joy auth token add claude             # prints a joy_t_... token string
```

Share the token string with the AI in chat. The AI runs:

```sh
joy auth --token <token> --json
```

The `--json` response carries everything the AI needs in one go: `data.session_env` (the ephemeral session credential to pass on every subsequent call), `data.member` (the AI's own member ID, used for instance in commit metadata), and `data.delegated_by` (your email, recorded as the `Delegated-By:` commit trailer).

The AI then attaches the session to each command, either as a flag (recommended for AI tool runners that spawn a fresh shell per command, and for permission allowlists that prefer flags over env-var patterns):

```sh
joy ls --session <session_env>
joy add task "Investigate failing test" --session <session_env>
```

or as an env var, when the shell persists state between calls:

```sh
export JOY_SESSION=<session_env>
```

When both are set, `--session` wins. Tokens are multi-use within their TTL (default 24h); each redemption produces an independent session so the AI can run from multiple shells against the same delegation.

If you suspect a delegation keypair has been compromised, rotate it. All tokens you issued for that AI before become invalid at once:

```sh
joy ai rotate claude
```

### Configuration Layering

Joy uses layered configuration where each layer overrides the one below:

```
Layer 4: .joy/config.yaml            Your personal project overrides (gitignored)
Layer 3: ~/.config/joy/config.yaml   Your global settings (all projects)
Layer 2: .joy/config.defaults.yaml   Project defaults (committed, shared)
Layer 1: Code defaults               Built-in fallbacks
```

View the resolved configuration:

```sh
joy config                       # Show all resolved values with sources
joy config get workflow.auto-assign  # Get a specific value
joy config set output.emoji true     # Set a personal override
```

`joy config set` always writes to your personal `.joy/config.yaml` - your preferences never affect teammates. Project defaults in `config.defaults.yaml` set the shared baseline that the whole team inherits.

Key settings:

| Setting | Default | What it does |
|---------|---------|-------------|
| `workflow.auto-assign` | `true` | Auto-assign items on `joy start` |
| `output.color` | `auto` | Color mode: `auto`, `always`, `never` |
| `output.emoji` | `false` | Show emoji indicators in output |
| `output.short` | `true` | Compact list output (abbreviations) |
| `output.fortune` | `true` | Show occasional quotes in output |
| `auto-sync` | `true` | Refresh joy-managed state when the binary version moves ahead of this clone's marker |

Environment variables that override these for one shell:

| Variable | What it does |
|----------|-------------|
| `NO_COLOR` | Any value: no color while `output.color` is `auto` |
| `JOY_NO_EMOJI` | Any value: no emoji, whatever `output.emoji` says |
| `JOY_SHORT` | Any value: compact list output, whatever `output.short` says |
| `JOY_LOG` | `error`, `warn`, `info`, `debug` or `trace`: the level of the records joy keeps in `telemetry.jsonl` under your state directory; else `telemetry.level` in `~/.config/joy/config.yaml`, else `info` |

---

## 10. Updating joy

A joy installed with `curl -fsSL get.joyint.com/joy | sh` updates
itself: `joy update` runs the installer of the latest release. Every
other joy is upgraded by what installed it, and `joy update` names the
command without touching the binary: a package manager (winget,
Homebrew, the .deb or .rpm, the AUR, cargo), the newer .msi, or the
newer archive from the release page. In both cases `joy update` keeps
the joy-managed artefacts in each clone current
(`.gitattributes`, the YAML merge driver registration, the commit-msg
hook, `SECURITY.md`, AI tool instruction files, ...):

```sh
joy update                       # Update joy or name the upgrade, refresh in-repo state
joy update --no-binary           # Refresh in-repo state only
joy update --check               # Read-only audit of every joy-managed artefact
joy update --force               # Commit what the refresh changed without asking
joy update --json                # Same, machine-readable envelope
```

What the refresh changed goes into one commit that carries those files
and nothing else. At a terminal joy asks first, `Commit Joy project
updates? [Y/n]`; with `--force`, and wherever there is no terminal, it
commits right away. A file outside `.joy/` that you had already changed,
or that `.gitignore` hid until then, is left to you and named. With `workflow.auto-git: off` joy commits
nothing.

The in-repo refresh runs when the binary is at least as new as the
repo's marker; see "Downgrade guard" below.

### Auto-sync: the in-repo half is implicit

You almost never have to run `joy update` for the in-repo refresh.
Every joy invocation cheaply compares the running binary's version
against `joy.last-sync-version` (kept in this clone's local git config)
and silently catches up when they differ. What it changed is committed
without a question. When that happens you see a single stderr line such
as:

```
joy 0.15.0: synced this repo (previous marker: 0.14.2), committed as 3f2a1b9.
```

If the file mentioned alongside that line is your AI tool's instruction
file (`AGENTS.md`), re-read it; the
in-context copy may now be stale. To opt out per project, set
`auto-sync: false` in `.joy/config.yaml`; `joy update` then becomes
the only path that touches in-repo state.

### Downgrade guard

If the repo was last synced by a newer joy binary than the one you are
running, joy refuses to roll repo state back. The first joy invocation
prints a one-line warning, `joy update --check` reports the version
marker as stale, and `joy update` updates joy or names the upgrade and
skips the in-repo refresh. Once the new binary is in `$PATH`, the auto-sync (or
another `joy update`) does the rest.

### A project from a newer joy

A joy that is too old for a project stops before it reads anything and
says so in one sentence: the project needs a newer joy, install the
update. See above for how.

### Two real flows

- **You have an older binary in a freshly synced repo.** `joy update`
  updates joy or names the upgrade; after it the next joy invocation
  auto-syncs.
- **You have a current binary in an older repo.** Nothing to do
  explicitly: the very next joy command (any of them) auto-syncs.

---

## 11. Encryption with Crypt

Some Joy items are sensitive: NDA-bound customer information, embargoed
security incidents, multi-tenant work where one client's content must
never be visible to another. Crypt is selective end-to-end encryption:
anything you mark via `joy crypt add` is encrypted on the spot, and
stays ciphertext through the working directory, Git's index, every
commit, every clone, and the forge.

You opt in per item or per file/directory. Unmarked content stays plain.

**Encrypt an item:**

```sh
joy crypt add CB-0123 --passphrase "..."
# > Added CB-0123 to zone 'default'.
```

After this call the item's file is encrypted on disk, and Git only ever
sees the encrypted file.

**Encrypt a file or whole directory:**

```sh
joy crypt add data/customer-x/notes.txt        # one file
joy crypt add data/customer-x/                 # recursive
joy crypt add --all                            # every existing item under the zone
```

**Read encrypted items:**

```sh
joy show CB-0123                              # decrypts transparently
joy ls                                         # list; asks once without a session
```

Your session carries the identity seed, so while it stands nothing is
asked. Without one, the first command asks for the passphrase (or
takes `--passphrase`), makes the session, and every command after it,
reads and writes alike (`joy edit`, `joy comment`, `joy start`,
`joy close`, `joy assign`, `joy deps`, `joy rm`, `joy milestone
link`), goes straight through.

`joy ls` always lists every item in the project. Items in a zone you
cannot decrypt appear as a locked row: `***` in the typed columns and
`[encrypted, no access]` as the title. An `ENC` column is added as
soon as at least one item carries a zone, showing the zone name on
both unlocked and locked rows. `joy show` on an item without zone
access prints `no access to zone <name>`.

For non-interactive use (CI, scripts, hooks), pass `--passphrase`,
`--passphrase-stdin`, or set the `JOY_PASSPHRASE` environment
variable, which is consulted whenever no flag is on the command line.
Treat the variable as sensitive: it lives only in the shell that
exports it.

**Read or edit encrypted free files:**

The default verbs keep plaintext off the local filesystem entirely:

```sh
joy crypt read   data/customer-x/notes.txt | less          # decrypt to stdout
echo "new content" | joy crypt write data/customer-x/notes.txt
joy crypt edit   data/customer-x/notes.txt                 # your editor on a temp; re-encrypted on save
```

For binary files that need a real path on disk (PPT, PDF, images,
video), use the explicit `unlock` / `lock` toggle. **Any process
running as the same OS user, including AI tools, can read the file
while it is unlocked.** Lock as soon as you are done.

```sh
joy crypt unlock data/customer-x/diagram.png   # plaintext on disk; AI on FS can read it
xdg-open data/customer-x/diagram.png            # view in an external app
joy crypt lock   data/customer-x/diagram.png   # back to ciphertext
```

If you forget to lock, the next `joy auth` (or any other `joy crypt`
command that prompts you) walks the zones and re-locks every
plaintext file it finds.

**Inspect what is encrypted:**

```sh
joy crypt status                # zones, items in any zone, your access
joy crypt ls                    # paths, items, members for the addressed zone
joy crypt zone ls               # per-zone summary
```

**Multiple confidentiality boundaries (named zones):**

If two clients must never see each other's data, use named zones:

```sh
joy crypt add CB-0125 --zone customer-x
joy crypt grant alice@team.com --zone customer-x
joy crypt zone ls
```

Each zone has its own key. Granting to zone A says nothing about
zone B.

**Grant and revoke access:**

```sh
joy crypt grant bob@team.com    # Bob can read the zone
joy crypt revoke bob@team.com   # Take the access back
```

Bob has to have signed in with `joy auth` at least once. Revoking does
not change the key of the zone: whoever already holds it can still open
what the zone holds.

**Grant access to an AI Tool (token-scoped):**

You grant a zone to the AI member, and the token of everybody who has
delegated to it picks up the access:

```sh
joy auth token add claude             # token, default 24 hours
joy auth token add claude --ttl 2     # token valid for 2 hours
joy crypt grant   claude --zone customer-x    # for everybody who delegated to it
joy crypt revoke  claude --zone customer-x    # take the access back
```

`--ttl` takes whole hours.

**Rotation when something looks off:**

```sh
joy ai rotate claude   # your delegation to claude gets a new key
```

All tokens you issued for claude before are invalid then; the tokens of
your teammates stay as they are. `joy auth delegation rotate claude`
does the same. Grant claude its zones again and issue a new token.

**No separate Crypt recovery.** Crypt access is tied to your Auth
identity. As long as you can recover your identity via
passphrase or the recovery key, every Crypt zone you have a wrap for
remains decryptable. There is no second secret to lose.

**On the forge.** A forge only sees the encrypted files, so a pull
request shows marked content as binary. Read and review it in your
clone.

---

## 12. Chats

Team chats belong to the whole project: everyone in it is in them, new members too. A project starts without any; a team chat exists once someone creates one, in the app or with `joy chat new --team`; `joy chat new` alone starts a personal chat, as the app's New chat does. Chats live where the project lives: in the repository, on `refs/joy/chats`, encrypted for their participants, so you need an identity (`joy auth init`) to read or write one. The apps and the CLI open the same chats.

```sh
joy chat new Release planning --team   # Start a team chat
joy chat new Notes               # Start a personal chat
joy chat ls                      # Every chat you are in, newest first
joy chat show 10                 # Read a chat (this marks it read, as opening it in the app does)
joy chat show 10 --unread        # Only what you have not read yet
joy chat show 10 --last 5        # Only the last five messages
joy chat show 10 --since 2h      # Only the last two hours (30m, 2h, 3d)
joy chat send 10 "On my way."    # Say something
joy chat info 10                 # Who is in, who has read what
```

### Chat Ids

A chat has an id like an item: `MPS-CHAT-0010-BB`, the project's acronym, `CHAT`, a number, and a short suffix. In commands the number is enough (`10`, `0010`), as is `MPS-CHAT-0010`, the full id, or the chat's name. `joy chat ls` prints the full id; the apps show the number in the sidebar and the suffix only when two chats share a number.

### Reading and Sending

Reading fetches the chat from the forge first, so `show` and `ls` always print the forge's state. Sending appends locally and pushes at once, one forge contact per message; when someone else pushed first, the CLI fetches, unites and pushes again by itself. A chat created in the app is unknown to the CLI until a read fetched it, so run `joy chat ls` before writing into a chat you have not seen from the terminal yet.

### AI Members in Chats

An AI answers a mention (`@vibe ...` at the start of a message) only in the apps, and only when you have delegated to it. `joy chat send` refuses a message that opens with the mention of an AI member and says why. A mention later in the text only refers to the AI and is sent as it is.

An AI can send from the CLI itself: with its session (`--session`, or `JOY_SESSION`) the message is posted as the AI member, marked as delegated by the person whose token the session came from.

## 13. Merging branches

Your items, comments and logs are files in your repository, so they take part in every merge. Two branches that touch the same item are a merge like any other, and joy resolves it: a status from one side and a comment from the other end up in one item, and where both sides changed the same field, the side whose last change in the log is newer wins. The log merges without joy at all: every clone writes its own file per branch and day.

Locally this happens by itself. `joy init` teaches your clone the rules (`.gitattributes` plus a merge driver in your git config), and every `git merge`, `git pull` and `git rebase` uses them.

### When the button on your forge shows a conflict

Forges merge without joy's rules, so a pull request can show a conflict where both branches touched the same item, and the merge button stays locked. Do not resolve it on the forge. Merge the target into your branch in your clone, where joy resolves the Joy files, and push:

```sh
git switch <your branch>
git pull origin <target>
git push
```

The merge button turns green.

## 14. Plugins

A plugin connects joy with another tool, or adds commands of its own. It runs inside joy and reaches only what you allow: the servers it names, the items, and the programs it names. It cannot read your files.

Four plugins are built into joy: `github`, `gitlab` and `gitea` (which is also for Forgejo and Codeberg), and `bi`. Others you install when you want them.

```sh
joy plugins ls                # every plugin with its state, place, vendor and rights
joy plugins install msplanner # download a plugin for yourself
joy bi                        # the commands of a plugin
joy bi velocity 30d           # run one
joy plugins update            # update all installed plugins
joy plugins disable bi        # take the permission back
joy plugins remove msplanner  # remove the file; its settings stay
```

### Installing a plugin

`joy plugins install <ID>` downloads a plugin from `plugins.joyint.com`, checks the file, and puts it into your own plugin directory. joy contacts that server only when you install or update.

```
$ joy plugins install msplanner
Installed MS Planner 1.0.0 in ~/.local/share/joy/plugins/msplanner/msplanner.wasm, vendor Joydev GmbH, signature valid.
```

Today these can be installed:

| Plugin | What it does |
|--------|--------------|
| `msplanner` | MS Planner: keeps the items of a project and the tasks of a Microsoft Planner plan the same, see [Example: MS Planner](#example-ms-planner) |

A plugin from somebody else is a file you put in place yourself, see [Where plugins lie](#where-plugins-lie).

### Allowing a plugin

Before a plugin runs for the first time, joy shows what it may do and asks you:

```
$ joy bi velocity 30d
Joy BI 1.0.0

  Place        built into joy
  Vendor       Joydev GmbH
  Network      none
  Items        read
  Commands     none

Allow? (y/N)
```

- **Place** is the file, and **Vendor** who signed it. `unknown` means that no signature joy knows is on the file: allow it only if you trust where you got it.
- **Network** lists the servers the plugin may contact.
- **Items** says whether it may `read`, `create` or `change` the items of the project. Encrypted items are never handed to a plugin.
- **Commands** lists the programs on your machine it may start, with all their arguments.
- **Environment** and **Identity** appear only when a plugin reads environment variables, or tells joy who you are.

`joy plugins enable <ID>` asks the same question right away. `--force` allows it without the question, and only a member who may manage the project can use it. Your answer counts on this machine, for this file at this place. joy asks again when an update wants more rights, when the file moves, and after every change of a file whose vendor is unknown.

If you say no, the plugin does not run, and joy does not ask again by itself. `joy plugins enable <ID>` does.

Only a person allows a plugin. An AI member is never asked; it is told to pass the command on to you. The same goes for a script without a terminal.

### Plugins that change items

A plugin that creates or changes items is also a member of the project. A member with the `manage` capability adds it once, for everybody:

```
$ joy plugins enable msplanner
...
Allow? (y/N) y
Passphrase:
msplanner is a member of this project now. Every member may use it.
```

After that everybody allows it on their own machine, and enters their passphrase once at the first use. This lets the plugin act for you. What it does is logged under its name together with yours. `joy project member` lists plugins below the persons, and its capabilities can be narrowed like those of any member. A plugin never holds `manage`, `jobs` or `delete`.

`joy plugins disable <ID>` takes a plugin that is a member out of the project again, if you have the `manage` capability. Otherwise, and for a plugin that only reads, it takes your permission back on this machine.

### Updating and removing

```sh
joy plugins update            # every installed plugin
joy plugins update msplanner  # only this one
joy plugins remove msplanner
```

The built-in plugins come with joy, so `joy update` renews them, and they cannot be removed. Where a package manager installed a plugin, joy names the command of that package manager instead.

`remove` deletes the file and your permission. The settings stay, so a plugin you install again has them. When a plugin and joy do not fit together, `joy plugins ls` and the plugin's commands say which of the two to update.

### Settings of a plugin

```sh
joy msplanner config                   # every setting and its value
joy msplanner config get interval      # only one; fails when it is not set
joy msplanner config set interval 15   # change one
joy msplanner config set interval none # take your value back
```

Every setting is one of two kinds, and the plugin says which. `joy <PLUGIN> config` shows the kind of each.

- A **global** setting is yours on this machine and the same in every project. It lies in `~/.config/joy/plugins/<ID>/config.yaml`. Setting it needs no project and no capability, and it writes nothing into a repository. A server's client ID is of this kind.
- A **project** setting belongs to one project. It is the same for everybody, lies in `.joy/plugins/<ID>/config.defaults.yaml` and is committed, and changing it needs the `manage` capability. Where a plugin marks it as your own value, it lies in `.joy/plugins/<ID>/config.yaml` instead, which Git ignores.

Only the place of its kind counts: a value in another file is not read. An AI member never sets a global setting.

A secret is never typed into the command: leave the value out, and joy asks for it. Passwords and tokens are kept in the keychain of your system, not in these files.

### Where plugins lie

joy looks in this order and takes the first file it finds:

| Place | Path |
|-------|------|
| Built in | inside joy |
| Project | `.joy/plugins/<ID>/<ID>.wasm` in the project; Git ignores it |
| You | `~/.local/share/joy/plugins/<ID>/<ID>.wasm`, on Windows `%LOCALAPPDATA%\joy\plugins\<ID>\<ID>.wasm` |
| System | `/usr/lib/joy/plugins`, or the place your package manager uses |

Where your own copy and a system copy come from the same vendor, the newer version counts. Directory and file carry the plugin's ID. To use a plugin you got as a file, install it with `joy plugins install <FILE>`, or put it at one of these places:

```sh
mkdir -p ~/.local/share/joy/plugins/digest
cp digest.wasm ~/.local/share/joy/plugins/digest/
joy plugins enable digest
```

joy never looks for plugins on your `PATH`. A file you refused is skipped, and the next place counts.

### Signing in to a Forge

A local project needs no forge at all. Once it has a remote on one, joy talks to it for chats, which fetch and push on every read and every message, and for `joy release publish`, which pushes the tag and creates the release. A project that sets `workflow.auto-git` to `push` adds a third: the push after every write.

The plugins `github`, `gitlab` and `gitea` do this. Allow the one your project needs:

```sh
joy plugins enable github
```

Often that is all. joy uses what is already there: your SSH keys, your Git credential helper, and the sign-in of `gh`, `glab` or `tea`. If none of them answers, sign in from joy:

```sh
joy github login                                # the server of this project, or github.com
joy github accounts                             # who is signed in, where, and with what
joy github logout --server github.com            # or --all for every server
joy gitlab login --server git.example.com       # your own GitLab
joy gitea login --server codeberg.org --account anna
```

On GitHub, `login` shows an address and a code:

```
Open https://github.com/login/device
Enter the code ABCD-1234
Waiting for you; the code is good for 15 minutes.
Signed in to github.com as anna.
```

You can open the address on any other machine too. Where a server has no such code, your browser opens and comes back to joy by itself.

On your own server joy is not registered. `login` then asks for an access token, which you create in your account there. To sign in through the browser instead, register an application for joy on the server and tell the plugin its client ID. It is a global setting, so it needs no project and no capability:

```sh
joy gitlab config set client-id <CLIENT_ID> --server https://git.example.com
```

A sign-in is good for reading and writing repositories. `--for read` asks for less, where the forge can tell the two apart; `--for create` and `--for release` ask for what creating a repository or publishing a release needs on top. When something needs more than your sign-in allows, joy says what is missing. To hand over a token instead of signing in, use `--token-stdin`: joy reads it from standard input, or asks for it in the terminal.

joy trusts the certificate authorities your system trusts; on Linux you can also name a certificate file with `joy config set ca.bundle <PATH>`, or a directory of them with `joy config set ca.directory <PATH>`.

On a machine where nobody can sign in, such as a CI runner, set the token as an environment variable: `GH_TOKEN` or `GITHUB_TOKEN` for github.com, `GH_ENTERPRISE_TOKEN` or `GITHUB_ENTERPRISE_TOKEN` for your own GitHub server, `GITLAB_TOKEN` and `GITEA_TOKEN` for the others.

You can sign in to several servers, and with several accounts on one server. `logout` ends only what joy itself holds. Where `gh`, `glab` or `tea` holds the sign-in, joy names the command that ends it.

### Example: Joy BI

Joy BI is built into joy. It reads the items and counts. It contacts no server and changes nothing.

```sh
joy bi report                 # the project over the last 8 weeks
joy bi milestone CB-MS-01     # progress, burndown and likely end
joy bi velocity 2w            # items done in a window: 48h, 30d, 2w, 3m
joy bi group priority         # remaining items by a field
```

`group` takes `status`, `type`, `priority`, `assignee`, `milestone` or `tag`:

```
$ joy bi group priority
Remaining items by priority
2 items remaining
medium  ████████████████████████████████████████  2
```

With `--json` the same answer comes as data.

### Example: MS Planner

MS Planner changes items, so a manager adds it to the project:

```sh
joy plugins install msplanner
joy plugins enable msplanner
joy msplanner config set client-id <CLIENT_ID>   # on a computer; see below
joy msplanner login                              # opens your browser
joy msplanner config set plan "<LINK>"           # a manager: the link to the plan
joy msplanner sync                               # syncs now
joy msplanner status                             # who is signed in, which plan, the last sync
```

MS Planner does not come with a client ID, the name of a program registered at Microsoft. On a computer you set it yourself with the first command; on a platform an administrator enters it. `login` then opens your browser for your Microsoft work account, and the sign-in counts for this project alone. A manager enters the link to the plan with `config set plan`. If your company has not approved MS Planner yet, `status` has a text to forward to its IT, and nothing is synced until it has approved. Nobody has tried this against Microsoft yet, so it may not work as described. The plugin's README has the rest.

## Bonus: Cross-Directory Queries (`-w`)

Joy normally operates on the project containing the current working directory. The global `-w / --working-dir <PATH>` flag runs a command as if you had `cd`'d into PATH first:

```sh
joy ls -w ../platform            # List items of the sibling project
joy roadmap -w ~/repos/jyn       # Roadmap of an unrelated project
joy log -w ../platform --limit 5 # Audit trail of another tree
```

PATH must contain a Joy project (a `.joy/` directory in itself or an ancestor); otherwise the command bails. Tab completion offers directory names after `-w`. This is the supported way to query across multiple projects without `cd` and without per-command repo shortcuts.

---

## Bonus: Shell Completions

Joy supports tab completion for commands, flags, and item IDs. Add one line to your shell config:

```sh
# Bash (~/.bashrc)
source <(COMPLETE=bash joy)

# Zsh (~/.zshrc)
source <(COMPLETE=zsh joy)

# Fish (config.fish)
source (COMPLETE=fish joy | psub)
```

After reloading your shell:

```sh
joy show CB-<TAB>                # Completes item and milestone IDs
joy sta<TAB>                     # Completes subcommands
joy ls --ty<TAB>                 # Completes flags
```

Tab completion replaces manual ID lookup; pair it with `joy ls` filters for fast navigation.

---

## Bonus: Machine-Readable Output

Every Joy command accepts a global `--json` flag. Default output stays human-readable; `--json` switches to a stable, structured envelope so scripts and CI never have to scrape display text.

```sh
joy ls --json                                # Same as joy --json ls
joy show CB-0001 --json                     # Single item as JSON
joy --json ls | jq '.data.items[].id'        # Pipe into jq
```

The shape is `{"version": 1, "data": ...}`. Within a major Joy release, fields are added but never removed or repurposed - consumers can rely on the keys they already use. CI scripts should always consume `--json`, not display output.

---

## Command Reference

| Command | What it does |
|---------|-------------|
| `joy init` | Initialize or onboard into a project |
| `joy add <TYPE> <TITLE>` | Create an item |
| `joy ls` | List and filter items |
| `joy` | Board overview |
| `joy show <ID>` | Item detail view |
| `joy edit <ID>` | Modify an item |
| `joy find <TEXT>` | Search items by text |
| `joy status <ID> <STATUS>` | Change item status |
| `joy start/submit/close <ID>` | Status shortcuts |
| `joy reopen <ID>` | Reopen a closed/deferred item |
| `joy rm <ID>` | Delete an item |
| `joy assign <ID> [MEMBER]` | Assign item to member |
| `joy comment <ID> [TEXT]` | Add comment (opens $EDITOR if TEXT omitted) |
| `joy comment edit <ID> <N> [TEXT]` | Replace comment #N |
| `joy comment rm <ID> <N> [--force]` | Delete comment #N |
| `joy deps <ID>` | Manage dependencies |
| `joy milestone` | Manage milestones |
| `joy board [show <ID\|TITLE>]` | The kanban, or a board by ID or title: the fixed boards `kanban`, `roadmap`, `jobs`, `decisions`, `ideas`, or a saved one |
| `joy board add <TITLE> --group <GROUP>` | Create a saved board (`--groups`, `--tiles` or `--list`, filter options, `--everyone` with manage) |
| `joy board ls` | List the boards you see, ID first, and whose they are |
| `joy board edit <ID>` / `rm <ID>` | Modify or delete a saved board (`edit` takes `--pin` to write filter options into it and `--unpin` to take them back) |
| `joy board share <ID> <MEMBER>` / `unshare <ID> <MEMBER>` | Add or remove a member; the last member stays |
| `joy kanban` | The kanban board (items by status) |
| `joy roadmap` | The roadmap board (items by milestone, nested by parent) |
| `joy log` | Event log (audit trail) |
| `joy log flush` | Fold the closed UTC days into one file per day |
| `joy log verify` | Check the checksums and links of the log files |
| `joy release bump <BUMP>` | Step 1: patch version strings in configured files |
| `joy release record <BUMP> [--force]` | Step 2: record, commit, tag (local only); `--force` without asking |
| `joy release publish [--forge VALUE]` | Step 3: push + create the forge release (auto-detects forge from git remotes; `--forge` overrides per run) |
| `joy release show [VERSION]` | Show a release or preview the next |
| `joy release ls` | List all releases |
| `joy project` | View/edit project info and members |
| `joy project get/set <KEY> [VALUE]` | Read or write a project field (e.g. `forge`, `language`, `docs.*`) |
| `joy config` | Show or modify configuration |
| `joy ai init` | Set up AI tool integration |
| `joy chat new <TITLE>` | Start a personal chat |
| `joy chat new <TITLE> --team` | Start a team chat for the whole project |
| `joy chat ls` | List your chats |
| `joy chat show <CHAT>` | Read a chat and mark it read (`--unread`, `--last N`, `--since 2h`) |
| `joy chat send <CHAT> <TEXT>` | Send a message |
| `joy chat info <CHAT>` | Participants and read state |
| `joy plugins ls` | List the plugins with their place, vendor and rights |
| `joy plugins install/update/remove <ID>` | Install, update or remove a plugin on this machine |
| `joy plugins enable/disable <ID>` | Allow a plugin, and add one that changes items to the project, or take that back |
| `joy <PLUGIN> <COMMAND>` | Run a command of a plugin |
| `joy <PLUGIN> config` | Show or modify the settings of a plugin |
| `joy github login` / `logout` / `accounts` | Sign in to a forge, sign out, or list the accounts; the same for `gitlab` and `gitea` |
| `joy update` | Update the joy binary and refresh joy-managed state |
| `joy update --check` | Read-only audit of every joy-managed artefact |
| `joy tutorial` | You are here |

Every command accepts `--user <MEMBER>` to name the member for that one call. Every command accepts the global `-w / --working-dir <PATH>` flag to run as if started from PATH.

See also: `joy --help`, `joy <command> --help`, and the documentation at [joyint.com/joy/docs](https://joyint.com/joy/docs).
