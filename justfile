# Joy -- Task Runner
# See CONTRIBUTING.md for how joy is developed and tested

# Load `.env` so release recipes can read credentials like
# CARGO_REGISTRY_TOKEN from the environment. just searches from the
# working directory upward and uses the closest file, so a local
# `joy/.env` wins and otherwise the umbrella's `.env` is picked up.
# This makes `just distribute` work when run directly inside this
# submodule, not only through the umbrella's distribute-all.
set dotenv-load

# Where `just distribute` brings a release, in this order
channels := "crates.io winget homebrew aur packages"

# List recipes
default:
    @just --list

# The three kinds of tests are described in CONTRIBUTING.md (Testing).
# Every run goes through cargo-nextest, which gives each case a process
# of its own. joy-ai/acp: the ACP lane and its tests exist only with that
# feature, and no member of this workspace turns it on (the platform and
# the desktop do), so without it here the lane tests ran nowhere.

# The unit tests: the #[cfg(test)] modules in src/ (a filter narrows the run)
[positional-arguments]
test-units *ARGS:
    #!/usr/bin/env bash
    # Held back by a run of the same checkout (_once, --lock-only): the filter travels in JOYINT_TEST_ARGS.
    set -euo pipefail
    export JOYINT_TEST_ARGS
    JOYINT_TEST_ARGS=$(printf '%s\037' "$@")
    exec "{{just_executable()}}" _once _test-units "./" "" "" --lock-only

[private]
_test-units:
    #!/usr/bin/env bash
    set -euo pipefail
    IFS=$'\037' read -ra args <<< "${JOYINT_TEST_ARGS:-}"
    cargo nextest run --workspace --lib --bins --features joy-ai/acp ${args[@]+"${args[@]}"}

# The component tests: crates/*/tests/components (a filter narrows the run)
[positional-arguments]
test-components *ARGS:
    #!/usr/bin/env bash
    # Held back by a run of the same checkout (_once, --lock-only): the filter travels in JOYINT_TEST_ARGS.
    set -euo pipefail
    export JOYINT_TEST_ARGS
    JOYINT_TEST_ARGS=$(printf '%s\037' "$@")
    exec "{{just_executable()}}" _once _test-components "./" "" "" --lock-only

[private]
_test-components:
    #!/usr/bin/env bash
    set -euo pipefail
    IFS=$'\037' read -ra args <<< "${JOYINT_TEST_ARGS:-}"
    cargo nextest run --workspace --test components --features joy-ai/acp ${args[@]+"${args[@]}"}

# The unit and component tests, with the coverage statistics over both
test: (_once "_test" "./" "" "" "--lock-only")

[private]
_test:
    cargo llvm-cov clean --workspace
    cargo llvm-cov nextest --no-report --workspace --lib --bins --features joy-ai/acp
    cargo llvm-cov nextest --no-report --workspace --test components --features joy-ai/acp
    cargo llvm-cov report --ignore-filename-regex 'crates/joy-(test-env|forge-fake)/'

# The end-to-end tests against the release build: all groups, or one
# group (rust, bats, install, release) with what narrows it (a nextest filter, a
# bats --filter), unless exactly these inputs passed this selection before (--force)
[positional-arguments]
test-end-to-end *ARGS:
    #!/usr/bin/env bash
    # The same memory as `just check` (_once, JI-01AC-24), per selection:
    # the record is keyed by the exact arguments, a passed `bats` says
    # nothing about `all`. The install group on Windows asks GitHub for
    # the winget tag, an input no checkout holds: it always runs.
    set -euo pipefail
    cd "{{justfile_directory()}}"
    force=() sel=()
    for arg in "$@"; do
        if [ "$arg" = --force ]; then force=(--force); else sel+=("$arg"); fi
    done
    [ ${#sel[@]} -gt 0 ] || sel=(all)
    export JOYINT_END_TO_END_ARGS
    JOYINT_END_TO_END_ARGS=$(printf '%s\037' "${sel[@]}")
    if [ "${OS:-}" = Windows_NT ] && { [ "${sel[0]}" = all ] || [ "${sel[0]}" = install ]; }; then
        exec "{{just_executable()}}" _once _test-end-to-end "./" "" "" --lock-only
    fi
    tag=$(printf '%s' "$JOYINT_END_TO_END_ARGS" | sha256sum | cut -c1-16)
    exec "{{just_executable()}}" _once _test-end-to-end "./ crypt" \
        "rustc -V; cargo -V; cargo nextest --version; bats --version; nfpm --version; uname -s; echo arguments $tag" \
        "" ${force[@]+"${force[@]}"}

# The steps of `just test-end-to-end`, with the selection in JOYINT_END_TO_END_ARGS
[private]
_test-end-to-end:
    #!/usr/bin/env bash
    set -euo pipefail
    cd "{{justfile_directory()}}"
    IFS=$'\037' read -ra args <<< "${JOYINT_END_TO_END_ARGS:-all}"
    group="${args[0]}"
    set -- "${args[@]:1}"
    case "$group" in all|rust|bats|install|release) ;;
        *) echo "unknown group: $group (all, rust, bats, install, release)" >&2; exit 1 ;;
    esac
    if [ "$group" = all ] || [ "$group" = release ]; then
        # `just release` against a local origin, joy and cargo stood in
        bats tests/end-to-end/release
    fi
    [ "$group" != release ] || exit 0
    if [ "$group" != install ]; then
        cargo build --release -p joy-cli
    fi
    if [ "$group" = all ] || [ "$group" = rust ]; then
        cargo nextest run --no-fail-fast --release -p joy-end-to-end "$@"
    fi
    if [ "$group" = all ] || [ "$group" = bats ]; then
        if [ "${OS:-}" = Windows_NT ]; then
            rustc -O -o target/release/run-script.exe tests/end-to-end/bats/run_script.rs
        fi
        bats ${1:+--filter "$1"} tests/end-to-end/bats/*.bats
    fi
    if [ "$group" = all ] || [ "$group" = install ]; then
        # The install a customer on this system makes: winget on Windows,
        # the installer and `joy update` elsewhere, and on Linux the .deb
        # and .rpm the release builds.
        if [ "${OS:-}" = Windows_NT ]; then
            tests/end-to-end/install/winget.sh
        else
            tests/end-to-end/install/installer.sh
            [ "$(uname -s)" != Linux ] || tests/end-to-end/install/packages.sh
        fi
    fi

# Build the .deb and .rpm from the release build into target/packages,
# as the release job builds them from the release archive
packages:
    packaging/linux/package.sh target/packages

# Format all code
fmt:
    cargo fmt --all

# Check formatting
fmt-check:
    cargo fmt --all -- --check

# Lint all code. EVERY feature: the ACP lane (joy-ai `acp`) is only
# compiled behind its feature, and without this flag it was never linted
# here at all - a missing dependency and a duplicated attribute in it
# surfaced from the desktop build instead (JOY-0280-A5, 2026-09-09).
lint:
    cargo clippy --workspace --all-targets --all-features -- -D warnings

# The Windows-only code (joy-process: CREATE_NO_WINDOW, GetConsoleWindow)
# never compiles on a Linux or macOS box, so a typo there used to surface
# on the windows-latest CI leg only. Type-checking it for the Windows
# target needs no linker; the target's std is a one-time download.
# Type-check the Windows-only code from any host
check-windows:
    rustup target add x86_64-pc-windows-msvc >/dev/null
    cargo check -p joy-process --all-targets --target x86_64-pc-windows-msvc

# Abort if the local Rust stable toolchain is behind the latest release.
# Prevents clippy-version drift between local and CI.
[private]
_toolchain-check:
    #!/usr/bin/env bash
    if rustup check stable 2>/dev/null | grep -q "Update available"; then
        echo "Error: Rust stable toolchain is outdated. Run 'rustup update stable'."
        exit 1
    fi

# Refresh the in-crate copy of the Tutorial used by `joy tutorial`.
# The canonical doc is docs/user/Tutorial.md; cargo package needs a
# copy inside the joy-cli crate. See JOY-017F-FD.
sync-tutorial:
    mkdir -p crates/joy-cli/docs/user crates/joy-cli/docs/ai
    cp docs/user/Tutorial.md crates/joy-cli/docs/user/Tutorial.md
    cp docs/ai/Tutorial.md crates/joy-cli/docs/ai/Tutorial.md

# The gate before every push: the static checks and `just test`.
# Run them, unless exactly these inputs passed before (--force)
check *ARGS: _toolchain-check (_once "_check" "./ crypt" "rustc -V; cargo -V; cargo nextest --version; cargo llvm-cov --version" "" ARGS)

# The steps of `just check`
[private]
_check: sync-tutorial fmt-check lint check-windows guard-vcs guard-certificate-check guard-interactive guard-test-env test

# Run a recipe as an invented person, never as the one signed in here
[private]
_clean-env recipe:
    #!/usr/bin/env bash
    # No test sees the data of the person at this machine: not their home,
    # accounts, tokens, keys or settings. This recipe is byte for byte the
    # same in every Joyint justfile, keep the copies identical. The environment starts empty and gets a home of its
    # own; what comes along is named below: the tools a build needs, and
    # what the run itself was given (JOYINT_*). The invented person is
    # signed in to the forges with tokens that are none, so a test that
    # reaches a real forge is refused there and goes red. --no-dotenv: an
    # .env holds release credentials.
    set -euo pipefail
    if [ -n "${JOYINT_CLEAN_ENV:-}" ]; then exec "{{just_executable()}}" --no-dotenv "{{recipe}}"; fi
    home=$(mktemp -d)
    trap 'rm -rf "$home"' EXIT
    mkdir -p "$home/.config/gh" "$home/.config/glab-cli" "$home/.config/tea"
    printf '[user]\n\tname = Test Person\n\temail = person@example.test\n[init]\n\tdefaultBranch = main\n' > "$home/.gitconfig"
    printf 'github.com:\n    user: nobody\n    oauth_token: gho_not-a-token\n    git_protocol: https\n' > "$home/.config/gh/hosts.yml"
    printf 'hosts:\n    gitlab.com:\n        user: nobody\n        token: glpat-not-a-token\n' > "$home/.config/glab-cli/config.yml"
    printf 'logins:\n- name: codeberg\n  url: https://codeberg.org\n  user: nobody\n  token: not-a-token\n' > "$home/.config/tea/config.yml"
    cargo="${CARGO_HOME:-$HOME/.cargo}" rustup="${RUSTUP_HOME:-$HOME/.rustup}"
    # The PATH in its own order, without what lies in the person's home,
    # except where a tool of the build lies. The shell of this recipe comes
    # first: Windows has a bash of its own (WSL).
    tools=:
    for tool in cargo cargo-nextest cargo-llvm-cov just node yarn bats python3 nfpm dist winget; do
        tool=$(command -v "$tool") && tools+="$(dirname "$tool"):"
    done
    path="$(dirname "$BASH")"
    IFS=: read -ra dirs <<< "$PATH"
    for dir in "${dirs[@]}"; do
        case "$dir" in "$HOME"|"$HOME"/*) [[ "$tools" == *":$dir:"* ]] || continue ;; esac
        path+=":$dir"
    done
    env=(HOME="$home" PATH="$path" CARGO_HOME="$cargo" RUSTUP_HOME="$rustup" JOYINT_CLEAN_ENV=1
        COREPACK_ENABLE_DOWNLOAD_PROMPT=0
        PLAYWRIGHT_BROWSERS_PATH="${PLAYWRIGHT_BROWSERS_PATH:-$HOME/.cache/ms-playwright}")
    if [ "${OS:-}" = Windows_NT ]; then
        own=$(cygpath -w "$home")
        mkdir -p "$home/AppData/Local" "$home/AppData/Roaming"
        env+=(USERPROFILE="$own" LOCALAPPDATA="$own\AppData\Local" APPDATA="$own\AppData\Roaming")
    fi
    while IFS= read -r -d '' var; do
        case "${var%%=*}" in
            TERM|COLORTERM|NO_COLOR|LANG|LC_*|TZ|TMPDIR|TMP|TEMP|CI|JOYINT_*|JOY_BIN|PLAYWRIGHT_MODULE|DISPLAY|WAYLAND_DISPLAY|XAUTHORITY) env+=("$var") ;;
            CARGO_TERM_COLOR|CARGO_INCREMENTAL|CARGO_TARGET_DIR|CARGO_BUILD_*|RUSTFLAGS|RUSTC_WRAPPER|SCCACHE_*|RUNNER_TEMP|RUNNER_TOOL_CACHE|GITHUB_ACTIONS) env+=("$var") ;;
            OS|SYSTEMROOT|SystemRoot|SYSTEMDRIVE|SystemDrive|WINDIR|windir|COMSPEC|ComSpec|PATHEXT|PROCESSOR_*|NUMBER_OF_PROCESSORS|Program*|PROGRAM*|CommonProgram*|COMMONPROGRAM*|MSYS*|MINGW*) env+=("$var") ;;
        esac
    done < <(env -0)
    env -i "${env[@]}" "{{just_executable()}}" --no-dotenv "{{recipe}}"

# Run a recipe unless exactly its inputs passed it before (--force)
[private]
_once recipe inputs tools vars *ARGS:
    #!/usr/bin/env bash
    # A green run is remembered (JI-01AC-24); this recipe is byte for byte
    # the same in every Joyint justfile, keep the copies identical. Inputs:
    # `./` or `./<path>` of this repository and `<repo>` or `<repo>:<path>`
    # of a sibling it builds against, each as committed, `.joy/` left out
    # (items and logs change no code); the output of each `tools` command;
    # whether each variable in `vars` is set; the recipe. Any of them with
    # uncommitted changes: run in full, remember nothing. Markers under
    # ${XDG_CACHE_HOME:-~/.cache}/joyint-check/<repo>/<recipe>/<key>, in CI
    # under the runner's tool cache. One run per checkout at a time: `just
    # test` starts with `cargo llvm-cov clean`, which removes the test
    # binaries of a run in progress (nextest exit 104). A second run waits
    # for the first (flock on a file next to the markers, held until this
    # script ends, passed on to the recipes it starts); `--lock-only` takes
    # the lock and remembers nothing.
    set -euo pipefail
    recipe="{{recipe}}" name="{{trim_start_match(recipe, "_")}}" force=false lockonly=false
    for arg in {{ARGS}}; do
        case "$arg" in
            --force) force=true ;;
            --lock-only) lockonly=true ;;
            *) echo "Unknown flag: $arg (use --force)" >&2; exit 1 ;;
        esac
    done
    top=$(git rev-parse --show-toplevel)
    repo=$(basename "$(git remote get-url origin 2>/dev/null || echo "$top")" .git)
    part() {
        local label="$1" dir="$2" path="$3"
        if [ ! -e "$dir/.git" ]; then echo "$label absent"; return 0; fi
        if [ -n "$(git -C "$dir" status --porcelain -- "$path" ':(exclude).joy')" ]; then
            echo "$repo: $label has uncommitted changes" >&2; return 1
        fi
        if [ "$path" = . ]; then
            echo "$label $(git -C "$dir" ls-tree HEAD | awk -F '\t' '$2 != ".joy"' | sha256sum)"
        else
            echo "$label $path $(git -C "$dir" rev-parse "HEAD:$path" 2>/dev/null || echo none)"
        fi
    }
    inputs() {
        local entry sib dir path tool tools var
        echo "recipe $name"
        for entry in {{inputs}}; do
            case "$entry" in
                ./*) path="${entry#./}"; part "$repo" "$top" "${path:-.}" || return 1 ;;
                *)   sib="${entry%%:*}"; dir="$top/$sib"
                     [ -e "$dir/.git" ] || dir="$(dirname "$top")/$sib"
                     path=.; [ "$entry" = "$sib" ] || path="${entry#*:}"
                     part "$sib" "$dir" "$path" || return 1 ;;
            esac
        done
        IFS=';' read -ra tools <<< "{{tools}}"
        for tool in "${tools[@]}"; do echo "$tool: $(eval "$tool" 2>&1 | head -1)"; done
        for var in {{vars}}; do echo "$var ${!var:+set}"; done
    }
    key() { local text; text=$(inputs) || return 1; printf '%s\n' "$text" | sha256sum | cut -c1-24; }
    cache="${RUNNER_TOOL_CACHE:+$RUNNER_TOOL_CACHE/joyint-check}"
    root="${JOYINT_CHECK_ROOT:-${cache:-${XDG_CACHE_HOME:-$HOME/.cache}/joyint-check}}"
    export JOYINT_CHECK_ROOT="$root"
    dir="$root/$repo/$name"
    lockfile="$root/$repo/lock-$(printf '%s' "$top" | sha256sum | cut -c1-16)"
    if [ "${JOYINT_CHECK_LOCK:-}" != "$lockfile" ]; then
        if command -v flock >/dev/null; then
            mkdir -p "$root/$repo"
            exec 9>"$lockfile"
            flock -n 9 || { echo "$repo: another run in this checkout is in progress, waiting for it to finish"; flock 9; }
            export JOYINT_CHECK_LOCK="$lockfile"
        else
            echo "$repo: flock is missing, a second run in this checkout is not held back" >&2
        fi
    fi
    if $lockonly; then exec "{{just_executable()}}" _clean-env "$recipe"; fi
    if before=$(key); then
        if ! $force && [ -f "$dir/$before" ]; then
            echo "$repo: inputs $before passed \`just $name\` before ($(cat "$dir/$before")). Nothing in them changed, so this run passes on that verdict; \`just $name --force\` runs it again."
            exit 0
        fi
    else
        before=""
        echo "$repo: \`just $name\` runs in full and is not remembered"
    fi
    "{{just_executable()}}" _clean-env "$recipe"
    if [ -n "$before" ] && after=$(key 2>/dev/null) && [ "$after" = "$before" ]; then
        mkdir -p "$dir"
        echo "green $(date -u +%Y-%m-%dT%H:%M:%SZ)${GITHUB_RUN_ID:+ in $GITHUB_SERVER_URL/$GITHUB_REPOSITORY/actions/runs/$GITHUB_RUN_ID}" > "$dir/$before.$$"
        mv "$dir/$before.$$" "$dir/$before"
    fi

# ZERO git processes (JOY-01FD-ED). Not "git lives in one
# place" any more: joy runs on git2 alone, because the operator's reason
# is mobile and the app has to work on a machine with no git binary at
# all. joy-core/src/vcs is therefore no longer exempt - it is where the
# last spawns were.
#
# Two things the old rule got wrong are fixed here:
#
#   1. It looked only for `joy_process::command("git")`. A plain
#      `Command::new("git")` walked straight past it.
#   2. It treated everything after ONE `#[cfg(test)]` as test code, so a
#      file with production code after a test module had a free pass for
#      the rest of its length. Taking the first `#[cfg(test)] mod`
#      instead only narrowed the hole: `crates/joy-core/src/store.rs`
#      carries `mod platform_dir_tests` at line 190 and roughly a
#      thousand lines of production code after it. The boundary is now
#      EVERY `#[cfg(test)]` region of the file, each one from its
#      attribute to the end of the item it carries. rustfmt puts a top
#      level item at column zero, so that end is the next line which is
#      exactly `}`; an item whose signature wraps, and a nested
#      (indented) test module, are not recognised at all, and a spawn
#      inside one of those is REPORTED rather than excused. The guard
#      errs towards refusing, which is the only direction a guard may
#      err in.
#
# Test code may still build a fixture with git: a fixture is not the
# product. joy-process is exempt as a whole because it names no program
# - what it carries is the doc comment and the tests of the spawn
# helper itself.
guard-vcs:
    #!/usr/bin/env bash
    set -euo pipefail
    cd "{{justfile_directory()}}"
    bad=0
    spawn='(joy_process::command|Command::new)\("git"\)'
    for f in $(grep -rlE "$spawn" crates/*/src --include='*.rs' | grep -v 'crates/joy-process/'); do
        regions=$(awk '
            /^#\[cfg\(test\)\]$/ { pending = NR; next }
            pending && /^#\[/ { next }
            pending && /^(pub )?(unsafe |async )?(mod|fn|impl)[^;]*\{$/ {
                start = pending; pending = 0; next
            }
            pending { pending = 0 }
            start && /^\}$/ { print start ":" NR; start = 0 }
        ' "$f")
        # a mention in a comment is prose, not a spawn
        for line in $(grep -nE "$spawn" "$f" | grep -vE '^[0-9]+: *(//|\*|/\*)' | cut -d: -f1); do
            sanctioned=0
            for region in $regions; do
                if [ "$line" -ge "${region%%:*}" ] && [ "$line" -le "${region##*:}" ]; then
                    sanctioned=1
                fi
            done
            if [ "$sanctioned" -eq 0 ]; then
                echo "guard-vcs: $f spawns a git process (line $line); joy runs git2 only"
                bad=1
            fi
        done
    done
    exit $bad

# A test inherits nothing of the developer's shell and session
# (JOY-02BB-C7 - One list of the variables a test never inherits from the
# person's shell). A developer's shell carries JOY_SESSION, sometimes
# JOY_USER or JOY_PASSPHRASE, git's identity variables, a forge CLI that
# is signed in, and their keychain. crates/joy-test-env says the rule
# once, and this guard holds its two halves:
#
#   1. Every test binary sweeps its process when it loads:
#      `joy_test_env::isolate!();` stands in the root of every test
#      target (crates/*/tests/components/main.rs and
#      tests/end-to-end/rust/main.rs) and, under #[cfg(test)], in the
#      root of every crate. The sweep also puts a credential store in
#      front of keyring that answers nothing, so no case reaches the
#      person's keychain. Left out are joy-test-env itself, whose own
#      cases are about the sweep, joy-process, which joy-test-env is built
#      on, and joy-forge-fake, which is test code with no cases of its own.
#   2. A test starts a process with joy_test_env::command and no other
#      way, which gives it the same rule and a session bus that answers
#      nothing. A mention in a comment is prose, not a spawn.
guard-test-env:
    #!/usr/bin/env bash
    set -euo pipefail
    cd "{{justfile_directory()}}"
    bad=0
    for f in crates/*/tests/components/main.rs tests/end-to-end/rust/main.rs crates/*/src/lib.rs crates/*/src/main.rs crates/*/src/bin/*.rs; do
        [ -f "$f" ] || continue
        case "$f" in crates/joy-test-env/src/*|crates/joy-forge-fake/*|crates/joy-process/*) continue ;; esac
        if ! grep -qE '^joy_test_env::isolate!\(\);$' "$f"; then
            echo "guard-test-env: $f is the root of a test binary and does not say joy_test_env::isolate!();"
            bad=1
        fi
    done
    for f in crates/*/tests/*.rs; do
        [ -f "$f" ] || continue
        echo "guard-test-env: $f is a test outside the three kinds; a component test lives in tests/components, an end-to-end test in tests/end-to-end"
        bad=1
    done
    spawn='(joy_process::command|Command::new)\('
    while IFS=: read -r file line _; do
        echo "guard-test-env: $file:$line starts a process past joy_test_env::command"
        bad=1
    done < <(grep -rnE "$spawn" crates/*/tests tests/end-to-end/rust --include='*.rs' | grep -vE '^[^:]+:[0-9]+: *(//|\*|/\*)' || true)
    exit $bad

# The ONE `certificate_check` closure. git2 0.21 holds
# exactly one such slot per contact (remote_callbacks.rs:27), so a
# second installer anywhere in the tree would silently take the ssh
# host key decision away from joy_core::vcs::certificates and hand it
# back to libgit2, which reads one file with strcmp. The module that
# OWNS the closure may name it; exactly one call site may install it.
guard-certificate-check:
    #!/usr/bin/env bash
    set -euo pipefail
    cd "{{justfile_directory()}}"
    owner='crates/joy-core/src/vcs/certificates'
    installer='crates/joy-core/src/vcs/forge.rs'
    # EVERY Rust file of the workspace, not only crates/*/src: a
    # builder in a test or in a build script takes the decision away
    # from joy just as quietly as one beside the engine.
    # Both spellings of the builder count, `new()` and `default()`.
    builder='RemoteCallbacks::(new|default)\('
    bad=0
    while IFS=: read -r file line _; do
        case "$file" in
            "$owner".rs|"$owner"/*) continue ;;
            "$installer") continue ;;
        esac
        echo "guard-certificate-check: $file:$line installs a second certificate_check; the one closure lives in $owner.rs"
        bad=1
    done < <(grep -rn --include='*.rs' 'certificate_check(' crates tests || true)
    # occurrences, not lines: two installs written on one line are two
    installs=$(grep -o 'certificate_check(' "$installer" | wc -l | tr -d '[:space:]')
    if [ "$installs" != "1" ]; then
        echo "guard-certificate-check: $installer installs certificate_check $installs times, expected exactly 1"
        bad=1
    fi
    # and the other half of the same rule: the closure goes into EVERY
    # RemoteCallbacks joy builds, which holds only while they are all
    # built in the one place that installs it
    while IFS=: read -r file line _; do
        case "$file" in
            "$owner".rs|"$owner"/*) continue ;;
            "$installer") continue ;;
        esac
        echo "guard-certificate-check: $file:$line builds a RemoteCallbacks outside $installer, so it carries no certificate_check"
        bad=1
    done < <(grep -rnE --include='*.rs' "$builder" crates tests || true)
    builds=$(grep -oE "$builder" "$installer" | wc -l | tr -d '[:space:]')
    if [ "$builds" != "1" ]; then
        echo "guard-certificate-check: $installer builds RemoteCallbacks $builds times, expected exactly 1"
        bad=1
    fi
    exit $bad

# The interactive gate: `login`, `logout` and the token
# paste are compiled OUT of every build that must not perform them, and
# the platform is the build that must not. Three things can let that
# drift back, so three things are checked here:
#
#   1. joy-core declares `interactive` and leaves it off by default.
#   2. exactly one manifest in this workspace asks joy-core for it, and
#      it is joy-cli's. The desktop's manifest lives in the app
#      repository and is out of reach here, so nothing below can see
#      whether it asks: that one is the app pipeline's to check.
#   3. the platform's OWN resolved graph carries no `interactive`
#      feature node, which is the check the rule writes down and the only
#      one no manifest reading can replace. It needs the platform
#      checked out beside joy; where it is not, the recipe says so and
#      the manifest half still runs.
#
# The manifest path is a parameter so the guard can be pointed at a
# fixture and shown to FAIL, which is half of what a guard has to prove.
# The fixture needs no invention: this repository's OWN workspace graph
# carries the feature, because joy-cli asks for it, so
# `just guard-interactive Cargo.toml` prints the offending node and
# exits 1.
guard-interactive manifest="../platform/Cargo.toml":
    #!/usr/bin/env bash
    set -uo pipefail
    cd "{{justfile_directory()}}"
    bad=0
    core=crates/joy-core/Cargo.toml
    if ! grep -qE '^interactive = \[\]' "$core"; then
        echo "guard-interactive: $core does not declare the feature as \`interactive = []\`"
        bad=1
    fi
    if grep -qE '^default = .*"interactive"' "$core"; then
        echo "guard-interactive: $core has interactive in its DEFAULT features; the rule wants it off"
        bad=1
    fi
    askers=$(grep -lE '^joy-core = .*"interactive"' crates/*/Cargo.toml | sort | tr '\n' ' ')
    askers=${askers% }
    if [ "$askers" != "crates/joy-cli/Cargo.toml" ]; then
        echo "guard-interactive: the crates asking joy-core for interactive are '$askers', expected only crates/joy-cli/Cargo.toml"
        bad=1
    fi
    if [ -f "{{manifest}}" ]; then
        tree=$(cargo tree -e features -i joy-core --manifest-path "{{manifest}}" 2>&1) || {
            echo "guard-interactive: cargo tree over {{manifest}} failed:"
            echo "$tree"
            exit 1
        }
        if grep -q 'interactive' <<<"$tree"; then
            echo "guard-interactive: {{manifest}} builds joy-core WITH the interactive feature:"
            grep -n 'interactive' <<<"$tree"
            bad=1
        else
            echo "guard-interactive: {{manifest}} builds joy-core without interactive"
        fi
    else
        echo "guard-interactive: {{manifest}} is not here, so only the manifests of this repository were checked"
    fi
    exit $bad

# Take the pinned host keys off the three public forges again and check
# them against crates/joy-core/data/pinned_keys.json, the pins compiled
# into joy (the Codeberg pin is a blob taken once
# and checked against a page that publishes fingerprints only). This is
# the build step, and CI runs it every night
# (.github/workflows/ci.yaml, job host-key-pins), so a rotation or a
# hand-edited pin is noticed by a job and not by a person whose contact
# failed. Needs the network; the offline half of the same check is the
# unit test pins_match_the_published_fingerprints.
check-host-key-pins:
    #!/usr/bin/env bash
    set -euo pipefail
    cd "{{justfile_directory()}}"
    pins=crates/joy-core/data/pinned_keys.json
    bad=0
    # 1. every recorded blob is the key its recorded fingerprint names
    while read -r host type key fingerprint; do
        computed=$(printf '%s %s\n' "$type" "$key" | ssh-keygen -lf - | awk '{print $2}')
        if [ "$computed" != "$fingerprint" ]; then
            echo "pin $host $type: the blob hashes to $computed, the file records $fingerprint"
            bad=1
        fi
    done < <(jq -r '.hosts[] | .host as $h | .keys[] | "\($h) \(.type) \(.key) \(.fingerprint)"' "$pins")
    # 2. the host still serves exactly the recorded blobs
    while read -r host port; do
        # a host that gives no key leaves the scan empty, and neither
        # that nor a search without a hit ends the recipe here: the
        # lines below name the host
        scanned=$({ ssh-keyscan -T 20 -p "$port" -t rsa,ecdsa,ed25519 "$host" 2>/dev/null || true; } \
            | { grep -v '^#' || true; } | awk '{print $2" "$3}' | sort)
        if [ -z "$scanned" ]; then
            echo "pin $host:$port: the host gave no key (not reachable?)"
            bad=1
            continue
        fi
        recorded=$(jq -r --arg h "$host" '.hosts[] | select(.host==$h) | .keys[] | "\(.type) \(.key)"' "$pins" | sort)
        if [ "$scanned" != "$recorded" ]; then
            echo "pin $host:$port: the keys the host serves are not the recorded ones"
            diff <(echo "$recorded") <(echo "$scanned") || true
            bad=1
        fi
    done < <(jq -r '.hosts[] | "\(.host) \(.port)"' "$pins")
    # 3. the page each forge publishes still carries the recorded
    # fingerprints: public pages, read without an account or a token. An
    # answer that is not a plain 200 with a body is "could not fetch",
    # named with the status and what came back, never "fingerprint
    # missing".
    tmp=$(mktemp -d)
    trap 'rm -rf "$tmp"' EXIT
    check_page() {
        local url=$1 hosts=$2 code host fingerprint
        code=$(curl -sSL --max-time 30 -o "$tmp/page" -w '%{http_code}' "$url" 2>"$tmp/err") || code=000
        if [ "$code" != 200 ] || [ ! -s "$tmp/page" ]; then
            echo "could not fetch $url: HTTP $code, $(tr '\n' ' ' <"$tmp/err")$(head -c 300 "$tmp/page" 2>/dev/null | tr '\n' ' ')"
            bad=1
            return 0
        fi
        while read -r host fingerprint; do
            grep -qF "${fingerprint#SHA256:}" "$tmp/page" || { echo "pin $host: $fingerprint is not on $url"; bad=1; }
        done < <(jq -r --arg hosts "$hosts" '.hosts[] | select(.host | test($hosts)) | .host as $h | .keys[] | "\($h) \(.fingerprint)"' "$pins")
    }
    check_page https://docs.github.com/en/authentication/keeping-your-account-and-data-secure/githubs-ssh-key-fingerprints 'github\.com$'
    check_page https://docs.gitlab.com/user/gitlab_com/ 'gitlab\.com$'
    check_page https://docs.codeberg.org/security/ssh-fingerprint/ 'codeberg\.org$'
    # 4. the page a refusal sends a person to still answers. A pinned
    # host whose key rotated is refused with that URL in the sentence,
    # so a moved page turns joy's one next step into a 404.
    for page in $(jq -r '.hosts[].published_at' "$pins" | sort -u); do
        code=$(curl -sSL -o /dev/null -w '%{http_code}' --max-time 30 "$page")
        if [ "$code" != "200" ]; then
            echo "pin page $page: answers $code"
            bad=1
        fi
    done
    if [ "$bad" = "0" ]; then echo "host key pins: all blobs, hosts, published fingerprints and pages agree"; fi
    exit $bad

# Lint commit messages for Joy item references (default: main..HEAD)
lint-commits base="main":
    #!/usr/bin/env bash
    set -euo pipefail
    ROOT=$(git rev-parse --show-toplevel)
    ACRONYM=$(grep -E '^acronym:' "$ROOT/.joy/project.yaml" 2>/dev/null | head -1 | sed "s/^acronym:[[:space:]]*//" | tr -d "\"'")
    if [ -z "$ACRONYM" ]; then
        echo "error: no project acronym found in .joy/project.yaml" >&2
        exit 1
    fi
    PATTERN="${ACRONYM}-[0-9A-Fa-f]{4}"
    RANGE="{{base}}..HEAD"
    if ! git rev-parse "{{base}}" >/dev/null 2>&1; then
        echo "error: base ref '{{base}}' not found" >&2
        exit 1
    fi
    COMMITS=$(git log --format="%H %s" "$RANGE" 2>/dev/null)
    if [ -z "$COMMITS" ]; then
        echo "No commits to check in $RANGE"
        exit 0
    fi
    FAILED=0
    while IFS= read -r line; do
        HASH="${line%% *}"
        MSG="${line#* }"
        SHORT="${HASH:0:8}"
        if echo "$MSG" | grep -qE "$PATTERN"; then
            continue
        fi
        if echo "$MSG" | grep -qF '[no-item]'; then
            continue
        fi
        echo "  $SHORT $MSG" >&2
        FAILED=$((FAILED + 1))
    done <<< "$COMMITS"
    if [ "$FAILED" -gt 0 ]; then
        echo "" >&2
        echo "error: $FAILED commit(s) missing $ACRONYM-XXXX item reference" >&2
        echo "  = help: add an item ID or [no-item] tag to commit messages" >&2
        exit 1
    fi
    echo "All commits reference a Joy item."

# Check tools and deps
doctor:
    #!/usr/bin/env bash
    red=$'\033[31m' orange=$'\033[38;5;208m' reset=$'\033[0m'
    ok()   { local v; v=$("$1" --version 2>/dev/null | head -n1) && [ -n "$v" ] && echo "  $2: $v" || echo "  $2: ok"; }
    miss() { printf "  %s%s: MISSING%s\n" "$red" "$1" "$reset"; }
    opt()  { printf "  %s%s: MISSING (optional, %s)%s\n" "$orange" "$1" "$2" "$reset"; }
    command -v cargo         >/dev/null && ok cargo cargo           || miss cargo
    command -v rustfmt       >/dev/null && ok rustfmt rustfmt       || miss rustfmt
    command -v clippy-driver >/dev/null && ok clippy-driver clippy  || miss clippy
    command -v git           >/dev/null && ok git git               || miss git
    cargo --list 2>/dev/null | grep -q insta    && echo "  cargo-insta: ok"    || miss "cargo-insta"
    cargo --list 2>/dev/null | grep -q nextest  && echo "  cargo-nextest: ok"  || miss "cargo-nextest (cargo install cargo-nextest --locked)"
    cargo --list 2>/dev/null | grep -q 'llvm-cov' && echo "  cargo-llvm-cov: ok" || miss "cargo-llvm-cov (cargo install cargo-llvm-cov --locked)"
    command -v bats          >/dev/null && ok bats bats             || opt "bats" "pacman -S bats, for just test-end-to-end"
    command -v jq            >/dev/null && ok jq jq                 || miss "jq (pacman -S jq)"
    command -v nfpm          >/dev/null && echo "  nfpm: $(nfpm --version 2>/dev/null | awk '/^GitVersion:/ {print $2}')" || opt "nfpm" "https://nfpm.goreleaser.com/docs/install/, for just packages and just test-end-to-end install"
    command -v dpkg-deb      >/dev/null && ok dpkg-deb dpkg-deb     || opt "dpkg-deb" "apt install dpkg, for just test-end-to-end install"
    command -v rpm           >/dev/null && ok rpm rpm               || opt "rpm" "apt install rpm, for just test-end-to-end install"
    command -v gh            >/dev/null && ok gh "gh (GitHub CLI)" || opt "gh" "https://cli.github.com"

# Install cargo tools for development
setup:
    cargo install cargo-insta
    cargo install cargo-nextest --locked
    rustup component add llvm-tools-preview
    cargo install cargo-llvm-cov --locked

# Install to ~/.local/bin/ (joy plus the plugins: joy-bi and the
# connector joy-forge, side by side as an install has them, JOY-029E-9D)
install:
    cargo build --release -p joy-cli -p joy-bi && mkdir -p ~/.local/bin && cp target/release/joy target/release/joy-forge target/release/joy-bi ~/.local/bin/

# Auto-commit known generated files (.joy/, lockfiles)
[private]
auto-commit:
    #!/usr/bin/env bash
    files=(.joy/ Cargo.lock package-lock.json yarn.lock)
    staged=false
    for f in "${files[@]}"; do
        # no pipe into `grep -q`: under pipefail git dies of SIGPIPE when
        # many files changed, and the files stay uncommitted without a word
        if [ -n "$(git status --porcelain -- "$f" 2>/dev/null)" ]; then
            git add "$f"
            staged=true
        fi
    done
    if [ "$staged" = true ]; then
        git commit --quiet -m "chore: update generated files [no-item]"
        echo "Committed pending changes."
    fi

# Shows what will be released, asks once and does exactly that. --dry-run
# ends after the overview and changes nothing. --test-run takes every step
# here, publishes nothing and puts everything back. The release is cut from
# the validated state, the branch integration as origin has it, and tests
# nothing: that state passed every test before it was handed on for
# validation. This recipe is the same text in every Joyint justfile, keep
# the copies identical.
# Release the branch integration: versions, tag, push, forge release (bump: patch, minor, or major; prerelease: e.g. alpha, beta, rc1; --dry-run: only the overview; --test-run: all of it, nothing published; --force: no question)
release *ARGS:
    #!/usr/bin/env bash
    set -euo pipefail
    stop() { echo "Not releasing: $1"; exit 1; }
    bump=patch prerelease="" mode="" force=""
    for arg in {{ARGS}}; do
        case "$arg" in
            --dry-run|--test-run)
                [ -z "$mode" ] || [ "$mode" = "$arg" ] || stop "--dry-run only shows, --test-run runs: name one of them."
                mode=$arg ;;
            --force) force=1 ;;
            patch|minor|major) bump=$arg ;;
            -*) stop "unknown flag $arg (--dry-run, --test-run, --force)." ;;
            *) prerelease=$arg ;;
        esac
    done
    for tool in joy jq; do command -v "$tool" >/dev/null || stop "$tool is missing."; done
    [ -f .joy/project.yaml ] || stop "there is no Joy project here (joy init)."
    # The question is asked here, so joy has to record without its own.
    grep -q -- --force <<< "$(joy release record --help 2>/dev/null)" \
        || stop "the installed joy does not know 'joy release record --force' yet; update joy."
    # "$@": what does not count, the files `just auto-commit` takes along
    clean() {
        [ -n "$(git status --porcelain -- . "${@}")" ] || return 0
        echo "Error: working tree is not clean:"
        git status --short -- . "${@}" | sed -n '1,20s/^/  /p'
        # A submodule's line says only that it changed; say what in it.
        git submodule foreach --quiet 'if [ -n "$(git status --porcelain)" ]; then echo "  in $sm_path:"; git status --short | sed -n "1,10s/^/    /p"; fi'
        exit 1
    }

    # The overview. It is drawn in a throwaway copy (see _look).
    name=$(basename "$(git remote get-url origin)" .git)
    branch=$(git symbolic-ref -q --short HEAD || echo "a detached HEAD")
    [ "$branch" = integration ] \
        || stop "the checkout of $name is on $branch, not on the branch integration (git switch integration)."
    look=$(mktemp -d)
    trap 'rm -rf "$look"' EXIT
    just _look . "$look/$name" || stop "$name could not be looked at (see above)."
    git -C "$look/$name" merge-base --is-ancestor refs/remotes/origin/integration "$(git rev-parse HEAD)" \
        || stop "the local integration of $name is behind or apart from origin/integration (git merge --ff-only origin/integration)."
    if [ "$mode" = --test-run ]; then
        clean
    else
        clean ':(exclude).joy' ':(exclude)*Cargo.lock' ':(exclude)package-lock.json' ':(exclude)yarn.lock'
    fi
    if tag=$(git describe --tags --exact-match HEAD 2>/dev/null); then
        # Run again after a failure: what is recorded is only published.
        echo "$name: $tag is recorded already, it is only published."
    else
        shown=$(cd "$look/$name" && joy --json release show 2> "$look/error") \
            || { cat "$look/error"; stop "joy cannot read the releases of $name (see above)."; }
        last=$(jq -r '.data.previous_version // empty' <<< "$shown")
        last=${last:-$(git describe --tags --abbrev=0 --match 'v*' 2>/dev/null || echo v0.0.0)}
        if [ "$(jq '.data.closed_item_ids | length' <<< "$shown")" = 0 ]; then
            echo "$name: no items closed since $last, so there is nothing to release."
            exit 0
        fi
        next=$(just _next-version "$last" "$bump" "$prerelease")
        echo "$name: $last -> $next"
        (cd "$look/$name" && joy release show)
    fi
    if [ "$mode" = --dry-run ]; then
        echo "Dry run: this is what would be released; nothing was changed."
        exit 0
    fi
    if [ -z "$force" ]; then
        read -rp "Release $name ${tag:-$next}${mode:+ (test run, nothing is published)}? [y/N] " answer || true
        [[ "$answer" == [yY] ]] || { echo "Aborted."; exit 0; }
    fi

    # The release. Until it is recorded, a failure puts the checkout back; a
    # test run always does.
    git fetch -q origin || stop "origin cannot be reached."
    git merge-base --is-ancestor origin/integration HEAD \
        || stop "origin/integration of $name moved meanwhile; run this again."
    undo="" tags_before=$(git tag -l)
    finish() {
        rm -rf "$look"
        [ -n "$undo" ] || return 0
        git reset -q --hard "$undo"
        git clean -qfd -- .joy
        LC_ALL=C comm -13 <(LC_ALL=C sort <<< "$tags_before") <(git tag -l | LC_ALL=C sort) | xargs -r git tag -d >/dev/null
        echo "The checkout of $name is back at ${undo:0:8}."
    }
    trap finish EXIT
    [ -z "$mode" ] || undo=$(git rev-parse HEAD)
    if [ -n "$tag" ]; then
        just publish $mode
        exit 0
    fi
    just auto-commit
    clean
    undo=${undo:-$(git rev-parse HEAD)}
    joy release bump "$next"
    # The record commits only what joy wrote, the version files. A lock file
    # refreshed for the new versions goes in before it.
    while IFS= read -r lock; do
        echo "Refreshing $lock..."
        (cd "$(dirname "$lock")" && cargo update --workspace)
    done < <(git ls-files '*Cargo.lock')
    if ! git diff --quiet -- '*Cargo.lock'; then
        git add -- '*Cargo.lock'
        git commit --quiet -m "chore: Cargo.lock for the release [no-item]"
    fi
    if just --show _package-check >/dev/null 2>&1; then
        just _package-check || stop "the crates of $name cannot be packaged (see above)."
    fi
    joy release record "$next" --force
    [ "$(git tag --points-at HEAD -l "$next")" = "$next" ] || stop "joy did not record $next, so nothing was published."
    [ -n "$mode" ] || undo=""
    echo "Tagged $next; publishing it."
    just publish $mode

# For an overview, which must change nothing here: joy writes its log and may
# bring a project up to date on any call, and a fetch moves branches and
# tags, so all of that happens to the copy. The copy stands where a release
# starts, on the checkout's integration or, where that is missing or older,
# on origin's, and has joy's own files as they lie in the checkout. The same
# text in every Joyint justfile, keep the copies identical.
# Copy the checkout <dir> into <to>, with origin's integration and tags
[private]
_look dir to:
    #!/usr/bin/env bash
    set -euo pipefail
    dir=$(cd "{{dir}}" && pwd)
    git clone -q --shared --no-checkout --origin checkout "$dir" "{{to}}"
    cd "{{to}}"
    git remote add origin "$(git -C "$dir" remote get-url origin)"
    git fetch -q --force --tags origin '+refs/heads/integration*:refs/remotes/origin/integration*' \
        || { echo "origin of $(basename "{{to}}") cannot be reached."; exit 1; }
    there=$(git rev-parse -q --verify refs/remotes/origin/integration) \
        || { echo "origin of $(basename "{{to}}") has no branch integration: no state has been handed on for validation."; exit 1; }
    here=$(git rev-parse -q --verify refs/remotes/checkout/integration || echo "$there")
    ! git merge-base --is-ancestor "$here" "$there" || here=$there
    git remote remove checkout
    git checkout -q --detach "$here"
    if [ -d "$dir/.joy" ] && [ "$(git -C "$dir" rev-parse HEAD)" = "$here" ]; then
        rm -rf .joy
        cp -R "$dir/.joy" .joy
    fi
    for key in user.name user.email; do
        ! value=$(git -C "$dir" config "$key") || git config "$key" "$value"
    done

# The version joy gives a release after <current>, by the rule of `joy
# release bump`: a prerelease (0.26.0-rc1) is finished by the release it was
# for, and the same label again counts up (rc1.1). The release hands joy the
# result, so what the overview names is what is recorded. The same text in
# every Joyint justfile, keep the copies identical.
# Print the version after <current> for a bump and a prerelease label
[private]
_next-version current bump prerelease="":
    #!/usr/bin/env bash
    set -euo pipefail
    label="{{prerelease}}"
    [[ "{{current}}" =~ ^v?([0-9]+)\.([0-9]+)\.([0-9]+)(-(.+))?$ ]] || { echo "not a version: {{current}}" >&2; exit 1; }
    major=${BASH_REMATCH[1]} minor=${BASH_REMATCH[2]} patch=${BASH_REMATCH[3]} was=${BASH_REMATCH[5]}
    case "{{bump}}" in
        patch) [ -n "$was" ] || patch=$((patch + 1)) ;;
        minor) [ -n "$was" ] && [ "$patch" = 0 ] || minor=$((minor + 1)); patch=0 ;;
        major) [ -n "$was" ] && [ "$minor.$patch" = 0.0 ] || major=$((major + 1)); minor=0 patch=0 ;;
    esac
    if [ -n "$label" ] && [ "$was" = "$label" ]; then
        label+=.1
    elif [ -n "$label" ] && [[ "$was" == "$label".* ]] && [[ "${was#"$label".}" =~ ^[0-9]+$ ]]; then
        label+=.$((${was#"$label".} + 1))
    fi
    echo "v$major.$minor.$patch${label:+-$label}"

# Run by `release` before it records: a version whose crates cannot be
# packaged is never tagged. Every crate of the workspace is packaged and
# verified together and nothing is uploaded: one at a time, a crate whose
# new dependency is not on crates.io yet could not be verified. For the same
# reason the crates taken by path from a sibling repository stand in for
# crates.io, where `just distribute` brings them later.
# Package and verify the crates of the workspace, without an upload
[private]
_package-check:
    #!/usr/bin/env bash
    set -euo pipefail
    siblings=()
    while read -r name path; do
        siblings+=(--config "patch.crates-io.$name.path=\"$path\"")
    done < <(cargo metadata --format-version 1 | jq -r '.workspace_root as $root | .packages[]
        | select(.source == null and .publish == null and (.manifest_path | startswith($root + "/") | not))
        | "\(.name) \(.manifest_path | rtrimstr("/Cargo.toml"))"')
    # --allow-dirty: the new versions are recorded only after this
    cargo publish --workspace --dry-run --allow-dirty ${siblings[@]+"${siblings[@]}"}

# What is uploaded is the tag <version> and never the checkout, which may be
# ahead of it. `just distribute` runs it, once everything it needs is there.
# Versions on crates.io already are skipped, so it can be run again.
# Upload the crates of a released version to crates.io
[private]
publish-crates version:
    #!/usr/bin/env bash
    set -euo pipefail
    if [ -z "${CARGO_REGISTRY_TOKEN:-}" ]; then
        echo "Error: CARGO_REGISTRY_TOKEN is not set."
        echo "  - Local: add it to the umbrella's .env (see .env.example)."
        echo "  - CI: export it from the runner's secret store."
        exit 1
    fi
    # Under target/, not in the temporary directory, which may be memory.
    url=$(git remote get-url origin)
    out="{{justfile_directory()}}/target/crates"
    rm -rf "$out"
    mkdir -p "$out"
    git -c advice.detachedHead=false clone -q --depth 1 --branch "{{version}}" "$url" "$out/joy"
    # Beside it the repositories it takes crates from by path, at the
    # releases its lock file names.
    for sibling in crypt:joy-crypt; do
        locked=$(awk -v name="\"${sibling#*:}\"" '$1 == "name" && $3 == name { getline; gsub(/"/, "", $3); print $3 }' "$out/joy/Cargo.lock")
        git -c advice.detachedHead=false clone -q --depth 1 --branch "v$locked" "${url%/*}/${sibling%:*}.git" "$out/${sibling%:*}"
    done
    export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-{{justfile_directory()}}/target}"
    cd "$out/joy"
    # Order matters: dependents after dependencies.
    # joy-bi rides after joy-core (its only internal dependency);
    # joy-forge-net rides after joy-core too, because the connector's
    # refresh lock takes `joy_core::util::file_lock` and its NO_PROXY
    # matcher is the engine's (JOY-02A3-E4); the three forge
    # connectors ride after joy-forge-net, which is what they share,
    # joy-telemetry rides after joy-core too, its only internal
    # dependency; and joy-cli after all of them, because it links the
    # three and ships the `joy-forge` binary (JOY-0298-E4).
    # joy-telemetry is published rather than marked publish = false
    # because joy-cli takes it with a version AND a path
    # (JOY-02A4-89): cargo resolves such a dependency against the
    # registry when it packages the dependent, so neither
    # `cargo publish -p joy-cli` nor `cargo install joy-cli` can work
    # while joy-telemetry is absent from crates.io. Every workspace
    # member is either in this list or carries publish = false -- the
    # gap that made JOY-0247-E1. Both halves of that rule are tests in
    # joy-core/tests/publish_order.rs, and they hold exactly those two
    # halves and nothing else:
    # `every_crate_is_published_after_the_crates_it_depends_on` holds
    # this list to the order rule, and
    # `every_workspace_member_is_published_or_marked_unpublishable`
    # holds it to the membership rule. A green
    # `cargo publish --workspace --dry-run` says nothing about either:
    # with --workspace cargo verifies each crate against the siblings
    # it just packaged locally, while the loop below runs
    # `cargo publish -p <crate>` one at a time and each of those
    # resolves its version carrying dependencies against crates.io.
    #
    # The third thing a per crate publish needs is that the versions
    # agree after a bump, and that is the third test,
    # `every_published_crate_has_its_version_bumped`.
    # `joy release bump` rewrites the version only in the files of
    # release.version-files in .joy/project.yaml, and that list names
    # neither crates/joy-process/Cargo.toml nor
    # crates/joy-forge-net/Cargo.toml nor
    # crates/joy-telemetry/Cargo.toml, so those three used to keep the
    # old version while every dependent was bumped past them, and
    # `cargo publish -p joy-cli` then asked crates.io for a
    # joy-telemetry that was never uploaded (JOY-02A4-89, the shape of
    # JOY-0246-B7). That work may not edit
    # .joy, so the three inherit instead: `version.workspace = true`
    # against the `[workspace.package]` version of the root manifest,
    # which is in the list, and their joy-core requirement inherits
    # from `[workspace.dependencies]` in the same file. The test
    # accepts a manifest in the list or a literal inherited from the
    # root, and it fails on any other place a version literal could
    # hide.
    #
    # The pre-flight below is the last line of defence and stays: it
    # refuses to upload anything at all while the crate versions
    # disagree, so a release stops before the first irreversible
    # upload instead of after the twelfth.
    #
    # FIRST UPLOAD, PERMANENT NAMES. Seven of the thirteen names below
    # have never been uploaded, so the next successful run of this recipe
    # claims them on crates.io for good: joy-process, joy-bi,
    # joy-telemetry, joy-forge-net, joy-github, joy-gitlab and joy-gitea
    # (asked of the crates.io API on 2026-09-17; joy-model, joy-chat,
    # joy-core, joy-chat-store, joy-ai and joy-cli are already there). A
    # taken crates.io name is never released again, only yanked version
    # by version, so this is the operator's call and it is named here
    # rather than hidden. joy-telemetry is in the list rather than
    # carrying publish = false for the reason at the top of this comment
    # (joy-cli takes it with a version AND a path), and claiming its
    # name is part of that decision (JOY-02A4-89).
    #
    # What a per crate dry run proves today, crate by crate
    # (`cargo publish -p <crate> --dry-run --allow-dirty`, all thirteen
    # run on 2026-09-17 at version 0.20.0, JOY-02A4-89). Four pass:
    # joy-process, joy-model, joy-chat, joy-bi. Nine fail, and not one
    # of them fails on the order in this list:
    #   - joy-core, joy-forge-net, joy-github, joy-gitlab, joy-gitea,
    #     joy-ai and joy-cli fail with "no matching package named
    #     joy-process / joy-forge-net found, location searched:
    #     crates.io index". The dependency's NAME is not on the registry
    #     yet, which is the first upload above and not a wrong order.
    #   - joy-telemetry and joy-chat-store fail in verification: the
    #     tarball resolves joy-core and joy-chat 0.20.0 from crates.io,
    #     the same version number as this tree but older content, and
    #     the compile fails (`state_base_dir` not found in
    #     `joy_core::store`, `ChatMessage` has no field `attempt`). The
    #     registry again, not the order.
    # So a per crate dry run can only go green for a crate whose
    # internal dependencies already sit on crates.io at exactly the
    # version this tree asks for, and after a bump that is true of none
    # of them until the upload before it has happened. That is why the
    # order rule is held by a test in this repository and not by a dry
    # run, and it is what "recording what could not be proven offline"
    # comes to.
    crates=(joy-process joy-model joy-chat joy-core joy-bi joy-telemetry joy-forge-net joy-github joy-gitlab joy-gitea joy-chat-store joy-ai joy-cli)
    # Pre-flight: one version for the whole list, checked before the
    # first upload, because a crates.io version is permanent and only
    # yankable.
    names=()
    versions=()
    for crate in "${crates[@]}"; do
        # `|| true` is load bearing: under `set -e` a plain assignment
        # takes the substitution's status, so a failing `cargo pkgid`
        # would kill the recipe with no message and the `-z` guard below
        # would never run (JOY-02A4-89).
        version=$(cargo pkgid --quiet -p "$crate" 2>/dev/null | sed 's/.*[#@]\(.*\)/\1/' || true)
        if [ -z "$version" ]; then
            echo "Warning: could not resolve a version for $crate, leaving it out of the version check." >&2
            continue
        fi
        names+=("$crate")
        versions+=("$version")
    done
    if [ "${#versions[@]}" -eq 0 ]; then
        echo "Error: cargo resolved no version for any crate in the publish list." >&2
        exit 1
    fi
    # The expectation is the version the MAJORITY of the list carries,
    # not the first crate's. A bump goes wrong by leaving one or a few
    # crates behind, and the first name in this list (joy-process) is one
    # of the three that hold no version literal of their own, so seeding
    # from it would print the stale version as the expectation and then
    # name every correctly bumped crate as the mismatch, that is, every
    # crate except the broken one (JOY-02A4-89).
    expected=$(printf '%s\n' "${versions[@]}" | sort | uniq -c | sort -k1,1nr -k2,2 | head -1 | awk '{print $2}')
    mismatch=()
    for i in "${!names[@]}"; do
        if [ "${versions[$i]}" != "$expected" ]; then
            mismatch+=("  ${names[$i]} is ${versions[$i]}")
        fi
    done
    if [ "${#mismatch[@]}" -gt 0 ]; then
        echo "Error: the crates in the publish list do not share one version, so a per crate publish would resolve a dependency that was never uploaded. The list carries $expected and these crates do not:" >&2
        printf '%s\n' "${mismatch[@]}" >&2
        echo "  = help: the crate's version literal sits in a file 'joy release bump' does not rewrite, so the bump left it behind. Either add its Cargo.toml to release.version-files in .joy/project.yaml ('joy project set release.version-files --add <path>'), or let it inherit from the root manifest with 'version.workspace = true', then bump again. Nothing has been uploaded." >&2
        exit 1
    fi
    for crate in "${crates[@]}"; do
        # `|| true` for the same reason as in the pre-flight above.
        version=$(cargo pkgid --quiet -p "$crate" 2>/dev/null | sed 's/.*[#@]\(.*\)/\1/' || true)
        if [ -z "$version" ]; then
            echo "Warning: could not resolve version for $crate, skipping."
            continue
        fi
        # Idempotency hint via cargo search (lags behind the registry by a
        # minute or two, so we still need the post-publish guard below).
        if cargo search "$crate" --limit 1 2>/dev/null | grep -qE "^$crate = \"$version\""; then
            echo "$crate $version already on crates.io, skipping."
            continue
        fi
        echo "Publishing $crate $version..."
        # Capture output; treat "already uploaded" as success so a duplicate
        # run (e.g. local + CI on the same tag) is harmless instead of
        # erroring out the whole publish step.
        if ! out=$(cargo publish -p "$crate" 2>&1); then
            # Two cargo error variants both mean "version already published":
            # - "is already uploaded": registry rejected the upload
            # - "already exists on crates.io index": cargo's pre-check
            if echo "$out" | grep -qE "is already uploaded|already exists on crates.io index"; then
                echo "$crate $version already on crates.io (registry confirmed), skipping."
            else
                echo "$out" >&2
                exit 1
            fi
        else
            echo "$out"
        fi
        # Brief wait so the next crate (which may depend on this one) sees
        # the new version in the registry index.
        sleep 5
    done
    echo "crates.io uploads complete."

# The macOS lane has no recipe here: the apple archives are built,
# Developer ID signed and verified by the `build-local-artifacts` job of
# .github/workflows/release.yml, which the tag this step pushes starts
# (JOY-02A8-F4). What that lane REQUIRES, wherever it
# runs, is one identity for both copies of the connector: the Developer
# ID Application certificate of Joydev GmbH, the same one the desktop
# app signs its sidecars with. On a GitHub hosted runner it arrives as
# the APPLE_CERTIFICATE secret; on a self-hosted Mac it lives in the
# runner user's login keychain, and that runner has to be in a logged-in
# user session with the keychain unlocked. A runner started over ssh
# cannot sign: macOS refuses the login keychain to a non-interactive
# session with "User interaction is not allowed".
# Push the commits and the tag. The forge release is NOT created here
# (JOY-02E4-79): the Release workflow creates it together with
# its archives (release.yml, "Create or update GitHub Release"), with
# joy's notes from the annotated tag. Created here it was "Latest" for the
# ten minutes the archives take to build, and every download of the
# latest joy in that time got a 404.
publish *ARGS:
    #!/usr/bin/env bash
    set -euo pipefail
    case "{{ARGS}}" in
        "") ;;
        --test-run)
            echo "Test run: would push $(git symbolic-ref -q --short HEAD) and $(git describe --tags --exact-match HEAD 2>/dev/null || echo 'no tag') to origin and create the forge release."
            exit 0 ;;
        *) echo "unknown flag: {{ARGS}} (--test-run)" >&2; exit 1 ;;
    esac
    joy release publish --forge none

# Shows which version goes to which channel and what is not possible yet,
# asks for each channel and starts only what is confirmed. --dry-run ends
# after the overview. The same text in every Joyint justfile that has it,
# keep the copies identical.
# Bring a released version to the external channels, each one confirmed (version: default the newest release; --dry-run: only the overview)
distribute *ARGS:
    #!/usr/bin/env bash
    set -euo pipefail
    stop() { echo "Not distributing: $1"; exit 1; }
    version="" dry=""
    for arg in {{ARGS}}; do
        case "$arg" in
            --dry-run) dry=1 ;;
            -*) stop "unknown flag $arg (--dry-run)." ;;
            *) version=$arg ;;
        esac
    done
    name=$(basename "$(git remote get-url origin)" .git)
    plan=$(just _channels "$version") || stop "$name could not be looked at (see above)."
    [ -n "$plan" ] || { echo "$name: nothing is released yet."; exit 0; }
    version=$(head -1 <<< "$plan" | cut -d'|' -f3)
    echo "$name $version:"
    while IFS='|' read -r _ label _ _ text _; do echo "  $label: $text"; done <<< "$plan"
    if [ -n "$dry" ]; then
        echo "Dry run: this is what could be started; nothing was."
        exit 0
    fi
    confirmed=()
    while IFS='|' read -r channel label _ state _; do
        [ "$state" = ready ] || continue
        read -rp "$name $version to $label? [y/N] " answer <&3 || true
        [[ "$answer" != [yY] ]] || confirmed+=("$channel")
    done 3<&0 <<< "$plan"
    [ ${#confirmed[@]} -gt 0 ] || { echo "Nothing was started."; exit 0; }
    failed=0
    for channel in "${confirmed[@]}"; do just _distribute-to "$channel" "$version" || failed=1; done
    exit "$failed"

# One line per channel, for `distribute` here and `distribute-all` in the
# project: <channel>|<its name>|<version>|<state>|<what the overview
# says>|<crates it uploads>|<crates it misses on crates.io>. State is
# `ready`, `waits` (for those crates and nothing else) or `no`. It only
# reads: the tags of origin, the runs of release.yml and distribute.yml, the
# index of crates.io. The same text in every Joyint justfile that has it,
# keep the copies identical.
# Say for each channel, or the one named, what can be done with a version
[private]
_channels version="" only="":
    #!/usr/bin/env bash
    set -euo pipefail
    stop() { echo "Not distributing: $1" >&2; exit 1; }
    url=$(git remote get-url origin)
    refs=$(git -c versionsort.suffix=- ls-remote --tags --refs --sort=v:refname origin 'v*') || stop "origin cannot be reached."
    [ -n "$refs" ] || exit 0
    tags=$(sed 's#.*refs/tags/##' <<< "$refs")
    version="{{version}}"
    version=v$(sed 's/^v//' <<< "${version:-$(tail -1 <<< "$tags")}")
    grep -qxF -- "$version" <<< "$tags" || stop "origin has no release $version."
    # The tag itself, from here or, where it is not here, from origin.
    at=$(sed -n "s#[[:space:]]refs/tags/$version\$##p" <<< "$refs") from=.
    if ! git cat-file -e "$at^{commit}" 2>/dev/null; then
        from=$(mktemp -d)
        trap 'rm -rf "$from"' EXIT
        git init -q --bare "$from"
        git -C "$from" fetch -q --depth 1 "$url" "refs/tags/$version" || stop "the tag $version cannot be fetched."
    fi
    # Before there was a `distribute`, a release went to every channel by
    # itself: such a version is not sent a second time.
    build="" sent="" with_release=""
    grep -q '^distribute ' <<< "$(git -C "$from" show "$at:justfile")" || with_release="went out with its release, before there was a just distribute"
    # Nothing goes out before the build the tag started is through.
    if [ -z "$with_release" ] && [ -f .github/workflows/release.yml ]; then
        repo=$(sed -E 's#^.*[:/]([^/:]+/[^/]+)$#\1#; s#\.git$##' <<< "$url")
        runs=$(gh run list -R "$repo" --workflow release.yml --branch "$version" --event push --limit 5 \
            --json databaseId,status,conclusion --jq '.[]|"\(.databaseId) \(.status) \(.conclusion)"') \
            || stop "gh cannot read the release builds of $repo."
        if [ -z "$runs" ]; then
            build="not possible yet, its build never ran"
        elif ! grep -q ' completed success$' <<< "$runs"; then
            if grep -qv ' completed ' <<< "$runs"; then
                build="not possible yet, its build is still running"
            else
                build="not possible yet, its build is red (again: gh run rerun ${runs%% *} -R $repo --failed)"
            fi
        fi
        sent=$(gh run list -R "$repo" --workflow distribute.yml --limit 100 \
            --json status,conclusion,displayTitle --jq '.[]|"\(.displayTitle)|\(.status)|\(.conclusion)"') \
            || stop "gh cannot read the distributions of $repo."
    fi
    on_crates_io() {
        local name=$1 path answer
        case ${#name} in
            1|2) path=${#name}/$name ;;
            3) path=3/${name:0:1}/$name ;;
            *) path=${name:0:2}/${name:2:2}/$name ;;
        esac
        answer=$(curl -sSL --proto '=https' --retry 3 -w '\n%{http_code}' "https://index.crates.io/$path") \
            || stop "crates.io cannot be reached."
        case "${answer##*$'\n'}" in
            200) grep -qF "\"vers\":\"$2\"" <<< "$answer" ;;
            404) return 1 ;;
            *) stop "crates.io does not answer for $name." ;;
        esac
    }
    # The newest version after this one that was sent to $1, or is on its
    # way: an older one would put the channel back.
    newest_sent() {
        awk -F'|' -v channel=": $1" '
            NR == FNR {
                at = length($1) - length(channel)
                if (at > 0 && substr($1, at + 1) == channel && ($2 != "completed" || $3 == "success")) sent[substr($1, 1, at)]
                next
            }
            $1 in sent { newest = $1 }
            END { print newest }' <(echo "$sent") <(awk -v version="$version" 'after; $0 == version { after = 1 }' <<< "$tags")
    }
    for channel in {{channels}}; do
        [ -z "{{only}}" ] || [ "$channel" = "{{only}}" ] || continue
        state=ready text=ready brings="" misses=""
        case "$channel" in
            homebrew) label=Homebrew ;;
            aur) label=AUR ;;
            packages) label="apt and dnf repositories" ;;
            app-store) label="App Store Connect" ;;
            marketplace) label="VS Code Marketplace" ;;
            open-vsx) label="Open VSX" ;;
            *) label=$channel ;;
        esac
        if [[ "$version" == *-* && "$channel" != crates.io && "$channel" != app-store ]]; then
            state=no text="not for a prerelease"
        elif [ -n "$with_release" ]; then
            state=no text=$with_release
        elif [ "$channel" = crates.io ]; then
            # The crates `publish-crates` uploads, and what the lock file of
            # the tag takes from another repository.
            for crate in $(just --show publish-crates | sed -n 's/^ *crates=(\(.*\))$/\1/p'); do
                brings+="${brings:+ }$crate=${version#v}"
                [ "$text" = missing ] || on_crates_io "$crate" "${version#v}" || text=missing
            done
            if [ "$text" = ready ]; then
                state=no text="there already"
            else
                text=ready
                own=$(git -C "$from" grep -hE '^name = ' "$at" -- '*Cargo.toml' | sed -E 's/^name = "(.*)".*/\1/')
                locked=$(git -C "$from" show "$at:Cargo.lock" | awk '
                    function crate() { if (name != "" && !source) print name, version; name = ""; source = 0 }
                    /^\[\[package\]\]/ { crate() }
                    /^name = / { gsub(/"/, "", $3); name = $3 }
                    /^version = / { gsub(/"/, "", $3); version = $3 }
                    /^source = / { source = 1 }
                    END { crate() }')
                while read -r crate locked_at; do
                    [ -n "$crate" ] && ! grep -qxF -- "$crate" <<< "$own" || continue
                    on_crates_io "$crate" "$locked_at" || misses+="${misses:+ }$crate=$locked_at"
                done <<< "$locked"
                if [ -n "$build" ]; then
                    state=no text=$build
                elif [ -z "${CARGO_REGISTRY_TOKEN:-}" ]; then
                    state=no text="not possible, CARGO_REGISTRY_TOKEN is not set (the umbrella's .env)"
                elif [ -n "$misses" ]; then
                    state=waits text="not possible yet, not on crates.io: $(sed 's/ /, /g; s/=/ /g' <<< "$misses")"
                fi
            fi
        elif [ -n "$build" ]; then
            state=no text=$build
        elif newer=$(newest_sent "$channel") && [ -n "$newer" ]; then
            state=no text="no, the newer $newer was sent there already"
        else
            case "$(grep -F -- "$version: $channel|" <<< "$sent" | head -1)" in
                "") ;;
                *"|completed|success") state=no text="sent already" ;;
                *"|completed|"*) text="ready, its last run failed" ;;
                *) state=no text="on its way already" ;;
            esac
        fi
        echo "$channel|$label|$version|$state|$text|$brings|$misses"
    done

# What is possible is asked again right before: time has passed since the
# overview. The crates are uploaded from here, everything else by a run of
# distribute.yml, one per channel. The same text in every Joyint justfile
# that has it, keep the copies identical.
# Bring a released version to one channel, without a question
[private]
_distribute-to channel version:
    #!/usr/bin/env bash
    set -euo pipefail
    name=$(basename "$(git remote get-url origin)" .git)
    plan=$(just _channels "{{version}}" "{{channel}}") || exit 1
    IFS='|' read -r _ label version state text _ <<< "$plan"
    [ "$state" = ready ] || { echo "$name $version to $label, not started: $text"; exit 1; }
    if [ "{{channel}}" = crates.io ]; then
        just publish-crates "$version"
        exit 0
    fi
    repo=$(git remote get-url origin | sed -E 's#^.*[:/]([^/:]+/[^/]+)$#\1#; s#\.git$##')
    gh workflow run distribute.yml -R "$repo" --ref main -f tag="$version" -f channel="{{channel}}"
    echo "$name $version to $label: started, its run: gh run list -R $repo -w distribute.yml"

# Publish the .deb and .rpm of the released <version> (with or without the
# v) to packages.joyint.com/joy, with the signed lists apt and dnf read. The
# packages job of distribute.yml runs it; packaging/linux/publish.sh names
# the environment it needs.
publish-packages version:
    "{{source_directory()}}/packaging/linux/publish.sh" "{{version}}"

# Push the AUR package joyint-joy-bin for the published release <version>
# (with or without the v): the template in packaging/aur takes the
# release's checksums, is test-built and goes to the AUR with its
# .SRCINFO. Arch only; the aur job of .github/workflows/distribute.yml
# runs it in an Arch container with the AUR key.
publish-aur version:
    #!/usr/bin/env bash
    set -euo pipefail
    for t in makepkg curl git; do command -v "$t" >/dev/null || { echo "$t not found: the AUR package is built on Arch"; exit 1; }; done
    version="{{version}}"
    version="${version#v}"
    pkg=joyint-joy-bin
    out="{{source_directory()}}/target/aur/$pkg"
    rm -rf "$out"; mkdir -p "$out"
    base="https://github.com/joyint/joy/releases/download/v$version"
    sha() {
        curl -fsSL --proto '=https' --retry 6 --retry-delay 20 --retry-all-errors \
            "$base/joy-cli-$1-unknown-linux-gnu.tar.xz.sha256" | cut -d' ' -f1
    }
    x86_64=$(sha x86_64 || true)
    aarch64=$(sha aarch64 || true)
    if [ ${#x86_64} -ne 64 ] || [ ${#aarch64} -ne 64 ]; then
        echo "no published checksums for v$version: publish the release first"
        exit 1
    fi
    sed -e "s|@PKGVER@|${version//-/_}|g" -e "s|@VER@|$version|g" \
        -e "s|@SHA256_X86_64@|$x86_64|" -e "s|@SHA256_AARCH64@|$aarch64|" \
        "{{source_directory()}}/packaging/aur/$pkg/PKGBUILD" > "$out/PKGBUILD"
    cd "$out"
    makepkg --printsrcinfo > .SRCINFO
    # --nodeps: nothing is built, the release archive is repacked; the
    # libraries it runs on are needed where it is installed, not here.
    makepkg --force --cleanbuild --noconfirm --nodeps
    repo=$(mktemp -d)
    trap 'rm -rf "$repo"' EXIT
    git clone "ssh://aur@aur.archlinux.org/$pkg.git" "$repo"
    cp PKGBUILD .SRCINFO "$repo/"
    cd "$repo"
    git add PKGBUILD .SRCINFO
    git diff --cached --quiet && { echo "AUR already at $version"; exit 0; }
    git commit -m "Update to $version"
    git push origin HEAD:master
