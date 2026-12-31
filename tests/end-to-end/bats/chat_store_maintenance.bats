#!/usr/bin/env bats
# The chat store maintains itself with git2 and no git process: libgit2 never
# runs the auto-gc the git binary runs after commits, so joy packs and sweeps in
# process. These cases assert no git process is asked to tidy the store, a store
# worth packing is packed by the write itself, chats survive it, and a second
# process holding an object open changes none of that. The `git` on PATH is a
# marked RECORDING WRAPPER that notes the call and runs the real git.

load setup

REAL_GIT="$(command -v git)"

record_git_calls() {
    STUB_DIR="$TEST_DIR/stub-bin"
    mkdir -p "$STUB_DIR"
    GIT_CALLS="$TEST_DIR/git-calls"
    : > "$GIT_CALLS"
    cat > "$STUB_DIR/git" <<EOF
#!/bin/sh
echo "\$*" >> "$GIT_CALLS"
exec "$REAL_GIT" "\$@"
EOF
    make_program "$STUB_DIR/git"
    export PATH="$STUB_DIR:$PATH"
}

# Make the store look worth maintaining. The trigger is git's own cheap
# estimate: count one fanout directory and multiply by 256, so 27 entries in
# objects/17 are 6912 estimated loose objects, past git's threshold of 6700.
make_the_store_look_full() {
    mkdir -p .git/objects/17
    for i in $(seq 0 26); do
        printf '' > ".git/objects/17/$(printf '%038x' "$i")"
    done
}

loose_path() {
    echo ".git/objects/${1:0:2}/${1:2}"
}

# A remote the chat write path can push to on the local transport: without one
# the push branch of `joy chat send` is never reached and a case that counts git
# processes counts nothing.
add_local_remote() {
    git init --quiet --bare "$TEST_DIR/remote.git"
    git remote add origin "$TEST_DIR/remote.git"
}

packs() {
    find .git/objects/pack -name '*.pack' 2>/dev/null || true
}

@test "a chat write never asks a git process to tidy the store" {
    setup_human_auth
    new_team_chat
    # WITH a remote, so the whole write path runs: the store write, the
    # maintenance and the delivery. Without one the count below pins nothing.
    add_local_remote
    record_git_calls

    run -0 joy chat send Lounge "one line" --passphrase "$TEST_PASSPHRASE"

    run -1 grep -q -- "gc" "$GIT_CALLS"
    # NOTHING on the chat write path spawns git: not the store, not the
    # maintenance, not the delivery push. The count pinned is ZERO.
    [ ! -s "$GIT_CALLS" ]
    # ...and the delivery really happened, so the count above pins a path that
    # ran and not one that was skipped.
    run -0 git --git-dir="$TEST_DIR/remote.git" rev-parse refs/joy/chats
    run -0 joy chat show Lounge --passphrase "$TEST_PASSPHRASE"
    [[ "$output" == *"one line"* ]]
}

@test "a store worth packing is packed by the write itself, without git" {
    setup_human_auth
    new_team_chat
    add_local_remote
    record_git_calls
    make_the_store_look_full
    [ -z "$(packs)" ]

    run -0 joy chat send Lounge "the write that packs" --passphrase "$TEST_PASSPHRASE"

    [ -n "$(packs)" ]
    run -1 grep -q -- "gc" "$GIT_CALLS"
    run -0 joy chat show Lounge --passphrase "$TEST_PASSPHRASE"
    [[ "$output" == *"the write that packs"* ]]
}

@test "the ten minute floor means the next write packs nothing again" {
    setup_human_auth
    new_team_chat
    make_the_store_look_full

    joy chat send Lounge "first" --passphrase "$TEST_PASSPHRASE" >/dev/null
    joy chat send Lounge "second" --passphrase "$TEST_PASSPHRASE" >/dev/null

    # every CLI command is its own process, so the floor lives on disk; without
    # it a busy store would collect one small pack per write
    [ "$(packs | wc -l)" -eq 1 ]
    run -0 joy chat show Lounge --passphrase "$TEST_PASSPHRASE"
    [[ "$output" == *"first"* ]]
    [[ "$output" == *"second"* ]]
}

@test "a second process holding an object open does not break the sweep" {
    setup_human_auth
    new_team_chat
    joy chat send Lounge "before the sweep" --passphrase "$TEST_PASSPHRASE" >/dev/null
    make_the_store_look_full

    # THIS shell is the second process, and the object it holds open is the chat
    # tip: reachable, so the sweep packs it and removes the loose copy. Any
    # loose file would prove nothing, because an orphan inside the 14 day window
    # is not touched.
    tip="$(git rev-parse refs/joy/chats)"
    held="$(loose_path "$tip")"
    [ -f "$held" ]
    size="$(wc -c < "$held")"
    exec 9< "$held"

    run -0 joy chat send Lounge "during the sweep" --passphrase "$TEST_PASSPHRASE"

    [ ! -e "$held" ]
    [ -n "$(packs)" ]
    # the held descriptor still reads the whole object, which is what an unlink
    # under a live reader means on unix
    [ "$(wc -c <&9)" -eq "$size" ]
    exec 9<&-
    run -0 git cat-file -e "$tip"

    run -0 joy chat show Lounge --passphrase "$TEST_PASSPHRASE"
    [[ "$output" == *"before the sweep"* ]]
    [[ "$output" == *"during the sweep"* ]]
}
