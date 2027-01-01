<p align="center">
  <a href="https://joyint.com/joy/"><picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/assets/banner-dark.svg">
    <img src="docs/assets/banner-light.svg" alt="Joy. Your product backlog, versioned like your code." width="100%">
  </picture></a>
</p>

<p align="center">
  <a href="https://github.com/joyint/joy/releases/latest"><img src="https://img.shields.io/github/v/release/joyint/joy?color=12b9a8&label=release" alt="Latest release"></a>
  <a href="https://crates.io/crates/joy-cli"><img src="https://img.shields.io/crates/v/joy-cli?color=12b9a8" alt="crates.io"></a>
  <a href="https://github.com/joyint/joy/actions/workflows/ci.yaml"><img src="https://github.com/joyint/joy/actions/workflows/ci.yaml/badge.svg" alt="CI"></a>
  <a href="./LICENSE"><img src="https://img.shields.io/badge/license-MIT-12b9a8" alt="MIT license"></a>
</p>

<p align="center">
  <a href="https://joyint.com/joy/">Website</a> ·
  <a href="https://joyint.com/joy/docs/">Docs</a> ·
  <a href="#install">Install</a> ·
  <a href="#quick-start">Quick start</a> ·
  <a href="#working-with-ai-tools">AI tools</a> ·
  <a href="docs/user/Tutorial.md">Tutorial</a>
</p>

# Joy

**Terminal-native product management that lives in your Git repo.**

Joy is a small Rust CLI that keeps your backlog next to your code: epics, stories, tasks, bugs, milestones and decisions are YAML files in `.joy/`, versioned with Git. No server, no account, no browser tab. Your AI coding tools work the same backlog, under an identity of their own and with a log of who did what.

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/assets/demo-dark.svg">
    <img src="docs/assets/demo-light.svg" alt="Terminal: joy roadmap in the Scientific Calculator demo project" width="646">
  </picture>
</p>

## Why Joy

- **Your backlog is in the repo.** An item is a small YAML file. It branches, merges and reviews like code, and `git log` is its history. Clone the repo and you have the whole project, offline.
- **It merges.** Two branches that touch the same item combine field by field instead of leaving conflict markers. `joy init` sets this up in your clone; a pull request the forge cannot merge, you merge in your clone and push.
- **AI tools are members, not ghosts.** `joy ai init` sets up Claude Code, GitHub Copilot, Qwen Code, Mistral Vibe and Google Antigravity. Each one acts under its own name (`claude`) with a delegation token you issue, and every change records who delegated it.
- **Fast and scriptable.** Ten core commands cover daily use, every command takes `--json`, and a commit-msg hook ties commits to items.
- **Private where it has to be.** `joy crypt add` encrypts single items or paths end to end. They stay ciphertext in the working directory, in every commit and on the forge.

## Install

macOS and Linux (installer):

```sh
curl -fsSL get.joyint.com/joy | sh
```

The installer of the latest release puts `joy` and its forge connector `joy-forge` into `~/.local/bin` and adds that directory to your PATH in the shell profile (no administrator rights).

macOS and Linux (Homebrew):

```sh
brew install joyint/tap/joy
```

Windows (winget):

```powershell
winget install -s winget joyint.joy
```

Windows (installer): `joy-cli-x86_64-pc-windows-msvc.msi` from the [release page](https://github.com/joyint/joy/releases/latest).

On Windows, call `joy.exe`, never a bare `joy`: in PowerShell a bare `joy` opens the Windows Game Controllers panel (`joy.cpl`).

Debian, Ubuntu (.deb) and Fedora, openSUSE (.rpm): the package `joyint-joy` from the [release page](https://github.com/joyint/joy/releases/latest).

Arch Linux (AUR):

```sh
yay -S joyint-joy-bin
```

Everywhere else: the archive for your system from the [release page](https://github.com/joyint/joy/releases/latest), with `joy` and its forge connector `joy-forge` side by side.

<details>
<summary>Updates</summary>

Installed with the installer, joy updates itself: `joy update`. Everything else is upgraded by what installed it, and `joy update` names the command: `brew upgrade joyint/tap/joy`, `winget upgrade -s winget joyint.joy`, the newer .msi, the newer .deb or .rpm, your AUR helper (`yay -Syu`), or the newer archive. Either way it refreshes the joy-managed files of the clone you run it in.

From source: `cargo install joy-cli`.

</details>

## Quick start

```sh
cd my-project && joy init

joy add epic "User accounts"
joy add story "User login" --parent MY-0001 --priority high
joy start MY-0002        # -> in-progress, assigned to you
joy submit MY-0002       # -> review
joy close MY-0002
joy                      # the board
```

What that leaves in your repository is plain text:

```yaml
# .joy/items/MY-0002-55-user-login.yaml
id: MY-0002-55
title: User login
type: story
status: closed
priority: high
parent: MY-0001-12
```

Item ids carry a short suffix (`MY-0002-55`); in commands the number is enough.

`joy tutorial` walks through the rest: dependencies, milestones, releases, members and capabilities.

### Joining an existing project

```sh
git clone <repo-url> && cd <repo>
joy init     # installs commit-msg hook, sets up git hooks path
joy ai init  # optional: configure AI tool integration
```

`joy init` detects the existing project and switches to onboarding mode - it installs the commit-msg hook and sets `core.hooksPath` without touching project data. If your repository already had hooks (husky, lefthook, pre-commit), Joy remembers their path and runs them after its own check, and says so once.

## Working with AI tools

```sh
joy ai init
```

This detects the AI coding tools you have installed, writes their instruction files and the `/joy` skill, and registers each tool as a project member. From then on an agent picks up items, moves them through the workflow and comments like anyone else on the team, and the event log shows it:

```
[claude delegated-by:you@example.com]
```

AI members can do what you allow them to (plan, implement, review, ...), but never manage the project: adding members and changing settings stays with humans. `joy ai tutorial` is the guide the agents read themselves.

## What else is in the box

| | |
|---|---|
| **Boards and views** | `joy` for the kanban board, `joy ls --tree`, `joy roadmap`, `joy board show decisions`, `joy find` |
| **Milestones and releases** | `joy milestone`, and `joy release` to bump versions, write the release record and publish to your forge |
| **Audit log** | `joy log` - an event log versioned with the project, checksummed per file and checked by `joy log verify` |
| **Members and gates** | `joy project` - capabilities per member, status rules that require a human sign-off |
| **Encryption** | `joy crypt` - selective end-to-end encryption of items and paths |
| **Team chats** | `joy chat` - sealed chats that live in the repository |
| **Forges** | `joy github login`, and the same for `gitlab` and `gitea` |
| **Plugins** | `joy-<name>` executables on your PATH that implement Joy's plugin interface |

## Documentation

- [Tutorial](docs/user/Tutorial.md) - the full walk-through, also available as `joy tutorial`
- [VISION.md](./VISION.md) - product vision and data model
- [ARCHITECTURE.md](./ARCHITECTURE.md) - technical overview
- [CONTRIBUTING.md](./CONTRIBUTING.md) - conventions, testing, release

More on [joyint.com/joy/docs](https://joyint.com/joy/docs/):

- [Workflow](https://joyint.com/joy/docs/workflow/) - the six statuses, the verb shortcuts, gates and jobs
- [Features](https://joyint.com/joy/docs/features/) - the feature list with CLI examples
- [Use cases](https://joyint.com/joy/docs/use-cases/) - how developers and teams use Joy in practice
- [Plugins](https://joyint.com/joy/docs/plugins/) - writing `joy-<name>` plugins (joy-bi is the reference)
- [Applications](https://joyint.com/joy/docs/applications/) - the CLI, the Joyint app and VS Code

Architecture decisions are tracked as Joy decision items in this repository; run `joy board show decisions` to list them.

## Status

Joy is pre-1.0 and under active development. It is built and managed with itself: the backlog of this repository is in [`.joy/`](./.joy), so `joy` in a clone shows you what we are working on.

Joy is part of the [Joyint](https://github.com/joyint) ecosystem. Website: [joyint.com/joy](https://joyint.com/joy/).

## License

MIT. See [LICENSE](./LICENSE).
