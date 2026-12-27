#!/usr/bin/env bats
# End-to-end tests of this repository's `just release` (group `release` of
# `just test-end-to-end`): the recipe as a maintainer runs it, against a
# local bare repository as origin. joy, cargo and sleep are stand-ins on
# PATH that do what the real ones do to the checkout (write the version,
# commit, tag, push) and record every call, so nothing reaches the network,
# crates.io or a forge, and every run is the same. joy's own release
# commands are tested in joy; crates.io, the forge release and the tag
# builds are not reached here.

setup() {
    SRC="$(cd "$BATS_TEST_DIRNAME/../../.." && pwd)"
    T="$(mktemp -d)"
    export CALLS="$T/calls" FAKE="$T/fake"
    mkdir -p "$T/bin" "$FAKE"
    : > "$CALLS"
    export GIT_AUTHOR_NAME=test GIT_AUTHOR_EMAIL=test@example.com
    export GIT_COMMITTER_NAME=test GIT_COMMITTER_EMAIL=test@example.com
    export GIT_CONFIG_GLOBAL=/dev/null GIT_CONFIG_NOSYSTEM=1

    cat > "$T/bin/joy" <<'EOF'
#!/usr/bin/env bash
# Stand-in for joy's release commands, as far as the checkout sees them.
echo "joy $*" >> "$CALLS"
version_file=.release-test-version
case "$1 $2" in
    "release show")
        mkdir -p .joy/logs && echo "show" >> .joy/logs/release-test.log
        [ ! -e "$FAKE/no-items" ] ;;
    "release bump")
        last=$(git describe --tags --abbrev=0 --match 'v*' 2>/dev/null || echo v0.0.0)
        IFS=. read -r ma mi pa <<< "${last#v}"
        case "$3" in major) ma=$((ma+1)) mi=0 pa=0 ;; minor) mi=$((mi+1)) pa=0 ;; *) pa=$((pa+1)) ;; esac
        echo "$ma.$mi.$pa" > "$version_file" ;;
    "release record")
        # A joy that knows --force says so in its help.
        if [ "${3:-}" = --help ]; then [ -e "$FAKE/old-joy" ] || echo "  -f, --force  Record without asking"; exit 0; fi
        # Answered no: joy prints this and records nothing.
        if [ -e "$FAKE/answer-no" ]; then echo "Aborted."; exit 0; fi
        v=v$(cat "$version_file")
        git add "$version_file" && git commit -q -m "release $v [no-item]" && git tag -a "$v" -m "notes of $v" ;;
    "release publish")
        if [ -e "$FAKE/fail-publish" ]; then rm "$FAKE/fail-publish"; echo "forge unreachable" >&2; exit 1; fi
        branch=$(git symbolic-ref --short HEAD) || exit 1
        tag=$(git describe --tags --exact-match HEAD) || exit 1
        git push -q origin "refs/heads/$branch:refs/heads/$branch" && git push -q origin "refs/tags/$tag" \
            && echo "forge release $tag" >> "$CALLS" ;;
    *) exit 0 ;;
esac
EOF
    cat > "$T/bin/cargo" <<'EOF'
#!/usr/bin/env bash
echo "cargo $*" >> "$CALLS"
case "$1" in
    pkgid) echo "path+file:///x#0.0.1" ;;
    # The workspace's graph takes sib-crate by path; the sibling's own
    # workspace has it, one crate the graph does not take, and one that is
    # never published.
    metadata)
        if [[ " $* " == *" --no-deps "* ]]; then
            dir=$(dirname "${@: -1}")
            printf '{"packages":[{"name":"sib-crate","publish":null,"manifest_path":"%s/crates/sib-crate/Cargo.toml"},{"name":"sib-other","publish":null,"manifest_path":"%s/crates/sib-other/Cargo.toml"},{"name":"sib-private","publish":[],"manifest_path":"%s/crates/sib-private/Cargo.toml"}]}\n' "$dir" "$dir" "$dir"
        else
            echo '{"packages":[{"name":"sib-crate","source":null},{"name":"sib-private","source":null},{"name":"serde","source":"registry+https://github.com/rust-lang/crates.io-index"}]}'
        fi ;;
esac
exit 0
EOF
    printf '#!/bin/sh\nexit 0\n' > "$T/bin/sleep"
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
    rm -rf "$T"
}

origin_has_tag() { git -C "$T/origin.git" rev-parse -q --verify "refs/tags/$1" >/dev/null; }
has_crates() { just --show publish-crates >/dev/null 2>&1; }

@test "release refuses a checkout that is not on the branch integration" {
    git checkout -q main
    run just release
    [ "$status" -ne 0 ]
    [[ "$output" == *"Not releasing: the checkout is on main, not on the branch integration"* ]]
}

@test "release refuses when origin has no branch integration" {
    git push -q origin :integration
    git fetch -q --prune origin
    run just release
    [ "$status" -ne 0 ]
    [[ "$output" == *"origin has no branch integration"* ]]
}

@test "release refuses a local integration behind origin's" {
    git commit -q --allow-empty -m "newer [no-item]"
    git push -q origin integration
    git reset -q --hard HEAD~1
    run just release
    [ "$status" -ne 0 ]
    [[ "$output" == *"behind or apart from origin/integration"* ]]
}

@test "release writes the version, tags, pushes integration and the tag, publishes" {
    run just release minor
    [ "$status" -eq 0 ]
    [ "$(git describe --tags --exact-match HEAD)" = v0.1.0 ]
    origin_has_tag v0.1.0
    [ "$(git -C "$T/origin.git" rev-parse integration)" = "$(git rev-parse HEAD)" ]
    grep -q "forge release v0.1.0" "$CALLS"
    if has_crates; then grep -q "^cargo publish -p" "$CALLS"; fi
    ! grep -q "^cargo update$" "$CALLS"
    [ -z "$(git status --porcelain)" ]
}

@test "the dry run takes the same steps, pushes nothing and leaves the checkout as it was" {
    start=$(git rev-parse HEAD)
    tags=$(git tag -l)
    run just release --dry-run
    [ "$status" -eq 0 ]
    grep -q "^joy release bump" "$CALLS"
    grep -q "^joy release record" "$CALLS"
    ! grep -q "forge release" "$CALLS"
    if has_crates; then
        grep -q "^cargo publish --workspace --dry-run" "$CALLS"
        ! grep -q "^cargo publish -p" "$CALLS"
    fi
    ! origin_has_tag v0.0.2
    [ "$(git -C "$T/origin.git" rev-parse integration)" = "$start" ]
    [ "$(git rev-parse HEAD)" = "$start" ]
    [ "$(git tag -l)" = "$tags" ]
    [ -z "$(git status --porcelain)" ]
    [[ "$output" == *"Dry run: the checkout is back at"* ]]
}

@test "a release that fails while publishing is finished by running it again" {
    touch "$FAKE/fail-publish"
    run just release
    [ "$status" -ne 0 ]
    [ "$(git describe --tags --exact-match HEAD)" = v0.0.2 ]
    ! origin_has_tag v0.0.2
    run just release
    [ "$status" -eq 0 ]
    [[ "$output" == *"v0.0.2 is recorded already; publishing it."* ]]
    origin_has_tag v0.0.2
    [ "$(grep -c '^joy release bump' "$CALLS")" -eq 1 ]
}

@test "with no closed items nothing is released" {
    touch "$FAKE/no-items"
    run just release
    [ "$status" -eq 0 ]
    [[ "$output" == *"No items closed since last release."* ]]
    ! git describe --tags --exact-match HEAD
    ! grep -q "^joy release bump" "$CALLS"
}

@test "release --empty releases without closed items, for a new version of a dependency" {
    touch "$FAKE/no-items"
    run just release --empty
    [ "$status" -eq 0 ]
    [ "$(git describe --tags --exact-match HEAD)" = v0.0.2 ]
    origin_has_tag v0.0.2
}

@test "a release that is not recorded publishes nothing and puts the checkout back" {
    # the version file as a repository has it, written by the bump
    echo 0.0.1 > .release-test-version
    git add .release-test-version && git commit -q -m "version file [no-item]" && git push -q origin integration
    touch "$FAKE/answer-no"
    run just release minor
    [ "$status" -ne 0 ]
    [[ "$output" == *"Not releasing: the release was not recorded, so nothing was published."* ]]
    ! grep -q "^cargo publish" "$CALLS"
    ! grep -q "forge release" "$CALLS"
    ! git describe --tags --exact-match HEAD
    [ "$(cat .release-test-version)" = 0.0.1 ]
    [ -z "$(git status --porcelain)" ]
}

@test "within a release-all dry run, the crates of siblings released before stand in for crates.io" {
    run just release --dry-run
    [ "$status" -eq 0 ]
    grep -qx "cargo publish --workspace --dry-run" "$CALLS"
    : > "$CALLS"
    DRY_RUN_RELEASED="$T/sib" run just release --dry-run
    [ "$status" -eq 0 ]
    grep -qx "cargo publish --workspace --dry-run --config patch.crates-io.sib-crate.path=\"$T/sib/crates/sib-crate\"" "$CALLS"
}

@test "release --force hands joy release record its --force, in the dry run too" {
    run just release minor --force --dry-run
    [ "$status" -eq 0 ]
    grep -q "^joy release record minor .*--force$" "$CALLS"
    run just release minor --force
    [ "$status" -eq 0 ]
    [ "$(git describe --tags --exact-match HEAD)" = v0.1.0 ]
}

@test "release --force with a joy that does not know it stops before it changes anything" {
    touch "$FAKE/old-joy"
    run just release --force
    [ "$status" -ne 0 ]
    [[ "$output" == *"Not releasing: the installed joy does not know 'joy release record --force' yet"* ]]
    ! grep -q "^joy release bump" "$CALLS"
}
