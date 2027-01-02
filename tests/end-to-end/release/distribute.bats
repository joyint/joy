#!/usr/bin/env bats
# End-to-end tests of `just distribute` on a throwaway repository with this
# repository's justfile, a released version v0.0.2, two older ones (v0.0.0
# without a `distribute` recipe) and a checkout ahead of them. gh, curl and
# cargo are stand-ins that answer from files and record calls; nothing reaches
# the network. The same file in every Joyint repository with a `just
# distribute`.

setup() {
    SRC="$(cd "$BATS_TEST_DIRNAME/../../.." && pwd)"
    T="$(mktemp -d)"
    export CALLS="$T/calls" FAKE="$T/fake"
    mkdir -p "$T/bin" "$FAKE" "$T/remotes"
    : > "$CALLS"
    : > "$FAKE/index"
    : > "$FAKE/sent"
    echo "7 completed success" > "$FAKE/build"
    export GIT_AUTHOR_NAME=test GIT_AUTHOR_EMAIL=test@example.com
    export GIT_COMMITTER_NAME=test GIT_COMMITTER_EMAIL=test@example.com
    export GIT_CONFIG_GLOBAL=/dev/null GIT_CONFIG_NOSYSTEM=1

    cat > "$T/bin/gh" <<'STANDIN'
#!/usr/bin/env bash
case "$1 $2 $*" in
    "run list "*"--workflow release.yml"*) cat "$FAKE/build" ;;
    "run list "*"--workflow distribute.yml"*) cat "$FAKE/sent" ;;
    "workflow run "*) echo "gh $*" >> "$CALLS" ;;
    *) echo "gh stand-in: $*" >&2; exit 2 ;;
esac
STANDIN
    cat > "$T/bin/curl" <<'STANDIN'
#!/usr/bin/env bash
url="${*: -1}"
case "$url" in https://index.crates.io/*) ;; *) echo "curl stand-in: $url" >&2; exit 6 ;; esac
[ ! -e "$FAKE/offline" ] || exit 6
lines=$(sed -n "s/^${url##*/} \(.*\)\$/{\"name\":\"${url##*/}\",\"vers\":\"\1\",\"yanked\":false}/p" "$FAKE/index")
if [ -n "$lines" ]; then printf '%s\n200' "$lines"; else printf 'not found\n404'; fi
STANDIN
    cat > "$T/bin/cargo" <<'STANDIN'
#!/usr/bin/env bash
version_of() { awk -v name="\"$1\"" '$1 == "name" && $3 == name { getline; gsub(/"/, "", $3); print $3 }' Cargo.lock; }
case "$1" in
    pkgid) echo "path+file:///x#$(version_of "${@: -1}")" ;;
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
    publish)
        crate="${@: -1}"
        [ "$crate" != "$(cat "$FAKE/fails" 2>/dev/null)" ] || { echo "error: the upload failed" >&2; exit 1; }
        echo "publish $crate $(version_of "$crate") from $(git describe --tags --match 'v*' --exact-match HEAD 2>&1)" >> "$CALLS"
        for sibling in ../*/; do echo "beside $(basename "$sibling") $(git -C "$sibling" describe --tags --match 'v*' --exact-match HEAD 2>&1)"; done >> "$CALLS"
        echo "$crate $(version_of "$crate")" >> "$FAKE/index" ;;
esac
exit 0
STANDIN
    printf '#!/bin/sh\nexit 0\n' > "$T/bin/sleep"
    chmod +x "$T/bin/"*
    export PATH="$T/bin:$PATH" CARGO_REGISTRY_TOKEN=test-token

    W="$T/work"
    git init -q -b main "$W"
    cd "$W"
    # with the justfiles it takes in as modules
    (cd "$SRC" && git ls-files -z '*justfile' | xargs -0 tar -c) | tar -x
    echo /target/ > .gitignore
    [ ! -f "$SRC/.github/workflows/release.yml" ] || { mkdir -p .github/workflows; cp "$SRC/.github/workflows/release.yml" .github/workflows/; }
    crates=$(just --show publish-crates 2>/dev/null | sed -n 's/^ *crates=(\(.*\))$/\1/p')
    siblings=$(just --show publish-crates 2>/dev/null | sed -n 's/^ *for sibling in \(.*\); do$/\1/p')
    for sibling in $siblings; do
        git init -q --bare -b main "$T/remotes/${sibling%%:*}.git"
        git init -q -b main "$T/${sibling%%:*}"
        for tag in v0.7.0 v0.8.0; do
            git -C "$T/${sibling%%:*}" commit -q --allow-empty -m "$tag"
            git -C "$T/${sibling%%:*}" tag -a "$tag" -m "$tag"
        done
        git -C "$T/${sibling%%:*}" push -q "$T/remotes/${sibling%%:*}.git" main --tags
    done
    git init -q --bare -b main "$T/remotes/work.git"
    git remote add origin "$T/remotes/work.git"
    mv justfile "$T/justfile"
    printf 'publish:\n    @echo everywhere\n' > justfile
    version 0.0.0
    git tag -a v0.0.0 -m v0.0.0
    mv "$T/justfile" justfile
    version 0.0.1
    git tag -a v0.0.1 -m v0.0.1
    version 0.0.2
    git tag -a v0.0.2 -m v0.0.2
    git tag -a other -m "not a version"
    version 0.0.3
    git push -q origin main --tags
}

teardown() {
    cd /
    rm -rf "${T:?}"
}

# A commit with every crate at version $1, built with the siblings at 0.7.0.
version() {
    : > Cargo.lock
    : > Cargo.toml
    for crate in $crates; do
        printf '[[package]]\nname = "%s"\nversion = "%s"\n\n' "$crate" "$1" >> Cargo.lock
        printf 'name = "%s"\n' "$crate" >> Cargo.toml
    done
    for sibling in $siblings; do printf '[[package]]\nname = "%s"\nversion = "0.7.0"\n\n' "${sibling#*:}" >> Cargo.lock; done
    printf '[[package]]\nname = "serde"\nversion = "1.0.0"\nsource = "registry"\n' >> Cargo.lock
    echo "$1" > VERSION
    git add -A && git commit -q -m "$1"
}

siblings_there() { for sibling in $siblings; do echo "${sibling#*:} 0.7.0"; done >> "$FAKE/index"; }
channels() { just --evaluate channels; }
# The channels a run on the forge serves
runs() { for c in $(channels); do [ "$c" = crates.io ] || echo "$c"; done; }
# Unlike `! command`, this fails the test wherever it stands.
never() { if "$@"; then return 1; fi; }
yes_to_all() { printf 'y\ny\ny\ny\ny\ny\ny\ny\n'; }
state() {
    git for-each-ref
    git config --local --list
    git status --porcelain --ignored
    git -C "$T/remotes/work.git" for-each-ref
    cat "$FAKE/index"
}

@test "the dry run says which version goes where, starts nothing and changes nothing" {
    siblings_there
    before=$(state)
    run just distribute --dry-run
    [ "$status" -eq 0 ]
    [[ "$output" == *"work v0.0.2:"* ]]
    [ "$(grep -c '^  .*: ready$' <<< "$output")" -eq "$(channels | wc -w)" ]
    [[ "$output" == *"Dry run: this is what could be started; nothing was."* ]]
    [ ! -s "$CALLS" ]
    [ "$(state)" = "$before" ]
}

@test "each confirmed channel is started for exactly that version, a declined one is not" {
    siblings_there
    run just distribute <<< "$(yes_to_all)"
    [ "$status" -eq 0 ]
    for c in $(runs); do grep -q -- "--ref main -f tag=v0.0.2 -f channel=$c\$" "$CALLS"; done
    [ "$(grep -c '^gh' "$CALLS" || true)" -eq "$(runs | wc -w)" ]
    # The last one alone, everything before it declined
    : > "$CALLS"
    : > "$FAKE/index"
    siblings_there
    last=$(channels | awk '{print $NF}')
    run just distribute <<< "$(for c in $(channels); do if [ "$c" = "$last" ]; then echo y; else echo n; fi; done)"
    [ "$status" -eq 0 ]
    if [ "$last" = crates.io ]; then
        never grep -q "^gh" "$CALLS"
    else
        [ "$(cat "$CALLS")" = "$(grep -- "-f channel=$last\$" "$CALLS")" ]
        [ "$(wc -l < "$CALLS")" -eq 1 ]
    fi
}

@test "without an answer nothing is started" {
    siblings_there
    run just distribute < /dev/null
    [ "$status" -eq 0 ]
    [[ "$output" == *"Nothing was started."* ]]
    [ ! -s "$CALLS" ]
}

@test "before the build of the tag is through nothing is possible, and it says why" {
    [ -f .github/workflows/release.yml ] || skip "no build starts from a tag here"
    siblings_there
    while IFS='|' read -r build text; do
        printf '%s' "$build" > "$FAKE/build"
        run just distribute <<< "$(yes_to_all)"
        [ "$status" -eq 0 ]
        [ "$(grep -c "^  .*: not possible yet, its build $text" <<< "$output")" -eq "$(channels | wc -w)" ]
        [ ! -s "$CALLS" ]
    done <<'TABLE'
7 in_progress |is still running
7 queued |is still running
7 completed failure|is red (again: gh run rerun 7
|never ran
TABLE
}

@test "what was sent is not offered again, what failed is" {
    [ -n "$(runs)" ] || skip "every channel here is served from the checkout"
    siblings_there
    first=$(runs | head -1)
    echo "v0.0.2: $first|completed|success" > "$FAKE/sent"
    run just distribute <<< "$(yes_to_all)"
    [ "$status" -eq 0 ]
    [[ "$output" == *"sent already"* ]]
    never grep -q -- "-f channel=$first\$" "$CALLS"
    : > "$CALLS"
    echo "v0.0.2: $first|in_progress|" > "$FAKE/sent"
    run just distribute <<< "$(yes_to_all)"
    [[ "$output" == *"on its way already"* ]]
    never grep -q -- "-f channel=$first\$" "$CALLS"
    printf '%s\n' "v0.0.2: $first|completed|failure" "v0.0.1: $first|completed|success" > "$FAKE/sent"
    run just distribute <<< "$(yes_to_all)"
    [[ "$output" == *"ready, its last run failed"* ]]
    grep -q -- "-f channel=$first\$" "$CALLS"
}

@test "an older version is named, and one that was never released refused" {
    siblings_there
    run just distribute 0.0.1 <<< "$(yes_to_all)"
    [ "$status" -eq 0 ]
    [[ "$output" == *"work v0.0.1:"* ]]
    never grep -q "v0.0.2" "$CALLS"
    [ -s "$CALLS" ]
    run just distribute v0.0.3 --dry-run
    [ "$status" -ne 0 ]
    [[ "$output" == *"origin has no release v0.0.3"* ]]
    run just distribute --empty
    [ "$status" -ne 0 ]
}

@test "a version from before there was a distribute went out with its release, and nothing is started for it" {
    siblings_there
    run just distribute 0.0.0 <<< "$(yes_to_all)"
    [ "$status" -eq 0 ]
    [ "$(grep -c ': went out with its release, before there was a just distribute$' <<< "$output")" -eq "$(channels | wc -w)" ]
    [ ! -s "$CALLS" ]
    for c in $(channels); do
        run just _distribute-to "$c" v0.0.0
        [ "$status" -ne 0 ]
        [[ "$output" == *"not started: went out with its release"* ]]
    done
    [ ! -s "$CALLS" ]
}

@test "a version whose tag is not in the checkout is read from origin" {
    siblings_there
    git tag -d v0.0.0 v0.0.1 v0.0.2 > /dev/null
    git checkout -q --orphan alone
    git commit -q -m "nothing of the releases"
    git branch -q -D main
    git update-ref -d refs/remotes/origin/main
    git reflog expire --expire=now --all
    git gc -q --prune=now
    never git cat-file -e "$(git -C "$T/remotes/work.git" rev-parse v0.0.2)" 2>/dev/null
    before=$(state)
    run just distribute --dry-run
    [ "$status" -eq 0 ]
    [ "$(grep -c '^  .*: ready$' <<< "$output")" -eq "$(channels | wc -w)" ]
    run just distribute 0.0.0 --dry-run
    [[ "$output" == *"went out with its release"* ]]
    [ "$(state)" = "$before" ]
}

@test "no channel is put back to an older version than the one sent there" {
    [ -n "$(runs)" ] || skip "crates.io keeps every version, an older one puts nothing back"
    siblings_there
    first=$(runs | head -1)
    for sent in "completed|success" "in_progress|"; do
        : > "$CALLS"
        echo "v0.0.2: $first|$sent" > "$FAKE/sent"
        run just distribute 0.0.1 <<< "$(yes_to_all)"
        [ "$status" -eq 0 ]
        [[ "$output" == *": no, the newer v0.0.2 was sent there already"* ]]
        never grep -q -- "-f channel=$first\$" "$CALLS"
        # the other channels have nothing newer
        [ "$(grep -c '^gh' "$CALLS" || true)" -eq "$(($(runs | wc -w) - 1))" ]
        run just _distribute-to "$first" v0.0.1
        [ "$status" -ne 0 ]
    done
    # what failed did not arrive, and an older one does not hold back
    printf '%s\n' "v0.0.2: $first|completed|failure" > "$FAKE/sent"
    run just distribute 0.0.1 --dry-run
    never grep -q "the newer" <<< "$output"
    printf '%s\n' "v0.0.1: $first|completed|success" > "$FAKE/sent"
    run just distribute 0.0.2 --dry-run
    [ "$(grep -c '^  .*: ready$' <<< "$output")" -eq "$(channels | wc -w)" ]
}

@test "a prerelease goes to crates.io and App Store Connect only, and a release is newer than its prerelease" {
    siblings_there
    version 0.1.0-rc1
    git tag -a v0.1.0-rc1 -m v0.1.0-rc1
    git push -q origin main --tags
    run just distribute --dry-run
    [ "$status" -eq 0 ]
    [[ "$output" == *"work v0.1.0-rc1:"* ]]
    want=0
    for c in $(channels); do case "$c" in crates.io|app-store) ;; *) want=$((want + 1)) ;; esac; done
    [ "$(grep -c ': not for a prerelease$' <<< "$output" || true)" -eq "$want" ]
    version 0.1.0
    git tag -a v0.1.0 -m v0.1.0
    git push -q origin main --tags
    run just distribute --dry-run
    [[ "$output" == *"work v0.1.0:"* ]]
}

@test "the crates go up in their order, from the tag and not from the checkout, beside the siblings the tag was built with" {
    [ -n "$crates" ] || skip "this repository has no crates on crates.io"
    siblings_there
    run just _distribute-to crates.io v0.0.2
    [ "$status" -eq 0 ]
    [ "$(sed -n 's/^publish //p' "$CALLS")" = "$(for c in $crates; do echo "$c 0.0.2 from v0.0.2"; done)" ]
    for sibling in $siblings; do grep -qx "beside ${sibling%%:*} v0.7.0" "$CALLS"; done
    [ -z "$(git status --porcelain)" ]
    # there already: said, and not offered again
    : > "$CALLS"
    run just distribute <<< "$(yes_to_all)"
    [[ "$output" == *"crates.io: there already"* ]]
    never grep -q "^publish" "$CALLS"
}

@test "the crates wait until every crate of the siblings is on crates.io at the version the tag was built with" {
    [ -n "$siblings" ] || skip "these crates need none of another repository"
    # an older and a newer one do not do
    for sibling in $siblings; do echo "${sibling#*:} 0.6.0"; echo "${sibling#*:} 0.8.0"; done >> "$FAKE/index"
    run just distribute <<< "$(yes_to_all)"
    [ "$status" -eq 0 ]
    [[ "$output" == *"crates.io: not possible yet, not on crates.io: "* ]]
    for sibling in $siblings; do [[ "$output" == *"${sibling#*:} 0.7.0"* ]]; done
    never grep -q "^publish" "$CALLS"
    run just _distribute-to crates.io v0.0.2
    [ "$status" -ne 0 ]
    [[ "$output" == *"not started: not possible yet"* ]]
    never grep -q "^publish" "$CALLS"
}

@test "an upload that stops halfway is finished by running it again" {
    [ "$(wc -w <<< "$crates")" -gt 1 ] || skip "this repository has at most one crate"
    siblings_there
    second=$(awk '{print $2}' <<< "$crates")
    echo "$second" > "$FAKE/fails"
    run just _distribute-to crates.io v0.0.2
    [ "$status" -ne 0 ]
    [ "$(grep -c '^publish' "$CALLS")" -eq 1 ]
    : > "$FAKE/fails"
    run just _distribute-to crates.io v0.0.2
    [ "$status" -eq 0 ]
    for c in $crates; do grep -qx "$c 0.0.2" "$FAKE/index"; done
}

@test "without a token, or when crates.io does not answer, no crate is uploaded" {
    [ -n "$crates" ] || skip "this repository has no crates on crates.io"
    siblings_there
    CARGO_REGISTRY_TOKEN="" run just distribute --dry-run
    [ "$status" -eq 0 ]
    [[ "$output" == *"crates.io: not possible, CARGO_REGISTRY_TOKEN is not set"* ]]
    touch "$FAKE/offline"
    run just distribute --dry-run
    [ "$status" -ne 0 ]
    [[ "$output" == *"crates.io cannot be reached"* ]]
}
