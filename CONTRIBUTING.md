# Contributing

How we develop and deliver Joy: workflow, decisions, documentation rules, coding conventions, testing, CI/CD, and commit messages. This document is self-contained.

For the product vision and data model see [VISION.md](./VISION.md); for the technical overview see [ARCHITECTURE.md](./ARCHITECTURE.md).

## How We Work

Every change is tied to a Joy item; this is what makes the audit trail usable. The loop:

1. **Pick or create an item.** Found a bug or a needed change? `joy add bug "..."` before touching code.
2. **Plan it.** `joy comment <ID> "Plan: ..."`.
3. **Start it.** `joy start <ID>` before writing code.
4. **Implement and commit.** Each commit references the item ID (see [Commit Messages](#commit-messages)).
5. **Record the result.** `joy comment <ID> "[x] done this, [x] done that"`.
6. **Close it.** `joy close <ID>` after the work is committed.

Never change code without an item; untracked changes are invisible to governance.

At the start of a task, read the relevant decisions: `joy board show decisions` in this repository, and the ecosystem-wide decisions the maintainers point you to. They are binding policy.

## Architecture Decisions

Architecture decisions are recorded as Joy **decision items**, not as markdown files. Each is titled `ADR: <topic>` and referenced by its item id and title (for example `JOY-01CC-94 - ADR: Git as sync backend`), resolvable with `joy show <ID>`.

A decision is an **ADR** when it records an architecturally significant choice: structure, dependencies, interfaces and contracts, data formats, or a cross-cutting property (security, licensing, naming). Process, triage, or naming-confirmation decisions are plain decisions without the `ADR:` prefix.

Keep ADRs few. Every decision is read at the start of every session (`joy board show decisions`), so each one costs every session that follows. A UI interpretation, a design call taken or re-taken while working a story, or a rule that only the one story needs belongs in that story or as a comment on its item, not in an ADR.

An ADR lives in the project whose code or contract it governs; genuinely cross-subproject ADRs (naming, open-core licensing, terminology, the AI governance taxonomy, the documentation and source-of-truth conventions) are kept by the maintainers and apply here too.

## Documentation Rules

The repository documents are README.md, VISION.md, ARCHITECTURE.md, and this file. They are a **first, comprehensive orientation, not the specification**; the specification lives in the Joy items, and the code is the ground truth.

- **README is user-facing only.** No technical detail; link to ARCHITECTURE.md where needed.
- **No code duplication in docs.** Do not copy code, signatures, or config schemas; reference the concrete files instead.
- **Describe what exists.** Document the actual code and the real relationships (for example, that AI agents invoke the `joy` CLI); do not document absent or unimplemented features. Ground every concrete claim (crates, commands, models) in the code and the concept docs, not in older docs or crate names.
- **Items first.** What can live in a Joy item belongs there: designs, decisions and above all ADRs. A further document under `docs/` is the exception: write one only where it really earns its place, and link it from one of the main documents.
- **Cite Joy items** in text by id and title (for example `JOY-01CC-94 - ADR: Git as sync backend`).
- **Commits cite items.** Commit messages refer to Joy items by id, not to sections of a document.
- **External documents** are not scattered inline; collect them in a closing `## References` section.
- **No emoji** in technical docs or commit messages (README and user-facing materials may use them sparingly). The CLI's emoji are a runtime feature, configurable and deactivatable.
- **No ASCII diagrams or box-drawing.** Use Mermaid. File-tree listings with standard tree characters are fine, since they show real filesystem structure.

## Coding Conventions

**Comments explain function.** A comment says what the code does where the code does not show it, as briefly as possible. History, reasons for decisions, dates, names and Joy item ids do not belong there; `git blame` leads to the item. `just check` enforces this for ids, names and dates. No Joy item id in text a user sees.

**Fix root causes, not symptoms.** Do not add workarounds, feature flags, or conditional logic for temporary problems. If something is missing, create it; if something is broken, fix it. The codebase should reflect the intended state, not the current gaps.

**Comments explain function.** A comment says what the code does where the code does not show it, as briefly as possible. History, reasons for decisions, dates, names and Joy item ids do not belong there; `git blame` leads to the item.

### Rust

- **Edition:** 2021 (or latest stable).
- **Formatting:** `rustfmt` with default settings; run `just fmt` before committing.
- **Linting:** `clippy` with `-D warnings` on all targets and features (`just lint`), with `#[deny(clippy::all)]` in library crates.
- **Naming:** types `PascalCase`, functions and modules `snake_case`, constants `SCREAMING_SNAKE_CASE`, crates kebab-case (`joy-core`).
- **Error handling:** library crates (`joy-core`) use `thiserror` enums; the CLI (`joy-cli`) uses `anyhow`. No `unwrap()` or `expect()` in library code (allowed in tests and CLI `main()` only).
- **Dependencies:** minimize; every new dependency must justify its inclusion.

### CLI Output Style

All command output goes through the shared helpers in `crates/joy-cli/src/color.rs`; never write raw ANSI codes or hardcode widths. Commands that print structured data open with a full-width header and close with a footer; sub-sections use an underlined section heading; key-value pairs are aligned. Status is shown with check/warn/cross marks. All colour respects the `output.color` setting and `NO_COLOR`, and the width comes from `terminal_width()`.

## License Headers

Every source file starts with an [SPDX](https://spdx.dev/learn/handling-license-info/) header on the first line, before any attributes or imports, separated by one blank line:

```rust
// Copyright (c) 2026 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT
```

## Testing

There are three kinds of tests and they are never mixed.

- **Unit tests** check small things: a function, a module, a single graphical
  component. They need NO INFRASTRUCTURE.
- **Component tests** check the interfaces of the product, without a graphical
  surface. Whatever lies beyond the interface is a mock that lives in test
  code. They need NO INFRASTRUCTURE.
- **End-to-end tests** act as the user and check the product complete, exactly
  as the customer has it. Only they may need infrastructure: a database, a
  container, a started server, the network, a third-party service, a built
  binary, a browser or a display.

A test that needs any of it is an end-to-end test and drives the real
product from outside. A unit or component test never skips; an end-to-end
test fails when its environment is missing. Every test recipe runs as an invented person: a home of its own, none of your accounts, keys or settings, and forge tokens that are none. A test that needs a repository or a forge runs against a stand-in at an invented address, never a real one. Test code never ships. Mocks, fakes and fixtures live
in test code only, and product code has no switch, flag or path that exists
for tests. A demo is not a test and a test is not a demo.

| Command | Runs |
|---|---|
| `just check` | format check, lint, the static guards, the unit and component tests |
| `just test-units` | the unit tests |
| `just test-components` | the component tests |
| `just test` | unit and component tests, with the coverage statistics |
| `just test-end-to-end [group]` | the end-to-end tests: all, or one group |

`just check` is the gate before every push. The end-to-end tests run on demand,
before a hand-over for validation and in the nightly run (see
[Release process](#release-process)).

**In this repository** `just check` also syncs the tutorial copy and
type-checks the Windows-only code. `just check` and `just test-end-to-end`
pass at once when exactly these inputs passed before (for the end-to-end
tests: this selection, `all` or a group); `--force` runs
them anyway. Unit tests are the `#[cfg(test)]` modules in `src/`; component
tests are `crates/<crate>/tests/components/`, against mocks from the test
crates `joy-test-env` and `joy-forge-fake`, which nothing shipped depends on.
`joy_test_env::isolate!` in the root of every test binary keeps the
developer's session, forge CLI and keychain out of every case (`just
guard-test-env` holds it). End-to-end groups, in `tests/end-to-end/`, all
against the release build:

| Group | Needs |
|---|---|
| `rust` | Rust; starts `joy` and `joy-forge`, forge servers on the loopback interface |
| `bats` | bats, python3; drives `joy` from a shell against a fake forge |
| `install` | installs joy as a customer does. Windows: winget. Elsewhere: the installer script, fresh and as `joy update`, against a local release; on Linux also nfpm, dpkg-deb, rpm (builds and checks the .deb and .rpm) |
| `release` | bats, jq; `just release` and `just distribute` against a local `origin`, joy, cargo, gh and crates.io stood in |

A filter after the group narrows it (a nextest filter for `rust`, a bats
`--filter` for `bats`). A fake forge on the loopback interface is harness:
test code the product talks to as it talks to a real forge. Every run goes
through cargo-nextest, which gives each case a process of its own.

## Development workflow

### Branching model

`main` is always the newest state; every change arrives in it by pull request.

A branch `integration` marks the commit that is currently being validated, together with the other Joyint products, before a release. The maintainers' tooling moves it; nobody commits on it, and it only moves forward.

A fix for something found during validation branches off `integration` and goes by pull request into `main`, merged with a merge commit, never squashed, so the fix commit stays reachable from `integration`.

### Release process

Each test depth has its moment:

- **While you work.** `just check` is the gate before every push: it runs the toolchain check, tutorial sync, format check, lint, the guards and `just test`. Do not push a red tree.
- **Pull request.** CI runs the same checks (format check, lint, the unit and component tests on Linux and Windows). The end-to-end tests never run on a pull request.
- **Before validation.** Nothing is handed on for validation by people before every automated test is green: `just check` and the complete end-to-end chain (`just test-end-to-end`, groups `rust`, `bats` and `install`). Validation then never finds what an end-to-end test would have shown. Validation happens on the maintainers' integration environment, together with the other Joyint products.
- **Nightly.** On GitHub's runners CI runs every test on Linux, macOS and Windows on `main` every night: the unit and component tests and the end-to-end groups `rust`, `bats` and `install`. So it answers whether a release would be possible right now on every system joy ships for. A case that cannot run on a system says so with a skip that names the reason.
- **Release.** Only from a validated state. Joy ships as crates and binaries and is not deployed; how a release is cut is described under "CI/CD and Release" below.
- **Hotfix (exception).** A precise fix into a validated, tested state may be released after `just check` alone.

## CI/CD and Release

Releases are cut from the branch `integration`: the state that passed every automated test and was validated. `main` may be ahead of it.

1. `git switch integration && git pull --ff-only`
2. `just release minor --dry-run` (or `patch`, `major`; a prerelease as a second word: `just release minor rc1`): only the overview, the old and the new version and the closed items the release holds. It changes nothing.
   `just release minor --test-run` goes further: it takes every step here, publishes nothing and puts the checkout back as it was.
3. `just release minor`: shows the same overview, asks once and does exactly that. It tests nothing and updates no third-party dependency. It commits joy's generated files (`.joy/`), writes the new version into the version files, refreshes the workspace's own entries in `Cargo.lock`, packages and verifies the crates (`cargo publish --dry-run`), records the release and tags it, and pushes `integration` and the tag. A release is made of closed items: without any since the last one there is none.
   `just release minor --force` asks nothing. Until the release is recorded, a failure puts the checkout back.
4. The tag starts `.github/workflows/release.yml`, which builds the archives, the installers, the Homebrew formula and the Linux packages and creates the forge release with them. It goes no further.
5. Once that build is green: `just distribute`. It shows which version goes to which channel and what is not possible yet, asks for each one and starts only what is confirmed: crates.io (uploaded from here, from the tag and never from the checkout), winget, Homebrew, the AUR and packages.joyint.com/joy for apt and dnf (each a run of `.github/workflows/distribute.yml`). `--dry-run` only shows, `just distribute <version>` names an older version; a channel that has a newer one refuses it. A red build blocks every channel, crates.io included. The crates wait until the ones of crypt that this version was built with are on crates.io. A prerelease goes to crates.io only.
6. After the release: merge `integration` into `main` with a merge commit, then update the third-party dependencies on `main`, committed only when `just check` stays green.

**A step failed.** Put the cause right and run `just release` again: a tagged commit is only published again. Run `just distribute` again as well: crates already on crates.io are skipped, and a channel that was served is not offered again. `just release` stops with one line when the checkout is not on `integration`, when `origin` has no `integration`, or when the local `integration` is behind `origin/integration`.

**Fixes during validation** branch off `integration` and are merged into `main` with a merge commit, never squashed. Every release draws a new version, a hotfix too.

**Tests.** `just test-end-to-end release` runs `just release` and `just distribute` against a local `origin`, with joy, cargo, gh and crates.io stood in. Only a real release shows crates.io, the forge, the tag build and the runs of `distribute.yml`.

Between releases, `.github/workflows/nightly.yml` builds the current `main` for the same targets every night when `main` moved (and on demand), and `.github/workflows/integration-build.yml` builds the commit the project's integration pins. Both keep the archives as artifacts of the run, one per platform (`joy-nightly-<target>`, `joy-integration-<target>`), for 90 days. Signed in to GitHub, download them from the Artifacts section of the run's page, or with `gh run download <run-id> -R joyint/joy -n <name>`. The integration build also carries the installers of a release, `joy-integration-installers`: both scripts and the .msi. Nothing is published.

## Commit Messages

Conventional commits: `type(scope): description`. Types: `feat`, `fix`, `refactor`, `test`, `docs`, `chore`, `ci`. Scopes: `core`, `cli`, `ai`, `docs`.

Every commit subject references at least one Joy item id (for example `JOY-0042-AB`), or `[no-item]` for infrastructure commits with no logical backlog item. A `commit-msg` hook enforces this. No emoji.

AI members end delegated commits with this trailer:

```
Delegated-By: <operator email from the token redemption>
```

The acting Joy identity is `data.member` from token redemption; `data.session_env` authorizes writes. `Co-Authored-By` is optional and may be supplied by the AI tool itself.

Examples:

```
feat(core): add dependency cycle detection [JOY-0042-AB]
fix(cli): handle missing .joy/ directory gracefully [JOY-0015-9C]
chore: bump dependencies [no-item]
```

## References

- [VISION.md](./VISION.md), [ARCHITECTURE.md](./ARCHITECTURE.md), [README.md](./README.md)
- [Joyint ecosystem](https://github.com/joyint)
