#!/usr/bin/env bats
# End-to-end tests of `just release` against a local bare repository as origin.
# joy and cargo are stand-ins on PATH that change the checkout as the real ones
# do (write the version, commit, tag, push) and record every call; nothing
# reaches the network. The same file in every Joyint repository with a `just
# release`.

setup() {
    SRC="$(cd "$BATS_TEST_DIRNAME/../../.." && pwd)"
    T="$(mktemp -d)"
    export CALLS="$T/calls" FAKE="$T/fake"
    mkdir -p "$T/bin" "$FAKE"
    : > "$CALLS"
    export GIT_AUTHOR_NAME=test GIT_AUTHOR_EMAIL=test@example.com
    export GIT_COMMITTER_NAME=test GIT_COMMITTER_EMAIL=test@example.com
    export GIT_CONFIG_GLOBAL=/dev/null GIT_CONFIG_NOSYSTEM=1

    cat > "$T/bin/joy" <<'STANDIN'
#!/usr/bin/env bash
# Stand-in for joy's release commands, as far as the checkout sees them.
echo "joy $*" >> "$CALLS"
version_file=.release-test-version
json=""
if [ "$1" = --json ]; then json=1; shift; fi
case "$1 $2" in
    "release show")
        # joy writes its log and may bring a project up to date on any call
        mkdir -p .joy/logs && echo "show" >> .joy/logs/release-test.log
        echo "refreshed" > .joy/refreshed-by-joy
        [ ! -e "$FAKE/broken" ] || { echo "Error: the project cannot be read" >&2; exit 1; }
        last=$(git describe --tags --abbrev=0 --match 'v*' 2>/dev/null)
        ids='["T-0001-AA"]'; [ ! -e "$FAKE/no-items" ] || ids='[]'
        if [ -n "$json" ]; then echo "{\"version\":1,\"data\":{\"previous_version\":\"$last\",\"closed_item_ids\":$ids}}"; exit 0; fi
        [ ! -e "$FAKE/no-items" ] || { echo "No items closed since last release."; exit 1; }
        echo "  T-0001-AA something that was closed" ;;
    "release bump")
        echo "${3#v}" > "$version_file"
        [ ! -e "$FAKE/fail-bump" ] || { echo "Error: version mismatch" >&2; exit 1; } ;;
    "release record")
        # A joy that knows --force says so in its help.
        if [ "${3:-}" = --help ]; then [ -e "$FAKE/old-joy" ] || echo "  -f, --force  Record without asking"; exit 0; fi
        [[ " $* " == *" --force "* ]] || { echo "asks, and nobody answers"; exit 1; }
        [ ! -e "$FAKE/no-record" ] || { echo "Aborted."; exit 0; }
        echo "record $3" >> .joy/release-test-records
        git add "$version_file" .joy && git commit -q -m "release $3 [no-item]" && git tag -a "$3" -m "notes of $3" ;;
    "release publish")
        if [ -e "$FAKE/fail-publish" ]; then echo "forge unreachable" >&2; exit 1; fi
        branch=$(git symbolic-ref --short HEAD) || exit 1
        tag=$(git describe --tags --exact-match HEAD) || exit 1
        git push -q origin "refs/heads/$branch:refs/heads/$branch" && git push -q origin "refs/tags/$tag" \
            && echo "forge release $tag" >> "$CALLS" ;;
    *) exit 0 ;;
esac
STANDIN
    cat > "$T/bin/cargo" <<'STANDIN'
#!/usr/bin/env bash
echo "cargo $*" >> "$CALLS"
case "$1" in
    # The workspace's graph: a crate of its own, one of a sibling
    # repository, one of a sibling that is never published, one of the
    # registry.
    metadata)
        root=$(git rev-parse --show-toplevel)
        printf '{"workspace_root":"%s","packages":[{"name":"own","source":null,"publish":null,"manifest_path":"%s/crates/own/Cargo.toml"},{"name":"sib-crate","source":null,"publish":null,"manifest_path":"%s-sib/crates/sib-crate/Cargo.toml"},{"name":"sib-private","source":null,"publish":[],"manifest_path":"%s-sib/crates/sib-private/Cargo.toml"},{"name":"serde","source":"registry+https://github.com/rust-lang/crates.io-index","publish":null,"manifest_path":"/registry/serde/Cargo.toml"}]}\n' "$root" "$root" "$root" "$root" ;;
    # leaves the modules it was asked for
    build)
        packages=() to=target for=
        while [ $# -gt 0 ]; do
            case "$1" in -p) packages+=("$2") ;; --target-dir) to=$2 ;; --target) for=$2 ;; esac
            shift
        done
        [ "$for" = wasm32-wasip2 ] || exit 0
        mkdir -p "$to/$for/release"
        for package in "${packages[@]}"; do : > "$to/$for/release/$package.wasm"; done ;;
    publish) [ ! -e "$FAKE/fail-package" ] || { echo "error: failed to verify package tarball" >&2; exit 1; } ;;
esac
exit 0
STANDIN
    chmod +x "$T/bin/"*
    export PATH="$T/bin:$PATH" CARGO_REGISTRY_TOKEN=test-token

    # The repository's files as they are, with the justfile under test, in
    # a history of its own (a checkout may be shallow), and a last release
    # before the state that was handed on for validation.
    mkdir "$T/work"
    git -C "$SRC" archive HEAD | tar -x -C "$T/work"
    cp "$SRC/justfile" "$T/work/justfile"
    W="$T/work"
    cd "$W"
    git init -q -b main
    # the plugins' modules as an earlier build left them
    mkdir -p plugins/target/wasm32-wasip2/release
    for id in github gitlab gitea; do : > "plugins/target/wasm32-wasip2/release/$id.wasm"; done
    echo 0.0.1 > .release-test-version
    git add -A && git commit -q -m "the repository under test [no-item]"
    git tag -a v0.0.1 -m "the last release"
    git commit -q --allow-empty -m "validated work [no-item]"
    git init -q --bare "$T/origin.git"
    git remote add origin "$T/origin.git"
    git push -q origin main refs/tags/v0.0.1
    git push -q origin main:refs/heads/integration
    git fetch -q origin
    git checkout -q -b integration --track origin/integration
}

teardown() {
    cd /
    rm -rf "${T:?}"
}

# Answers the one question of the release from $ANSWER (y).
release() { just release "$@" <<< "${ANSWER:-y}"; }
origin_has_tag() { git -C "$T/origin.git" rev-parse -q --verify "refs/tags/$1" >/dev/null; }
# Unlike `! command`, this fails the test wherever it stands.
never() { if "$@"; then return 1; fi; }
has_package_check() { just --show _package-check >/dev/null 2>&1; }

# Everything a run could leave behind, here and on origin: branches, tags,
# the commit, the configuration, every file with its content. What a build
# keeps in a target directory does not count.
state() {
    git for-each-ref
    git symbolic-ref HEAD
    git config --local --list
    git status --porcelain --ignored | grep -v 'target/$' || true
    find . \( -path ./.git -o -name target \) -prune -o -type f -print0 | LC_ALL=C sort -z | xargs -0 sha256sum
    git -C "$T/origin.git" for-each-ref
}

@test "release refuses a checkout that is not on the branch integration" {
    git checkout -q main
    run release
    [ "$status" -ne 0 ]
    [[ "$output" == *"Not releasing: the checkout of origin is on main, not on the branch integration"* ]]
}

@test "release refuses when origin has no branch integration" {
    git push -q origin :integration
    git fetch -q --prune origin
    run release
    [ "$status" -ne 0 ]
    [[ "$output" == *"has no branch integration"* ]]
}

@test "release refuses a local integration behind origin's" {
    git commit -q --allow-empty -m "newer [no-item]"
    git push -q origin integration
    git reset -q --hard HEAD~1
    run release
    [ "$status" -ne 0 ]
    [[ "$output" == *"behind or apart from origin/integration"* ]]
}

@test "release refuses changes that are not joy's own files, before it asks" {
    echo more >> README.md
    run release
    [ "$status" -ne 0 ]
    [[ "$output" == *"working tree is not clean"*"README.md"* ]]
    [[ "$output" != *"->"* ]]
    never grep -q "^joy release bump" "$CALLS"
}

@test "release shows the overview, writes the version, tags, pushes integration and the tag, uploads no crate" {
    run release minor
    [ "$status" -eq 0 ]
    [[ "$output" == *"v0.0.1 -> v0.1.0"* ]]
    [[ "$output" == *"T-0001-AA something that was closed"* ]]
    [ "$(git describe --tags --exact-match HEAD)" = v0.1.0 ]
    origin_has_tag v0.1.0
    [ "$(git -C "$T/origin.git" rev-parse integration)" = "$(git rev-parse HEAD)" ]
    grep -q "forge release v0.1.0" "$CALLS"
    [ -z "$(grep "^cargo publish" "$CALLS" | grep -v -- --dry-run)" ]
    never grep -q "^cargo update$" "$CALLS"
    [ -z "$(git status --porcelain)" ]
}

@test "the dry run shows what the release does and changes nothing at all" {
    # joy's own files with changes, and an origin that moved on: neither is
    # taken up here
    echo "# written by joy" >> .joy/project.yaml
    git clone -q -b main "$T/origin.git" "$T/other"
    git -C "$T/other" tag -a other -m other
    git -C "$T/other" push -q origin other
    before=$(state)
    run just release minor --dry-run
    [ "$status" -eq 0 ]
    [[ "$output" == *"Dry run: this is what would be released; nothing was changed."* ]]
    [ "$(state)" = "$before" ]
    never grep -q "^joy release bump\|^joy release record v\|forge release\|^cargo" "$CALLS"
    overview=$(grep -- "->\|T-0001-AA" <<< "$output")
    [ -n "$overview" ]
    run release minor
    [ "$status" -eq 0 ]
    [ "$(grep -- "->\|T-0001-AA" <<< "$output")" = "$overview" ]
    [ "$(git describe --tags --exact-match HEAD)" = v0.1.0 ]
}

@test "the overview asks once, and no releases nothing" {
    before=$(state)
    ANSWER=n run release
    [ "$status" -eq 0 ]
    [[ "$output" == *"Aborted."* ]]
    [ "$(state)" = "$before" ]
    run just release < /dev/null
    [ "$status" -eq 0 ]
    [[ "$output" == *"Aborted."* ]]
    [ "$(state)" = "$before" ]
}

@test "the test run takes the same steps, publishes nothing and leaves the checkout as it was" {
    before=$(state)
    run release --test-run
    [ "$status" -eq 0 ]
    grep -q "^joy release bump v0.0.2" "$CALLS"
    grep -q "^joy release record v0.0.2 --force" "$CALLS"
    [[ "$output" == *"Test run: would push integration and v0.0.2"* ]]
    never grep -q "forge release" "$CALLS"
    [ "$(state)" = "$before" ]
}

@test "the test run starts from a clean checkout, and is not a dry run" {
    echo "# written by joy" >> .joy/project.yaml
    run release --test-run
    [ "$status" -ne 0 ]
    [[ "$output" == *"working tree is not clean"* ]]
    git checkout -q .joy
    run release --test-run --dry-run
    [ "$status" -ne 0 ]
    [[ "$output" == *"name one of them"* ]]
}

@test "the crates are packaged before the tag, with the ones of siblings standing in for crates.io" {
    has_package_check || skip "this repository has no crates on crates.io"
    run release
    [ "$status" -eq 0 ]
    grep -qx "cargo publish --workspace --dry-run --allow-dirty --config patch.crates-io.sib-crate.path=\"$W-sib/crates/sib-crate\"" "$CALLS"
    [ "$(grep -n '^cargo publish' "$CALLS" | cut -d: -f1)" -lt "$(grep -n '^joy release record v0.0.2' "$CALLS" | cut -d: -f1)" ]
}

@test "crates that cannot be packaged are not released, and the checkout is put back" {
    has_package_check || skip "this repository has no crates on crates.io"
    before=$(state)
    touch "$FAKE/fail-package"
    run release
    [ "$status" -ne 0 ]
    [[ "$output" == *"cannot be packaged"* ]]
    [ "$(state)" = "$before" ]
}

@test "a release that fails while publishing is finished by running it again" {
    touch "$FAKE/fail-publish"
    run release
    [ "$status" -ne 0 ]
    [ "$(git describe --tags --exact-match HEAD)" = v0.0.2 ]
    never origin_has_tag v0.0.2
    rm "${FAKE:?}/fail-publish"
    : > "$CALLS"
    run release
    [ "$status" -eq 0 ]
    [[ "$output" == *"v0.0.2 is recorded already, it is only published."* ]]
    origin_has_tag v0.0.2
    never grep -q "^joy release bump\|^cargo" "$CALLS"
}

@test "with no closed items nothing is released" {
    touch "$FAKE/no-items"
    before=$(state)
    run release
    [ "$status" -eq 0 ]
    [[ "$output" == *"no items closed since v0.0.1, so there is nothing to release"* ]]
    [ "$(state)" = "$before" ]
    run release --empty
    [ "$status" -ne 0 ]
    [[ "$output" == *"unknown flag --empty"* ]]
}

@test "a project joy cannot read is not taken for one without closed items" {
    touch "$FAKE/broken"
    run release
    [ "$status" -ne 0 ]
    [[ "$output" == *"the project cannot be read"*"joy cannot read the releases"* ]]
}

@test "a release whose versions cannot be written puts the checkout back" {
    before=$(state)
    touch "$FAKE/fail-bump"
    run release minor
    [ "$status" -ne 0 ]
    never grep -q "forge release" "$CALLS"
    [ "$(state)" = "$before" ]
}

@test "a release that is not recorded publishes nothing and puts the checkout back" {
    before=$(state)
    touch "$FAKE/no-record"
    run release minor
    [ "$status" -ne 0 ]
    [[ "$output" == *"joy did not record v0.1.0, so nothing was published"* ]]
    never grep -q "forge release" "$CALLS"
    [ "$(state)" = "$before" ]
}

@test "release --force asks nothing" {
    run just release minor --force < /dev/null
    [ "$status" -eq 0 ]
    [ "$(git describe --tags --exact-match HEAD)" = v0.1.0 ]
}

@test "release with a joy that cannot record without asking stops before it changes anything" {
    touch "$FAKE/old-joy"
    before=$(state)
    run release
    [ "$status" -ne 0 ]
    [[ "$output" == *"Not releasing: the installed joy does not know 'joy release record --force' yet"* ]]
    [ "$(state)" = "$before" ]
}

@test "the next version follows joy's rule, prereleases included" {
    while read -r current bump want label; do
        [ "$(just _next-version "$current" "$bump" "$label")" = "$want" ] || { echo "$current $bump $label: not $want"; return 1; }
    done <<'TABLE'
v0.25.6 patch v0.25.7
v0.25.6 minor v0.26.0
v0.25.6 major v1.0.0
v0.25.6 minor v0.26.0-rc1 rc1
v0.26.0-rc1 minor v0.26.0-rc2 rc2
v0.26.0-rc minor v0.26.0-rc.1 rc
v0.26.0-rc.1 minor v0.26.0-rc.2 rc
v0.26.0-rc1 patch v0.26.0
v0.26.0-rc1 minor v0.26.0
v0.26.1-rc1 minor v0.27.0
v1.0.0-rc1 major v1.0.0
v0.26.0-rc1 major v1.0.0
TABLE
}
