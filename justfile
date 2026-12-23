# Joy -- Task Runner
# See docs/dev/CONTRIBUTING.md for full documentation

# Load `.env` so release recipes can read credentials like
# CARGO_REGISTRY_TOKEN from the environment. just searches from the
# working directory upward and uses the closest file, so a local
# `joy/.env` wins and otherwise the umbrella's `.env` is picked up.
# This makes `just publish` / `just release` work when run directly
# inside this submodule, not only through the umbrella's release-all.
set dotenv-load

# List recipes
default:
    @just --list

# Run all tests (unit + snapshot + integration)
test: test-unit test-cmd _test-int

# Rust tests: lib AND integration tests (crates/*/tests/*.rs) — matches
# what CI runs (cargo nextest run --workspace). Do NOT re-add --lib: it
# silently skips the integration tests (e.g. job_session_mint) and lets a
# red CI slip past a green local check. fast-kdf keeps Argon2id minimal
# for speed. joy-ai/acp: the ACP lane and its tests exist only with that
# feature, and no member of this workspace turns it on (the platform and
# the desktop do), so without it here the lane tests ran nowhere.
# nextest runs each test in its own process, in parallel across all test
# binaries (JI-01AC-24); it does not run doctests, so `cargo test --doc`
# runs them beside it.
test-unit:
    cargo nextest run --workspace --features fast-kdf,joy-ai/acp
    cargo test --doc --workspace --features fast-kdf,joy-ai/acp

# Snapshot tests (trycmd)
test-cmd:
    cargo nextest run -p joy-cli --test cmd --features fast-kdf

# Integration tests (bats), unless exactly these inputs passed before (--force)
test-int *ARGS: (_once "_test-int" "./ crypt" "rustc -V; cargo -V; bats --version" "" ARGS)

# The steps of `just test-int`; `just test` runs them every time
[private]
_test-int:
    cargo build -p joy-cli -p joy-github -p joy-gitlab -p joy-gitea --features joy-cli/fast-kdf
    bats tests/integration/*.bats

# The functional core, in seconds: the handful of bats cases tagged
# `smoke` (item lifecycle, authentication, a guard refusal, the chat
# lifecycle, forge identity resolution). `just check` runs these so a
# commit is gated on the product still WORKING, not only on it
# compiling; the full suite rides in `just check-all`.
test-smoke:
    cargo build -p joy-cli -p joy-github -p joy-gitlab -p joy-gitea --features joy-cli/fast-kdf
    bats --filter-tags smoke tests/integration/*.bats

# Snapshot tests (insta)
test-snap:
    cargo insta test --workspace --test-runner nextest

# Update snapshots
test-snap-update:
    cargo insta test --workspace --test-runner nextest --review

# Coverage report (terminal summary)
test-coverage:
    cargo llvm-cov nextest --workspace

# Coverage report (HTML, opens in browser)
test-coverage-html:
    cargo llvm-cov nextest --workspace --html --open

# Re-run tests on change
test-watch:
    cargo watch -x 'nextest run --workspace'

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

# The fast gate, for every commit: static checks plus the functional
# core. Seconds, not minutes, so nobody is tempted to skip it.
# Run fmt-check, lint, test, unless exactly these inputs passed before (--force)
check *ARGS: _toolchain-check (_once "_check" "./ crypt" "rustc -V; cargo -V; cargo nextest --version; bats --version" "" ARGS)

# The steps of `just check`
[private]
_check: sync-tutorial fmt-check lint check-windows guard-vcs guard-certificate-check guard-interactive guard-test-env test-unit test-cmd test-smoke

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
    # under the runner's tool cache.
    set -euo pipefail
    recipe="{{recipe}}" name="{{trim_start_match(recipe, "_")}}" force=false
    for arg in {{ARGS}}; do
        case "$arg" in
            --force) force=true ;;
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
    dir="${cache:-${XDG_CACHE_HOME:-$HOME/.cache}/joyint-check}/$repo/$name"
    if before=$(key); then
        if ! $force && [ -f "$dir/$before" ]; then
            echo "$repo: inputs $before passed \`just $name\` before ($(cat "$dir/$before")). Nothing in them changed, so this run passes on that verdict; \`just $name --force\` runs it again."
            exit 0
        fi
    else
        before=""
        echo "$repo: \`just $name\` runs in full and is not remembered"
    fi
    "{{just_executable()}}" "$recipe"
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
# is signed in, and their keychain. Every
# test binary used to keep its own list of what to remove, the lists
# drifted, and under a shell that had the three variables set 47 cases
# failed while others asked the developer's keychain and their gh.
# crates/joy-test-env says the rule once, and this guard holds its two
# halves:
#
#   1. Every test binary sweeps its process when it loads:
#      `joy_test_env::isolate!();` stands in each file directly under a
#      tests directory and, under #[cfg(test)], in the root of every
#      crate. Which case reaches the outside cannot be read off its
#      source, so the only crates left out are the two below the rule:
#      joy-test-env itself, whose own cases are about the sweep, and
#      joy-process, which joy-test-env is built on. A crate does not
#      depend on what depends on it, and the cases of joy-process start
#      nothing but their own test binary, which they hand a JOY_
#      variable of their own that the sweep would take away.
#   2. A test starts a process with joy_test_env::command and no other
#      way. A mention in a comment is prose, not a spawn.
#
# Measured, not assumed: with stray variables in the shell, a canary gh,
# glab and tea first on PATH and dbus-monitor on the session bus, a run
# of the unit and bats suites is green, reaches no canary and makes no
# call to org.freedesktop.Secret.Service. Since the store has one door
# that JOY_TEST_NO_KEYCHAIN closes (JOY-02DB-25), the session bus is no
# longer taken away: on 2026-10-18 `just test` under a private bus with
# an unlocked gnome-keyring on it made no call to
# org.freedesktop.secrets, and the connector case
# forge_keeps_off_the_keychain with the door open made 29.
guard-test-env:
    #!/usr/bin/env bash
    set -euo pipefail
    cd "{{justfile_directory()}}"
    bad=0
    for f in crates/*/tests/*.rs crates/*/src/lib.rs crates/*/src/main.rs crates/*/src/bin/*.rs; do
        [ -f "$f" ] || continue
        case "$f" in crates/joy-test-env/*|crates/joy-process/*) continue ;; esac
        if ! grep -qE '^joy_test_env::isolate!\(\);$' "$f"; then
            echo "guard-test-env: $f is the root of a test binary and does not say joy_test_env::isolate!();"
            bad=1
        fi
    done
    spawn='(joy_process::command|Command::new)\('
    while IFS=: read -r file line _; do
        echo "guard-test-env: $file:$line starts a process past joy_test_env::command"
        bad=1
    done < <(grep -rnE "$spawn" crates/*/tests --include='*.rs' | grep -vE '^[^:]+:[0-9]+: *(//|\*|/\*)' || true)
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
    # builder in an integration test or in a build script takes the
    # decision away from joy just as quietly as one beside the engine.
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
    done < <(grep -rn --include='*.rs' 'certificate_check(' crates || true)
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
    done < <(grep -rnE --include='*.rs' "$builder" crates || true)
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
# them against crates/joy-core/data/host-keys.json, the pin file a
# release ships (the Codeberg pin is a blob taken once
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
    pins=crates/joy-core/data/host-keys.json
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
    # fingerprints. GitHub publishes them as JSON, GitLab and Codeberg
    # as prose, so the prose pages are searched for the strings. An
    # answer that is not a plain 200 with a body is "could not fetch",
    # named with the status and what came back, never "fingerprint
    # missing" and never a jq error. GH_TOKEN (the run's token in CI)
    # is sent to api.github.com alone; without it the call is
    # unauthenticated, as it is on a developer machine.
    tmp=$(mktemp -d)
    trap 'rm -rf "$tmp"' EXIT
    # fetch URL NAME [curl args]: leaves the status in $code, the body in
    # $tmp/NAME and the headers in $tmp/NAME.h; 000 is "no answer at all"
    fetch() {
        local url=$1 name=$2
        shift 2
        code=$(curl -sS --max-time 30 -D "$tmp/$name.h" -o "$tmp/$name" -w '%{http_code}' "$@" "$url" 2>"$tmp/$name.err") || code=000
        [ -f "$tmp/$name" ] || : >"$tmp/$name"
        [ -f "$tmp/$name.h" ] || : >"$tmp/$name.h"
    }
    # fetch_failed URL NAME: the one line that names a bad answer
    fetch_failed() {
        local detail
        if [ "$code" = "000" ]; then
            detail="no answer: $(tr '\n' ' ' <"$tmp/$2.err")"
        else
            detail="body: $(head -c 300 "$tmp/$2" | tr '\n' ' ')"
            detail="$detail; $({ grep -iE '^(x-ratelimit-(limit|remaining|used|resource|reset)|retry-after):' "$tmp/$2.h" || true; } | tr -d '\r' | tr '\n' ' ')"
        fi
        echo "could not fetch $1: HTTP $code, $detail"
    }
    auth=()
    if [ -n "${GH_TOKEN:-${GITHUB_TOKEN:-}}" ]; then
        auth=(-H "Authorization: Bearer ${GH_TOKEN:-$GITHUB_TOKEN}")
    fi
    github_url=${HOST_KEY_PINS_GITHUB_META:-https://api.github.com/meta}
    github=""
    github_ok=1
    fetch "$github_url" github "${auth[@]}"
    if [ "$code" = "200" ] && github=$(jq -er '.ssh_key_fingerprints | select(type == "object" or type == "array") | .[]' "$tmp/github" 2>/dev/null); then
        :
    else
        github_ok=0
        if [ "$code" = "200" ]; then
            echo "could not fetch $github_url: HTTP 200 but no ssh_key_fingerprints in the answer; body: $(head -c 300 "$tmp/github" | tr '\n' ' ')"
        else
            fetch_failed "$github_url" github
        fi
        bad=1
    fi
    gitlab_ok=1
    gitlab_url=https://docs.gitlab.com/user/gitlab_com/
    fetch "$gitlab_url" gitlab
    if [ "$code" != "200" ] || [ ! -s "$tmp/gitlab" ]; then
        gitlab_ok=0
        fetch_failed "$gitlab_url" gitlab
        bad=1
    fi
    codeberg_ok=1
    codeberg_url=https://docs.codeberg.org/security/ssh-fingerprint/
    fetch "$codeberg_url" codeberg
    if [ "$code" != "200" ] || [ ! -s "$tmp/codeberg" ]; then
        codeberg_ok=0
        fetch_failed "$codeberg_url" codeberg
        bad=1
    fi
    while read -r host fingerprint; do
        bare=${fingerprint#SHA256:}
        # a page that could not be fetched was named above; its pins are
        # not also reported as missing
        case "$host" in
            # a here string and not a pipe: `grep -q` leaves the
            # writer with SIGPIPE, and under `pipefail` that reads as a
            # failed search for a fingerprint that was found
            github.com|ssh.github.com)
                [ "$github_ok" = 1 ] || continue
                grep -qxF "$bare" <<<"$github" || { echo "pin $host: $fingerprint is not on GitHub's page"; bad=1; } ;;
            *gitlab.com)
                [ "$gitlab_ok" = 1 ] || continue
                grep -qF "$bare" "$tmp/gitlab" || { echo "pin $host: $fingerprint is not on the forge's page"; bad=1; } ;;
            *)
                [ "$codeberg_ok" = 1 ] || continue
                grep -qF "$bare" "$tmp/codeberg" || { echo "pin $host: $fingerprint is not on the forge's page"; bad=1; } ;;
        esac
    done < <(jq -r '.hosts[] | .host as $h | .keys[] | "\($h) \(.fingerprint)"' "$pins")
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

# Everything, for the nightly run and before a release.
check-all: _toolchain-check sync-tutorial fmt-check lint test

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
    ok()   { local v; v=$("$1" --version 2>/dev/null) && echo "  $2: $v" || echo "  $2: ok"; }
    miss() { printf "  %s%s: MISSING%s\n" "$red" "$1" "$reset"; }
    opt()  { printf "  %s%s: MISSING (optional, %s)%s\n" "$orange" "$1" "$2" "$reset"; }
    command -v cargo         >/dev/null && ok cargo cargo           || miss cargo
    command -v rustfmt       >/dev/null && ok rustfmt rustfmt       || miss rustfmt
    command -v clippy-driver >/dev/null && ok clippy-driver clippy  || miss clippy
    command -v git           >/dev/null && ok git git               || miss git
    cargo --list 2>/dev/null | grep -q insta    && echo "  cargo-insta: ok"    || miss "cargo-insta"
    cargo --list 2>/dev/null | grep -q nextest  && echo "  cargo-nextest: ok"  || miss "cargo-nextest (cargo install cargo-nextest --locked)"
    cargo --list 2>/dev/null | grep -q 'llvm-cov' && echo "  cargo-llvm-cov: ok" || opt "cargo-llvm-cov" "cargo install cargo-llvm-cov"
    cargo --list 2>/dev/null | grep -q watch    && echo "  cargo-watch: ok"    || opt "cargo-watch" "cargo install cargo-watch"
    command -v bats          >/dev/null && ok bats bats             || miss "bats (pacman -S bats)"
    command -v jq            >/dev/null && ok jq jq                 || miss "jq (pacman -S jq)"
    command -v gh            >/dev/null && ok gh "gh (GitHub CLI)" || opt "gh" "https://cli.github.com"

# Install cargo tools for development
setup:
    cargo install cargo-insta
    cargo install cargo-nextest --locked

# Install to ~/.local/bin/ (joy plus the plugins: joy-bi, the connector
# joy-forge, and the legacy forge plugins joy-core's identity fallback
# queries, JOY-0251-AA)
#
# The layout an install has (JOY-029E-9D): joy and joy-forge in the bin
# directory, so joy resolves the connector by the name order,
# and the host key pin file under the prefix's share
# directory, which is the second candidate of pins::candidates and the
# path the installers write. Not into ~/.local/bin: a pin file
# there is the first candidate and would shadow the share copy for
# good. The `rm` line clears exactly that, because an earlier revision
# of this recipe wrote one. The three legacy names stay in the recipe
# on purpose: a machine that carries them is the shadowing case.
install:
    cargo build --release -p joy-cli -p joy-bi -p joy-github -p joy-gitlab -p joy-gitea && mkdir -p ~/.local/bin ~/.local/share/joy && cp target/release/joy target/release/joy-forge target/release/joy-bi target/release/joy-github target/release/joy-gitlab target/release/joy-gitea ~/.local/bin/ && rm -f ~/.local/bin/host-keys.json && cp crates/joy-core/data/host-keys.json ~/.local/share/joy/

# Auto-commit known generated files (.joy/, lockfiles)
[private]
auto-commit:
    #!/usr/bin/env bash
    files=(.joy/ Cargo.lock package-lock.json yarn.lock)
    staged=false
    for f in "${files[@]}"; do
        if git status --porcelain "$f" 2>/dev/null | grep -q .; then
            git add "$f"
            staged=true
        fi
    done
    if [ "$staged" = true ]; then
        git commit --quiet -m "chore: update generated files [no-item]"
        echo "Committed pending changes."
    fi

# Local-only release: bump version files, refresh Cargo.lock, record,
# commit, tag. No push, no crates.io publish, no forge release.
# Follow with `just publish` once this succeeds.
# Release (bump: patch, minor, or major; prerelease: e.g. alpha, beta, rc1)
release bump="patch" prerelease="":
    #!/usr/bin/env bash
    set -euo pipefail
    if git describe --tags --exact-match HEAD >/dev/null 2>&1; then
        echo "No changes since last tag, skipping."
        exit 0
    fi
    just auto-commit
    if ! command -v joy >/dev/null 2>&1 || ! [ -f ".joy/project.yaml" ]; then
        echo "No Joy project found. Use joy init to set up."
        exit 1
    fi
    if ! joy release show >/dev/null 2>&1; then
        echo "No items closed since last release."
        exit 0
    fi
    # Joy logs every invocation to .joy/logs/YYYY-MM-DD.log, so the
    # `joy release show` above may have dirtied the tree. Absorb those
    # writes before the clean check, otherwise the release aborts on
    # its own audit trail.
    just auto-commit
    if [ -n "$(git status --porcelain)" ]; then
        echo "Error: working tree is not clean:"
        git status --short | sed -n '1,20s/^/  /p'
        exit 1
    fi
    echo "Updating external dependencies..."
    cargo update
    just auto-commit
    echo "Bumping version files..."
    joy release bump "{{bump}}" "{{prerelease}}"
    echo "Refreshing Cargo.lock..."
    cargo update --workspace
    echo "Checking (format, lint, test)..."
    # The output is kept: a check that fails only here, on the bumped
    # tree, cannot be asked again once the bump is rolled back.
    check_log="${TMPDIR:-/tmp}/joy-release-check.log"
    if ! just check > "$check_log" 2>&1; then
        echo "Checks failed. What failed, from $check_log:"
        grep -E 'FAILED|panicked at|^error|^not ok|recipe .* failed' "$check_log" | tail -n 20 || true
        echo "The last lines:"
        tail -n 25 "$check_log"
        echo "Rolling bump back."
        # The root manifest is a version file too (release.version-files
        # in .joy/project.yaml): it carries the `[workspace.package]`
        # version that joy-process, joy-forge-net and joy-telemetry
        # inherit and the joy-* pins of `[workspace.dependencies]`.
        # Restoring only crates/ left those at the NEW version while the
        # ten literal carrying crates went back to the old one, which is
        # exactly the mismatch the pre-flight of `publish-crates` and
        # `every_published_crate_has_its_version_bumped` exist to stop
        # (JOY-02A4-89).
        git restore Cargo.toml crates/ Cargo.lock
        exit 1
    fi
    # The record commits only what joy wrote, the version files. The lock
    # file refreshed for the bumped version goes in before it: left
    # uncommitted behind the tag, it keeps this checkout changed, and the
    # umbrella release that follows stops on that.
    if ! git diff --quiet Cargo.lock; then
        git add Cargo.lock
        git commit --quiet -m "chore: Cargo.lock for the release [no-item]"
    fi
    joy release record "{{bump}}" "{{prerelease}}"
    tag=$(git describe --tags --exact-match HEAD 2>/dev/null || echo "unknown")
    echo "Tagged ${tag} locally. Run 'just publish' to ship."

# Publish workspace crates to crates.io, then push and create the
# forge release. Reads CARGO_REGISTRY_TOKEN from the environment
# (umbrella's `.env` is loaded automatically; CI sets it from its
# secret store). Skips crates whose current version is already
# published, so re-running after a partial failure is safe. See
# ADR-032 for the local-first release paradigm.
# Upload crates to crates.io only. Idempotent: already-uploaded
# versions are skipped. The local-first path calls this via
# `just publish`; publish.yml is manual-only for recovery runs.
# The forge release is handled separately by `joy release publish`.
publish-crates: sync-tutorial
    #!/usr/bin/env bash
    set -euo pipefail
    if [ -z "${CARGO_REGISTRY_TOKEN:-}" ]; then
        echo "Error: CARGO_REGISTRY_TOKEN is not set."
        echo "  - Local: add it to the umbrella's .env (see .env.example)."
        echo "  - CI: export it from the runner's secret store."
        exit 1
    fi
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

# Full publish: upload crates + push + create forge release. This is
# what `just release-all -P` in the umbrella calls per sub. Running
# crates.io upload first means a failed upload leaves only a local
# tag to drop.
#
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
# Publish workspace crates, then push commits and tag. The forge release is
# NOT created here (JOY-02E4-79): the Release workflow creates it together with
# its installers (release.yml, "Create or update GitHub Release"), with
# joy's notes from the annotated tag. Created here it was "Latest" for the
# ten minutes the installers take to build, and every install of the
# latest joy in that time (the joy-merge checks, the website's installer
# check) got a 404.
publish: publish-crates
    joy release publish --forge none

# Push the AUR package joyint-joy-bin for the published release <version>
# (with or without the v): the template in packaging/aur takes the
# release's checksums, is test-built and goes to the AUR with its
# .SRCINFO. Arch only; the release's AUR job (.github/workflows/aur.yml)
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
