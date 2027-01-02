# Joy - Architecture

Joy is a terminal-native, git-native product-management tool. Its data model lives in `joy-core`, a library crate shared with [Jyn](https://github.com/joyint/jyn).

This document is an **orientation, not the specification**: the specification lives in the Joy items (`joy ls`, `joy show <ID>`), and where this document and the code disagree, the code wins.

**Cross-cutting decisions:** architecture decisions that span the Joyint ecosystem (naming, open-core licensing, terminology, the five-pillar AI governance taxonomy, the documentation and source-of-truth conventions) live as decision items in the **Joyint umbrella project** and apply here as well. Consider them alongside this repository's own decisions (`joy board show decisions`).

For the product vision and data model see [VISION.md](./VISION.md); for conventions, testing, and release see [CONTRIBUTING.md](./CONTRIBUTING.md).

## Technology Stack

Rust (edition 2021, latest stable toolchain), built as the `joy` binary and its forge connector `joy-forge`. Key libraries by role: **clap** (CLI and shell completion), **serde** + **serde_yaml_ng** (YAML for `.joy/` files, JSON for machine output), **git2** (every Git and forge contact, no git process), **thiserror** (typed errors in library crates) and **anyhow** (CLI error propagation), **insta** (snapshot tests). The exact, current versions are in [`Cargo.toml`](./Cargo.toml); this document does not restate them.

### Versioning Policy

Dependencies are pinned to their current stable major.minor. Stable minor releases are tracked and adopted promptly; major upgrades are evaluated as architecture decisions.

## Components

The MIT-licensed crates (`crates/`); the two the others build on:

- **joy-core** - the shared foundation. Data model (`model/`), YAML storage and project-root detection (`store.rs`), item and milestone logic with collision-safe IDs and dependency-cycle detection (`items.rs`, `milestones.rs`), status workflow and capability gates (`guard.rs`), identity and delegation auth (`identity.rs`, `member_id.rs`, `members_file.rs`, `auth/`), client-side encryption usage (`crypt.rs`; the implementation is the separate [crypt](https://github.com/joyint/crypt) project), VCS and forge integration (`vcs/`, `git_ops.rs`), the append-only audit log (`event_log.rs`), embedded-file sync (`embedded.rs`), templating (`templates.rs`), and schema migrations (`migrations/`). Jyn's `jyn-core` depends on this crate and extends `Item` with recurrence.
- **joy-cli** - the `joy` binary: CLI commands (`commands/`, clap), semantic colour output, shell completion, and forge and release helpers; and the `joy-forge` connector binary.

Beside them: **joy-model** (member references and interaction levels, shared with the browser build), **joy-ai** (AI tool setup and the turn engine), **joy-chat** and **joy-chat-store** (the sealed chats and their Git storage), **joy-forge-net** with **joy-github**, **joy-gitlab** and **joy-gitea** (the forges `joy-forge` carries), **joy-plugins** (runs plugins, which are WebAssembly modules, with the rights a person allowed), **joy-telemetry**, **joy-process**, and for tests only **joy-test-env**, **joy-test-plugin** and **joy-forge-fake**.

The plugins themselves are a workspace of their own, `plugins/`, built for `wasm32-wasip2`: the SDK (`sdk`), **bi**, **msplanner** and an example. Their interfaces are the WIT files in `crates/joy-plugins/wit`.

AI members use Joy the way humans do: an AI agent (for example Claude Code) invokes the `joy` CLI for its work on the item store - `joy show`, `joy ls`, `joy add`, `joy comment` - and `joy-core` governs those calls exactly as it governs a human caller (capabilities, status gates and `allow_ai`, signed delegation, and the audit log). The agent's execution sandbox and orchestration, and the platform's server side, live in the separate, commercially licensed platform and app projects.

**The limit on a person's own machine.** These checks hold for callers that go through the `joy` CLI. They do not protect against a program that runs as the same operating-system user as the person. Such a program can read the session file of a signed-in person (for the lifetime of a session it holds the identity seed, so that chats open without asking for the passphrase again), it can write a session file of its own, and it can edit the YAML files under `.joy/` directly. Joy does not claim to prevent that. What makes such an act visible is the audit: a change without its guard entry in the log is what the planned Judge, a separate auditor, reports; and on a platform the server and the forge decide what is accepted. The log files under `.joy/logs/` carry a checksum each and flush files name the one before them with its checksum, so `joy log verify` finds a line changed by hand; whoever can write the files can also compute new checksums, so this shows mistakes and careless edits, and proving more is the Judge's part. Each clone writes its own log file per branch and UTC day (the name is computed from the branch, the machine and the folder), so the log merges without a conflict; `joy log flush` folds closed days into one immutable file per day, and when an item last changed is derived from the log rather than kept in the item file.

`joy ai init` writes one set of instructions for all AI tools: joy's block in the root `AGENTS.md` and the skill in `.agents/skills/joy/`. Claude Code skips `AGENTS.md` where it finds an instruction file of its own and reads skills only from `.claude/skills/`, so it gets a block in `.claude/CLAUDE.md` that imports `AGENTS.md` and a copy of the skill. Settings and agent definitions stay per tool. The instructions name no tool; authentication determines each agent's Joy identity. The block is managed by `managed_block.rs`, which leaves every byte around it alone. A generated `AGENTS.md` is hidden through the clone's `info/exclude`, never through `.gitignore`, so a team's own is not. Former layouts are known only to `migrations/ai_tools`, which runs with the refresh of each tool because these files differ per checkout.

```mermaid
graph TD
    CORE[joy-core<br/>data model, storage, status + gates,<br/>identity/auth, vcs/forge, audit log]
    CLI[joy-cli<br/>joy and joy-forge binaries]
    JYN[jyn-core<br/>external: extends Item with recurrence]
    APP[app<br/>external: Tauri app]

    CORE --> CLI
    CORE --> JYN
    CORE --> APP
```

Multiple CLI instances can run at once; each reads and writes individual YAML files, and file-level locking in `joy-core` prevents concurrent writes to the same item.

## Repository Structure

```
joy/
├── Cargo.toml              # workspace root (members, shared deps)
├── README.md  VISION.md  ARCHITECTURE.md  CONTRIBUTING.md  SECURITY.md
├── crates/
│   ├── joy-core/           # shared library (data model, storage, auth, vcs, guard)
│   ├── joy-cli/            # the `joy` and `joy-forge` binaries
│   ├── joy-ai/             # AI tool setup, turn engine
│   └── ...                 # the crates listed above
├── docs/                   # public, longer-form docs (e.g. user/Tutorial.md)
├── tests/end-to-end/       # end-to-end tests against the release build (see CONTRIBUTING.md)
├── .github/workflows/      # CI
└── justfile                # task runner
```

## Sync and Data Flow

The CLI and the Tauri app operate on a local `.joy/` directory through `joy-core` as a Rust library, reading and writing the files directly. Synchronisation is Git: the data is versioned YAML carried as Git history and travels with the repository's push and pull (see `JOY-01CC-94 - ADR: Git as sync backend` for the rationale); forge sign-in and forge API calls go through the `joy-forge` connector. The `joy` CLI does not talk to the platform; the platform runs `joy-core` on its own checkout of the same repository.

Every host says once, at its entry point, who is behind the process (`joy-core/src/host.rs`): `Interactive` (a person at the terminal or in the app), `Background` (a hook, a worker, a server; the default) or `Delegated` (a live delegation session, also in a terminal). Only an interactive host is asked a question. For the other two the host key question is not installed: an unknown host key is refused, and the refusal names the fingerprint, the `known_hosts` file and the line to add.

## Security

- **Credentials and configuration.** Secrets live in `credentials.yaml` (gitignored, `0600`); settings live in `config.yaml` (committed). Both exist at a global level (`~/.config/joy/`) and a project level (`.joy/`), with project values overriding global ones.
- **Identity and authorization.** A member is known by e-mail address and proves it with a key derived from their passphrase (`joy auth` starts a session); AI members are known by their name (`claude`). Human-to-AI delegation uses per-delegator, per-session tokens. See the auth decisions `JOY-01CD-DA`, `JOY-01E0-2E`, `JOY-01E1-E7`, and `JOY-01E3-6B` (pseudonymized identity for GDPR erasure).
- **Encryption.** Project data can be selectively end-to-end encrypted on the client; `joy-core` consumes the encryption layer, whose implementation is the [crypt](https://github.com/joyint/crypt) project.
- **Runtime gates.** `joy-core/src/guard.rs` is the single point that enforces status-transition gates, capabilities, and the `allow_ai` flag (for example, AI can create items but a human approves them into the backlog).
- **AI governance.** Joy's governance rests on five pillars (Trustship, Guardianship, Orchestration, Traceability, Settlement); see [VISION.md](./VISION.md#ai-governance-the-five-pillars).

## Configuration Reference

Configuration is data, not code, and is not restated here. The authoritative shapes are the committed template files: `.joy/project.yaml` (roles, status-rule gates) and `.joy/config.yaml` (sync, output, AI tool settings) follow the templates under `joy-core`'s `data/` (`project.defaults.yaml` and `items/_base.yaml`). Roles are e-mail addresses. Item IDs are not stored; the next ID is derived at runtime from existing filenames, prefixed with the project acronym (`ACRONYM-XXXX`, `ACRONYM-MS-XX` for milestones).

## Architecture Decisions

Architecture decisions are Joy **decision items in this repository**, each titled `ADR: ...`. Run `joy board show decisions` for the current list and `joy show <ID>` for context. Foundational ones:

- `JOY-01CA-FA - ADR: YAML over SQLite for data storage`
- `JOY-01CC-94 - ADR: Git as sync backend`
- `JOY-01CE-88 - ADR: VCS abstraction layer`
- `JOY-01CF-48 - ADR: YAML-aware merge strategy for conflict resolution`
- `JOY-01D0-EB - ADR: .joy/ directory versioning policy`
- `JOY-01D4-42 - ADR: Capabilities over roles for AI agent abstraction`
- `JOY-01D7-4C - ADR: Guard as a joy-core module for centralized runtime validation`
- `JOY-01DC-E4 - ADR: Collision-safe item IDs with title-hash suffix`
- `JOY-01CD-DA - ADR: E-mail as user identity with OAuth authentication`
- `JOY-01E3-6B - ADR: Pseudonymized member identity for GDPR erasure`

Jobs, chats and schema changes:

- `JOY-01EA-2C - ADR: git-native AI job and agent data model`
- `JOY-01FE-37 - ADR: job as a first-class item type (multi-item scope, attempts, jobs capability)`
- `JOY-01F1-B0 - ADR: chat record schema and persistence cadence`
- `JOY-01F5-78 - ADR: shared vs personal chat state split`
- `JOY-0244-9E - ADR: Transitional schema compatibility lives only in src/migrations`

## Performance Targets

- `joy` overview: < 100 ms on a project with 100 items
- `joy ls`: < 50 ms for an unfiltered list
- `joy add`: < 200 ms including file write and Git staging

## References

- [VISION.md](./VISION.md), [CONTRIBUTING.md](./CONTRIBUTING.md), [SECURITY.md](./SECURITY.md)
- Joyint umbrella project (not public) - cross-cutting decisions and ecosystem docs
- [Jyn](https://github.com/joyint/jyn) - consumer of `joy-core`; [crypt](https://github.com/joyint/crypt); platform and app (not public)
