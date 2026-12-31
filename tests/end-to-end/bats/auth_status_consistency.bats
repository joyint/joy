#!/usr/bin/env bats
# The auth check mark of `joy project member` must agree with runtime auth: it
# must not show a check when the session would not be accepted in the current
# shell.

load setup

@test "session created via PTY does not show as authenticated outside that PTY" {
    if on_windows; then skip "a session is bound to no console on Windows (JOY-031C-6C)"; fi
    setup_human_auth                    # session created in this shell's TTY
    rm -rf "$XDG_STATE_HOME/joy/sessions"

    pty_run "joy auth --passphrase '$TEST_PASSPHRASE'" >/dev/null 2>&1

    run joy auth status
    [ "$status" -ne 0 ]

    run joy project member
    [ "$status" -eq 0 ]
    line=$(echo "$output" | grep "test@example.com" || true)
    [[ "$line" != *"✓"* ]]
}

@test "AI member without JOY_SESSION env var does not show as authenticated" {
    setup_human_auth
    setup_ai_session testai
    unset JOY_SESSION

    run joy project member
    [ "$status" -eq 0 ]
    line=$(echo "$output" | grep "testai" || true)
    [[ "$line" != *"✓ 🔐"* ]]
}
