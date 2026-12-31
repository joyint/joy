#!/usr/bin/env bats

load setup

@test "joy auth token add bootstraps session from a single passphrase" {
    setup_human_auth
    joy project member add testai --passphrase "$TEST_PASSPHRASE" >/dev/null
    joy deauth >/dev/null 2>&1 || true
    rm -rf "$XDG_STATE_HOME/joy/sessions"

    run joy auth token add testai --passphrase "$TEST_PASSPHRASE"
    [ "$status" -eq 0 ]
    [[ "$output" == *"joy_t_"* ]]
    run joy auth status
    [ "$status" -eq 0 ]
}

@test "joy auth token add preserves existing session behaviour" {
    setup_human_auth
    joy project member add testai --passphrase "$TEST_PASSPHRASE" >/dev/null
    run joy auth token add testai --passphrase "$TEST_PASSPHRASE"
    [ "$status" -eq 0 ]
    [[ "$output" == *"joy_t_"* ]]
}

@test "joy auth token add fails fast on wrong passphrase even without a session" {
    setup_human_auth
    joy project member add testai --passphrase "$TEST_PASSPHRASE" >/dev/null
    rm -rf "$XDG_STATE_HOME/joy/sessions"

    run joy auth token add testai --passphrase "wrong-passphrase"
    [ "$status" -ne 0 ]
    [[ "$output" == *"incorrect passphrase"* ]]
    run joy auth status
    [ "$status" -ne 0 ]
}
