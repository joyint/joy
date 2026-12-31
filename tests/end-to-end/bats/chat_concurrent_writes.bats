#!/usr/bin/env bats
# Twelve writers on one chat ref (refs/joy/chats; a write is read-tip, build,
# move-ref). Writers on one checkout queue behind the store's write lock, so
# every send lands and nobody is told to try again; the compare-and-swap
# underneath is the safety net. Real joy, real git, real parallel processes.

load setup

MESSAGES=12

@test "parallel sends all land and none is refused" {
    setup_human_auth
    new_team_chat

    for i in $(seq 1 $MESSAGES); do
        # set +e: a refusal must reach the rc file, not abort the subshell
        ( set +e
          joy chat send Lounge "msg-$i-end" --passphrase "$TEST_PASSPHRASE" \
              > "$TEST_DIR/out-$i" 2>&1
          echo "$?" > "$TEST_DIR/rc-$i" ) &
    done
    wait

    joy chat show Lounge --passphrase "$TEST_PASSPHRASE" > "$TEST_DIR/shown"
    for i in $(seq 1 $MESSAGES); do
        if [ "$(cat "$TEST_DIR/rc-$i")" != "0" ]; then
            echo "send $i failed:" >&2
            cat "$TEST_DIR/out-$i" >&2
            false
        fi
        run -1 grep -q "try again" "$TEST_DIR/out-$i"
        grep -q "msg-$i-end" "$TEST_DIR/shown" || {
            echo "msg-$i-end reported success but is missing" >&2
            false
        }
    done
}

@test "a second writer folds onto the winner instead of replacing it" {
    setup_human_auth
    new_team_chat
    joy chat send Lounge "first line" --passphrase "$TEST_PASSPHRASE" >/dev/null

    joy chat send Lounge "left branch" --passphrase "$TEST_PASSPHRASE" >/dev/null 2>&1 &
    joy chat send Lounge "right branch" --passphrase "$TEST_PASSPHRASE" >/dev/null 2>&1 &
    wait

    run -0 joy chat show Lounge --passphrase "$TEST_PASSPHRASE"
    [[ "$output" == *"first line"* ]]
    [[ "$output" == *"left branch"* ]]
    [[ "$output" == *"right branch"* ]]
}
